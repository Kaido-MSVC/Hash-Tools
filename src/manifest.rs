use crate::i18n::{Language, Message, io_message, message};

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Seek, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE, FILE_SHARE_READ, ReplaceFileW,
};

use crate::hashing::{self, Algorithm, Digests, HashError, HexCase};
use crate::scope::{self, FileId, Root};

pub(crate) const MAX_ENTRIES: usize = 20_000;
const MAX_LINE: u64 = 16 * 1024;
const MAX_MANIFEST: u64 = 16 * 1024 * 1024;
const MAX_COMPONENTS: usize = 128;

#[derive(Debug)]
struct Entry<'a> {
    algorithm: Algorithm,
    /// Other algorithms to try on a mismatch, empty when the algorithm is certain.
    alternatives: &'static [Algorithm],
    expected: &'a str,
    name: String,
}

fn parse_entry(line: &str, named: Option<Algorithm>) -> Option<Entry<'_>> {
    let (line, escaped) = line
        .strip_prefix('\\')
        .map_or((line, false), |rest| (rest, true));
    let (expected, marked) = line.split_once(' ')?;
    if expected != expected.trim() {
        return None;
    }
    let candidates = Algorithm::candidates(expected);
    let (algorithm, alternatives) = match named {
        Some(named) if candidates.contains(&named) => (named, [].as_slice()),
        _ => {
            let (first, rest) = candidates.split_first()?;
            (*first, rest)
        }
    };
    let expected = hashing::hex_digits(expected);
    let name = marked.strip_prefix([' ', '*'])?;
    if name.is_empty() {
        return None;
    }
    let name = if escaped {
        let mut decoded = String::new();
        let mut chars = name.chars();
        while let Some(ch) = chars.next() {
            decoded.push(if ch == '\\' {
                match chars.next()? {
                    '\\' => '\\',
                    'n' => '\n',
                    'r' => '\r',
                    _ => return None,
                }
            } else {
                ch
            });
        }
        decoded
    } else {
        name.to_owned()
    };
    Some(Entry {
        algorithm,
        alternatives,
        expected,
        name,
    })
}

fn safe_components(path: &str) -> io::Result<Vec<&str>> {
    let path = path
        .strip_prefix("./")
        .or_else(|| path.strip_prefix(r".\"))
        .unwrap_or(path);
    let parts: Vec<_> = path.split(['/', '\\']).collect();
    if parts.len() > MAX_COMPONENTS || parts.iter().any(|part| !safe_component(part)) {
        return Err(scope::blocked());
    }
    Ok(parts)
}

fn safe_component(part: &str) -> bool {
    if part.is_empty()
        || part.ends_with([' ', '.'])
        || part.encode_utf16().count() > 255
        || part
            .chars()
            .any(|ch| ch.is_control() || matches!(ch, ':' | '*' | '?' | '"' | '<' | '>' | '|'))
    {
        return false;
    }
    let stem = part
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    if matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) {
        return false;
    }
    !stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|digit| {
            matches!(
                digit,
                "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Status {
    Pass,
    Mismatch,
    Missing,
    Read,
    Format,
    Blocked,
}

impl Status {
    pub(crate) fn label(self) -> Message {
        match self {
            Self::Pass => message!("通過", "Passed", "一致"),
            Self::Mismatch => message!("不一致", "Mismatch", "不一致"),
            Self::Missing => message!("檔案不存在", "File missing", "ファイルなし"),
            Self::Read => message!("讀取失敗", "Read error", "読み取りエラー"),
            Self::Format => message!("格式錯誤", "Invalid format", "形式エラー"),
            Self::Blocked => message!("已阻擋", "Blocked", "ブロック済み"),
        }
    }

    fn index(self) -> usize {
        match self {
            Self::Pass => 0,
            Self::Mismatch => 1,
            Self::Missing => 2,
            Self::Read => 3,
            Self::Format => 4,
            Self::Blocked => 5,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Verification {
    pub(crate) line: usize,
    pub(crate) name: String,
    identity: Option<FileId>,
    pub(crate) status: Status,
    pub(crate) details: Message,
}

#[derive(Default, Clone, Copy)]
pub(crate) struct Counts([usize; 6]);

impl Counts {
    pub(crate) fn add(&mut self, status: Status) {
        self.0[status.index()] += 1;
    }

    pub(crate) fn summary(self) -> Message {
        let [pass, mismatch, missing, read, format, blocked] = self.0;
        message!(
            "通過 {pass}　不一致 {mismatch}　不存在 {missing}　讀取失敗 {read}　格式錯誤 {format}　已阻擋 {blocked}",
            "Passed: {pass} · Mismatch: {mismatch} · Missing: {missing} · Read errors: {read} · Invalid: {format} · Blocked: {blocked}",
            "一致: {pass}　不一致: {mismatch}　なし: {missing}　読み取りエラー: {read}　形式エラー: {format}　ブロック: {blocked}"
        )
    }
}

pub(crate) enum VerifyEvent {
    Row(Verification),
    Progress { line: usize, done: u64, total: u64 },
}

fn verify_entry(
    root: &Root,
    entry: &Entry<'_>,
    stop: &AtomicBool,
    buffer: &mut [u8],
    mut progress: impl FnMut(u64, u64),
) -> (Status, Message, Option<FileId>) {
    let opened = safe_components(&entry.name).and_then(|components| root.open_file(&components));
    let file = match opened {
        Ok(opened) => opened,
        Err(error) => {
            let status = match (error.kind(), error.raw_os_error()) {
                (io::ErrorKind::InvalidInput, _)
                | (_, Some(1920 | 4390 | 4391 | 4393 | 4394 | 741)) => Status::Blocked,
                (io::ErrorKind::NotFound, _) => Status::Missing,
                _ => Status::Read,
            };
            return (status, io_message(&error), None);
        }
    };
    match hashing::hash_file(&file.file, &[entry.algorithm], stop, buffer, &mut progress) {
        Ok(digests) => {
            let actual = digests
                .value(entry.algorithm)
                .expect("requested algorithm is present");
            let status = if actual.eq_ignore_ascii_case(entry.expected) {
                Status::Pass
            } else {
                match find_match(&file.file, entry, stop, buffer, progress) {
                    Ok(Some(kind)) => {
                        let details = message!(
                            "符合 {}（清單檔名未標明演算法）\n{}  {}",
                            "Matches {} (the list name doesn't specify the algorithm)\n{}  {}",
                            "{} と一致（一覧のファイル名にアルゴリズムの指定がありません）\n{}  {}",
                            kind.name(),
                            kind.name(),
                            entry.expected
                        );
                        return (Status::Pass, details, Some(file.id));
                    }
                    Ok(None) => {}
                    Err(error) => return (Status::Read, error.message(), Some(file.id)),
                }
                Status::Mismatch
            };
            (
                status,
                message!(
                    "{}　預期 {}\n實際 {actual}",
                    "{}  Expected: {}\nActual: {actual}",
                    "{}　期待値: {}\n実際: {actual}",
                    entry.algorithm.name(),
                    entry.expected
                ),
                Some(file.id),
            )
        }
        Err(error) => (Status::Read, error.message(), Some(file.id)),
    }
}

/// Rereads `file` once to find which of the entry's alternatives matches, if any.
fn find_match(
    mut file: &File,
    entry: &Entry<'_>,
    stop: &AtomicBool,
    buffer: &mut [u8],
    progress: impl FnMut(u64, u64),
) -> Result<Option<Algorithm>, HashError> {
    if entry.alternatives.is_empty() {
        return Ok(None);
    }
    file.rewind()?;
    let digests = hashing::hash_file(file, entry.alternatives, stop, buffer, progress)?;
    Ok(digests.find(entry.expected))
}

pub(crate) fn verify(
    list: &Path,
    directory: &Path,
    stop: &AtomicBool,
    mut emit: impl FnMut(VerifyEvent),
) -> Result<Counts, HashError> {
    let root = Root::open(directory)?;
    let file = hashing::open_source(list)?;
    if !file.metadata()?.is_file() || file.metadata()?.len() > MAX_MANIFEST {
        return Err(message!(
            "校驗清單必須為一般檔案，且不得超過 16 MiB",
            "The checksum list must be a regular file no larger than 16 MiB",
            "チェックサム一覧には 16 MiB 以下の通常のファイルを指定してください"
        )
        .io(io::ErrorKind::Other)
        .into());
    }
    let named = Algorithm::for_list(list);
    let mut reader = BufReader::new(file);
    let mut buffer = vec![0; hashing::BUFFER_SIZE];
    let mut counts = Counts::default();
    let mut bytes = Vec::new();
    let mut total_bytes = 0;
    for line in 1.. {
        if stop.load(Ordering::Relaxed) {
            return Err(HashError::Cancelled);
        }
        bytes.clear();
        let read = (&mut reader)
            .take(MAX_LINE + 1)
            .read_until(b'\n', &mut bytes)?;
        if read == 0 {
            break;
        }
        let read = u64::try_from(read).expect("bounded line length fits");
        total_bytes += read;
        if read > MAX_LINE || total_bytes > MAX_MANIFEST || line > MAX_ENTRIES {
            return Err(
                message!("校驗清單超過容量上限（16 MiB、20,000 行、每行 16 KiB）", "The checksum list exceeds a limit (16 MiB, 20,000 lines, or 16 KiB per line)", "チェックサム一覧が上限（16 MiB、20,000 行、または 1 行あたり 16 KiB）を超えています").io(io::ErrorKind::Other).into(),
            );
        }
        let parsed = std::str::from_utf8(&bytes).ok().map(|text| {
            let text = text.strip_suffix('\n').unwrap_or(text);
            let text = text.strip_suffix('\r').unwrap_or(text);
            if line == 1 {
                text.strip_prefix('\u{feff}').unwrap_or(text)
            } else {
                text
            }
        });
        if parsed.is_some_and(|text| text.trim().is_empty() || text.starts_with('#')) {
            continue;
        }
        let row = if let Some(entry) = parsed.and_then(|text| parse_entry(text, named)) {
            let (status, details, identity) =
                verify_entry(&root, &entry, stop, &mut buffer, |done, total| {
                    emit(VerifyEvent::Progress { line, done, total });
                });
            if stop.load(Ordering::Relaxed) {
                return Err(HashError::Cancelled);
            }
            Verification {
                line,
                name: entry.name.escape_debug().to_string(),
                identity,
                status,
                details,
            }
        } else {
            Verification {
                line,
                name: String::new(),
                identity: None,
                status: Status::Format,
                details: message!(
                    "請使用 UTF-8 與 GNU 校驗清單格式",
                    "Use UTF-8 and the GNU checksum list format",
                    "UTF-8 と GNU チェックサム一覧形式を使用してください"
                ),
            }
        };
        counts.add(row.status);
        emit(VerifyEvent::Row(row));
    }
    if counts.0.iter().sum::<usize>() == 0 {
        return Err(message!(
            "清單內沒有可驗證的項目",
            "The list contains no entries to verify",
            "一覧に検証できる項目がありません"
        )
        .io(io::ErrorKind::Other)
        .into());
    }
    Ok(counts)
}

pub(crate) fn write_manifest(
    writer: &mut dyn Write,
    directory: &Path,
    algorithm: Algorithm,
    sources: &[(PathBuf, Digests)],
    upper: HexCase,
) -> io::Result<()> {
    let mut total_bytes = 0;
    for (path, digests) in sources {
        let Some(value) = digests.value(algorithm) else {
            continue;
        };
        let relative = path.strip_prefix(directory).map_err(|_| {
            message!(
                "請選擇所有來源檔案的共同上層資料夾（{}）",
                "Select a folder containing all source files ({})",
                "すべての対象ファイルを含む親フォルダーを選択してください（{}）",
                path.display()
            )
            .io(io::ErrorKind::Other)
        })?;
        let parts: Option<Vec<_>> = relative
            .components()
            .map(|part| match part {
                Component::Normal(name) => name.to_str().filter(|name| safe_component(name)),
                _ => None,
            })
            .collect();
        let name = parts
            .filter(|parts| !parts.is_empty() && parts.len() <= MAX_COMPONENTS)
            .ok_or_else(|| {
                message!(
                    "來源包含無法寫入校驗清單的檔名",
                    "A source file has a name that cannot be written to the checksum list",
                    "チェックサム一覧に書き込めない名前の対象ファイルがあります"
                )
                .io(io::ErrorKind::Other)
            })?
            .join("/");
        let length =
            u64::try_from(value.len() + 2 + name.len() + 1).expect("line length fits in x64");
        total_bytes += length;
        if length > MAX_LINE || total_bytes > MAX_MANIFEST {
            return Err(message!(
                "輸出清單超過容量上限（16 MiB、每行 16 KiB）",
                "The output list exceeds a limit (16 MiB or 16 KiB per line)",
                "出力する一覧が上限（16 MiB または 1 行あたり 16 KiB）を超えています"
            )
            .io(io::ErrorKind::Other));
        }
        writeln!(writer, "{} *{name}", hashing::display_hex(value, upper))?;
    }
    Ok(())
}

pub(crate) struct Output {
    pub(crate) path: PathBuf,
    directory: FileId,
    existing: Option<OutputFile>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct OutputFile {
    id: FileId,
    length: u64,
    modified: SystemTime,
}

impl Output {
    pub(crate) fn inspect(path: &Path) -> io::Result<Self> {
        let parent = path.parent().ok_or_else(scope::blocked)?;
        let leaf = path
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| safe_component(name))
            .ok_or_else(scope::blocked)?
            .to_owned();
        let parent = parent.canonicalize()?;
        let directory = Root::open(&parent)?;
        let resolved = parent.join(leaf);
        let existing = existing_file(&resolved)?;
        Ok(Self {
            path: resolved,
            directory: directory.id()?,
            existing,
        })
    }

    pub(crate) fn needs_confirmation(&self) -> bool {
        self.existing.is_some()
    }

    pub(crate) fn ensure_not_verified(&self, rows: &[Verification]) -> io::Result<()> {
        if let Some(file) = self.existing
            && rows.iter().any(|row| row.identity == Some(file.id))
        {
            return Err(message!(
                "報告輸出與已驗證的來源檔案相同",
                "The report would overwrite a verified source file",
                "レポートの出力先が検証済みのファイルと同じです"
            )
            .io(io::ErrorKind::Other));
        }
        Ok(())
    }

    pub(crate) fn ensure_unrelated(&self, sources: &[PathBuf]) -> io::Result<()> {
        let path = self.path.to_string_lossy();
        for source in sources {
            let resolved = source.canonicalize();
            if resolved
                .as_ref()
                .is_ok_and(|value| value.to_string_lossy().eq_ignore_ascii_case(&path))
                || source.to_string_lossy().eq_ignore_ascii_case(&path)
            {
                return Err(message!(
                    "輸出路徑與來源檔案相同",
                    "The output path is the same as a source file path",
                    "出力先のパスが対象ファイルと同じです"
                )
                .io(io::ErrorKind::Other));
            }
            if let Some(expected) = self.existing {
                let file = match File::open(source) {
                    Ok(file) => file,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                    Err(error) => return Err(error),
                };
                if scope::file_id(&file)? == expected.id {
                    return Err(message!(
                        "輸出檔案與來源檔案指向同一份資料",
                        "The output and a source path refer to the same file",
                        "出力先と対象ファイルのパスが同じファイルを指しています"
                    )
                    .io(io::ErrorKind::Other));
                }
            }
        }
        Ok(())
    }

    pub(crate) fn write(
        self,
        write: impl FnOnce(&mut dyn Write) -> io::Result<()>,
    ) -> io::Result<()> {
        let parent = self.path.parent().ok_or_else(scope::blocked)?;
        let directory = Root::open(parent)?;
        if directory.id()? != self.directory {
            return Err(message!(
                "輸出資料夾已變更，請重新選擇並確認",
                "The output folder changed. Select it again and confirm",
                "出力フォルダーが変更されました。選び直して確認してください"
            )
            .io(io::ErrorKind::Other));
        }
        if let Some(expected) = self.existing {
            replace_existing(&self.path, parent, expected, write)
        } else {
            stage_output(parent, write)?.persist_noclobber(&self.path)?;
            Ok(())
        }
    }
}

fn stage_output(
    folder: &Path,
    write: impl FnOnce(&mut dyn Write) -> io::Result<()>,
) -> io::Result<tempfile::NamedTempFile> {
    let mut temporary = tempfile::NamedTempFile::new_in(folder)?;
    {
        let mut writer = io::BufWriter::new(temporary.as_file_mut());
        write(&mut writer)?;
        writer.flush()?;
    }
    temporary.as_file().sync_all()?;
    Ok(temporary)
}

fn replace_existing(
    target: &Path,
    parent: &Path,
    expected: OutputFile,
    write: impl FnOnce(&mut dyn Write) -> io::Result<()>,
) -> io::Result<()> {
    let staging = tempfile::Builder::new()
        .prefix("HashTools-")
        .tempdir_in(parent)?;
    let guard = Root::open(staging.path())?;
    let staged = stage_output(staging.path(), write)?.into_temp_path();
    let backup = staging.path().join("original");

    // 允許 Windows 重新命名，但持有控制代碼期間不允許寫入已確認的檔案。
    let Some(file) = open_output(target, FILE_SHARE_READ | FILE_SHARE_DELETE)? else {
        return Err(message!(
            "輸出目標已變更，請重新選擇並確認",
            "The destination file changed. Select it again and confirm",
            "出力先のファイルが変更されました。選び直して確認してください"
        )
        .io(io::ErrorKind::Other));
    };
    if output_snapshot(&file)? != expected {
        return Err(message!(
            "輸出目標已變更，請重新選擇並確認",
            "The destination file changed. Select it again and confirm",
            "出力先のファイルが変更されました。選び直して確認してください"
        )
        .io(io::ErrorKind::Other));
    }
    let result = replace_with_backup(target, &staged, &backup);
    drop(file);
    drop(staged);
    drop(guard);
    finish_replacement(staging, &backup, expected, result)
}

fn replace_with_backup(target: &Path, staged: &Path, backup: &Path) -> io::Result<()> {
    let wide = |path: &Path| {
        path.as_os_str()
            .encode_wide()
            .chain([0])
            .collect::<Vec<_>>()
    };
    let target = wide(target);
    let staged = wide(staged);
    let backup = wide(backup);
    // SAFETY: the three buffers contain NUL-terminated paths and remain live for the call.
    // All paths are produced from validated Windows paths and are on the same volume.
    if unsafe {
        ReplaceFileW(
            target.as_ptr(),
            staged.as_ptr(),
            backup.as_ptr(),
            0,
            ptr::null(),
            ptr::null(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn finish_replacement(
    staging: tempfile::TempDir,
    backup: &Path,
    expected: OutputFile,
    result: io::Result<()>,
) -> io::Result<()> {
    match result {
        Ok(()) if existing_file(backup).is_ok_and(|item| item == Some(expected)) => staging.close(),
        Ok(()) => {
            let folder = staging.keep();
            Err(message!("輸出已寫入，但無法確認替換的原檔。請檢查備份資料夾（{}）", "Output was written, but the replaced file could not be verified. Check the backup folder ({})", "出力しましたが、置き換え前のファイルを確認できませんでした。バックアップ フォルダーを確認してください（{}）",
                folder.display()
            ).io(io::ErrorKind::Other))
        }
        Err(error)
            if fs::symlink_metadata(backup)
                .is_err_and(|metadata| metadata.kind() == io::ErrorKind::NotFound) =>
        {
            Err(error)
        }
        Err(error) => {
            let folder = staging.keep();
            Err(message!("無法完成覆寫（{error}）。請檢查備份資料夾（{}）", "Could not finish overwriting ({error}). Check the backup folder ({})", "上書きを完了できませんでした（{error}）。バックアップ フォルダーを確認してください（{}）",
                folder.display()
            ).io(io::ErrorKind::Other))
        }
    }
}

fn existing_file(path: &Path) -> io::Result<Option<OutputFile>> {
    open_output(path, FILE_SHARE_READ)?
        .as_ref()
        .map(output_snapshot)
        .transpose()
}

fn open_output(path: &Path, sharing: u32) -> io::Result<Option<File>> {
    let file = match OpenOptions::new()
        .read(true)
        .share_mode(sharing)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    Ok(Some(file))
}

fn output_snapshot(file: &File) -> io::Result<OutputFile> {
    let metadata = file.metadata()?;
    let info = scope::file_info(file)?;
    if !metadata.is_file() || scope::is_reparse(&metadata) || info.nNumberOfLinks != 1 {
        return Err(scope::blocked());
    }
    Ok(OutputFile {
        id: info.into(),
        length: metadata.len(),
        modified: metadata.modified()?,
    })
}

pub(crate) fn write_report(
    writer: &mut dyn Write,
    rows: &[Verification],
    summary: &str,
    language: Language,
) -> io::Result<()> {
    let heading = message!(
        "Hash Tools 校驗報告",
        "Hash Tools Verification Report",
        "Hash Tools 検証レポート"
    );
    writeln!(writer, "{}\n{summary}\n", heading.get(language))?;
    for row in rows {
        writeln!(
            writer,
            "{}\t{}\t{}\t{}",
            row.line,
            row.status.label().get(language),
            row.name,
            row.details.get(language).replace(['\t', '\r', '\n'], " ")
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{existing_file, finish_replacement, replace_with_backup};
    use std::{fs, io};

    use super::{Counts, Language, Message, Status, Verification, write_report};

    #[test]
    fn report_localizes_labels_and_preserves_the_file_name() {
        let file_name = "繁中 日本語.txt";
        let rows = [Verification {
            line: 1,
            name: file_name.into(),
            identity: None,
            status: Status::Pass,
            details: Message::same("SHA-256  abc123".into()),
        }];
        let mut counts = Counts::default();
        counts.add(Status::Pass);
        for (language, heading, label) in [
            (Language::TraditionalChinese, "Hash Tools 校驗報告", "通過"),
            (
                Language::English,
                "Hash Tools Verification Report",
                "Passed",
            ),
            (Language::Japanese, "Hash Tools 検証レポート", "一致"),
        ] {
            let mut bytes = Vec::new();
            write_report(&mut bytes, &rows, counts.summary().get(language), language)
                .expect("write report");
            let text = String::from_utf8(bytes).expect("valid UTF-8");
            assert!(text.starts_with(heading));
            assert!(text.contains(&format!("1\t{label}\t{file_name}\tSHA-256  abc123")));
        }
    }

    #[test]
    fn keeps_the_backup_when_the_displaced_file_cannot_be_confirmed() {
        let parent = tempfile::tempdir().expect("fixture directory");
        let approved = parent.path().join("approved.txt");
        let target = parent.path().join("output.txt");
        fs::write(&approved, b"approved content").expect("approved fixture");
        fs::write(&target, b"displaced content").expect("replacement fixture");
        let expected = existing_file(&approved).expect("inspect").expect("exists");
        let staging = tempfile::tempdir_in(parent.path()).expect("staging folder");
        let staged = staging.path().join("output");
        let backup = staging.path().join("original");
        fs::write(&staged, b"new output").expect("new content");
        let result = replace_with_backup(&target, &staged, &backup);
        assert!(result.is_ok());
        assert!(finish_replacement(staging, &backup, expected, result).is_err());
        assert_eq!(
            fs::read(backup).expect("recovery copy"),
            b"displaced content"
        );
        assert_eq!(fs::read(target).expect("output"), b"new output");
    }

    #[test]
    fn keeps_the_backup_if_windows_reports_partial_replacement() {
        let parent = tempfile::tempdir().expect("fixture directory");
        let staging = tempfile::tempdir_in(parent.path()).expect("staging folder");
        let backup = staging.path().join("original");
        fs::write(&backup, b"original content").expect("recovery fixture");
        let expected = existing_file(&backup).expect("inspect").expect("exists");
        let result = Err(io::Error::from_raw_os_error(1177));
        assert!(finish_replacement(staging, &backup, expected, result).is_err());
        assert_eq!(
            fs::read(backup).expect("recovery copy"),
            b"original content"
        );
    }
}
