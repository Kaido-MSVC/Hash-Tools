use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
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
    expected: &'a str,
    name: String,
}

fn parse_entry(line: &str) -> Option<Entry<'_>> {
    let (line, escaped) = line
        .strip_prefix('\\')
        .map_or((line, false), |rest| (rest, true));
    let (expected, marked) = line.split_once(' ')?;
    if expected != expected.trim() {
        return None;
    }
    let algorithm = Algorithm::identify(expected)?;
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
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Pass => "通過",
            Self::Mismatch => "不一致",
            Self::Missing => "檔案不存在",
            Self::Read => "讀取失敗",
            Self::Format => "格式錯誤",
            Self::Blocked => "已阻擋",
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
    pub(crate) details: String,
}

#[derive(Default, Clone, Copy)]
pub(crate) struct Counts([usize; 6]);

impl Counts {
    pub(crate) fn add(&mut self, status: Status) {
        self.0[status.index()] += 1;
    }

    pub(crate) fn summary(self) -> String {
        let [pass, mismatch, missing, read, format, blocked] = self.0;
        format!(
            "通過 {pass}　不一致 {mismatch}　不存在 {missing}　讀取失敗 {read}　格式錯誤 {format}　已阻擋 {blocked}"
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
    progress: impl FnMut(u64, u64),
) -> (Status, String, Option<FileId>) {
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
            return (status, error.to_string(), None);
        }
    };
    match hashing::hash_file(&file.file, &[entry.algorithm], stop, buffer, progress) {
        Ok(digests) => {
            let actual = digests
                .value(entry.algorithm)
                .expect("requested algorithm is present");
            let status = if actual.eq_ignore_ascii_case(entry.expected) {
                Status::Pass
            } else {
                Status::Mismatch
            };
            (
                status,
                format!(
                    "{}　預期 {}\n實際 {actual}",
                    entry.algorithm.name(),
                    entry.expected
                ),
                Some(file.id),
            )
        }
        Err(error) => (Status::Read, error.to_string(), Some(file.id)),
    }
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
        return Err(io::Error::other("校驗清單必須為一般檔案，且不得超過 16 MiB").into());
    }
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
                io::Error::other("校驗清單超過容量上限（16 MiB、20,000 行、每行 16 KiB）").into(),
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
        let row = if let Some(entry) = parsed.and_then(parse_entry) {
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
                details: "請使用 UTF-8 與 GNU 校驗清單格式".to_owned(),
            }
        };
        counts.add(row.status);
        emit(VerifyEvent::Row(row));
    }
    if counts.0.iter().sum::<usize>() == 0 {
        return Err(io::Error::other("清單內沒有可驗證的項目").into());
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
            io::Error::other(format!(
                "請選擇所有來源檔案的共同上層資料夾（{}）",
                path.display()
            ))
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
            .ok_or_else(|| io::Error::other("來源包含無法寫入校驗清單的檔名"))?
            .join("/");
        let length =
            u64::try_from(value.len() + 2 + name.len() + 1).expect("line length fits in x64");
        total_bytes += length;
        if length > MAX_LINE || total_bytes > MAX_MANIFEST {
            return Err(io::Error::other(
                "輸出清單超過容量上限（16 MiB、每行 16 KiB）",
            ));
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
            return Err(io::Error::other("報告輸出與已驗證的來源檔案相同"));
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
                return Err(io::Error::other("輸出路徑與來源檔案相同"));
            }
            if let Some(expected) = self.existing {
                let file = match File::open(source) {
                    Ok(file) => file,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                    Err(error) => return Err(error),
                };
                if scope::file_id(&file)? == expected.id {
                    return Err(io::Error::other("輸出檔案與來源檔案指向同一份資料"));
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
            return Err(io::Error::other("輸出資料夾已變更，請重新選擇並確認"));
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
        return Err(io::Error::other("輸出目標已變更，請重新選擇並確認"));
    };
    if output_snapshot(&file)? != expected {
        return Err(io::Error::other("輸出目標已變更，請重新選擇並確認"));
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
            Err(io::Error::other(format!(
                "輸出已寫入，但無法確認替換的原檔。請檢查備份資料夾（{}）",
                folder.display()
            )))
        }
        Err(error)
            if fs::symlink_metadata(backup)
                .is_err_and(|metadata| metadata.kind() == io::ErrorKind::NotFound) =>
        {
            Err(error)
        }
        Err(error) => {
            let folder = staging.keep();
            Err(io::Error::other(format!(
                "無法完成覆寫（{error}）。請檢查備份資料夾（{}）",
                folder.display()
            )))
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
) -> io::Result<()> {
    writeln!(writer, "Hash Tools 校驗報告\n{summary}\n")?;
    for row in rows {
        writeln!(
            writer,
            "{}\t{}\t{}\t{}",
            row.line,
            row.status.label(),
            row.name,
            row.details.replace(['\t', '\r', '\n'], " ")
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{existing_file, finish_replacement, replace_with_backup};
    use std::{fs, io};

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
