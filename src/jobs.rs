use crate::i18n::{Language, Message, io_message, message};

use std::collections::HashSet;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use crate::hashing::{self, Algorithm, Digests, HashError, HexCase};
use crate::manifest::{self, Counts, Verification, VerifyEvent};
use crate::scope;

#[derive(Debug)]
pub(crate) struct Input {
    pub(crate) path: PathBuf,
    pub(crate) size: u64,
}

#[derive(Default)]
pub(crate) struct Scan {
    pub(crate) files: Vec<Input>,
    pub(crate) skipped: usize,
    pub(crate) duplicates: usize,
    pub(crate) limit_reached: bool,
}

#[derive(Clone, Copy)]
pub(crate) enum Traversal {
    Direct,
    Recursive,
}

impl From<bool> for Traversal {
    fn from(recursive: bool) -> Self {
        if recursive {
            Self::Recursive
        } else {
            Self::Direct
        }
    }
}

fn scan_paths(
    paths: Vec<PathBuf>,
    mut known: HashSet<PathBuf>,
    recurse: Traversal,
    stop: &AtomicBool,
) -> Result<Scan, HashError> {
    const VISIT_LIMIT: usize = 100_000;
    let mut scan = Scan::default();
    let mut pending: Vec<_> = paths
        .into_iter()
        .rev()
        .map(|path| (path, 0_usize))
        .collect();
    let mut visited = 0;
    let mut known_folders = HashSet::new();
    while let Some((path, depth)) = pending.pop() {
        if stop.load(Ordering::Relaxed) {
            return Err(HashError::Cancelled);
        }
        visited += 1;
        if known.len() >= manifest::MAX_ENTRIES
            || visited > VISIT_LIMIT
            || pending.len() >= VISIT_LIMIT
        {
            scan.limit_reached = true;
            break;
        }
        let Ok(meta) = path.symlink_metadata() else {
            scan.skipped += 1;
            continue;
        };
        if scope::is_reparse(&meta) {
            scan.skipped += 1;
        } else if meta.is_dir() && (matches!(recurse, Traversal::Recursive) || depth == 0) {
            if depth >= 128 {
                scan.skipped += 1;
                continue;
            }
            let Ok(directory) = path.canonicalize() else {
                scan.skipped += 1;
                continue;
            };
            if !known_folders.insert(directory.clone()) {
                continue;
            }
            let Ok(children) = fs::read_dir(directory) else {
                scan.skipped += 1;
                continue;
            };
            let mut paths = Vec::new();
            for child in children {
                if stop.load(Ordering::Relaxed) {
                    return Err(HashError::Cancelled);
                }
                if pending.len() + paths.len() + visited >= VISIT_LIMIT {
                    scan.limit_reached = true;
                    break;
                }
                match child {
                    Ok(entry) => paths.push((entry.path(), depth + 1)),
                    Err(_) => scan.skipped += 1,
                }
            }
            paths.sort_unstable_by(|left, right| right.0.cmp(&left.0));
            pending.extend(paths);
        } else if meta.is_file() {
            match path.canonicalize() {
                Ok(path) if known.insert(path.clone()) => scan.files.push(Input {
                    path,
                    size: meta.len(),
                }),
                Ok(_) => scan.duplicates += 1,
                Err(_) => scan.skipped += 1,
            }
        }
    }
    Ok(scan)
}

pub(crate) fn filename(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

pub(crate) fn size(bytes: u64) -> String {
    let mut count = bytes;
    for (unit, factor) in [
        ("TiB", 1_u64 << 40),
        ("GiB", 1 << 30),
        ("MiB", 1 << 20),
        ("KiB", 1 << 10),
    ] {
        if count >= factor {
            let decimal = count % factor * 100 / factor;
            count /= factor;
            return format!("{count}.{decimal:02} {unit}");
        }
    }
    format!("{bytes} B")
}

pub(crate) enum Job {
    Scan {
        paths: Vec<PathBuf>,
        known: HashSet<PathBuf>,
        recurse: Traversal,
    },
    Batch {
        files: Vec<PathBuf>,
        algorithms: Vec<Algorithm>,
    },
    Match {
        path: PathBuf,
        algorithms: &'static [Algorithm],
        expected: String,
    },
    Compare {
        files: [PathBuf; 2],
        algorithm: Algorithm,
    },
    Verify {
        list: PathBuf,
        directory: PathBuf,
    },
    Export {
        outputs: Vec<(Algorithm, manifest::Output)>,
        sources: Vec<(PathBuf, Digests)>,
        protected: Vec<PathBuf>,
        upper: HexCase,
    },
    Report {
        output: manifest::Output,
        rows: Vec<Verification>,
        summary: String,
        language: Language,
        protected: Vec<PathBuf>,
    },
}

pub(crate) enum Outcome {
    Added(Scan),
    Batch {
        complete: usize,
        failed: usize,
    },
    Matched {
        matched: Option<Algorithm>,
        actual: String,
    },
    Compared {
        exact: bool,
        algorithm: Algorithm,
        digests: [Digests; 2],
    },
    Verified(Counts),
    Written(Message),
}

pub(crate) enum Event {
    Progress {
        caption: Message,
        current: f32,
        overall: Option<f32>,
    },
    BatchRow {
        index: usize,
        result: Result<Digests, HashError>,
    },
    Check(Verification),
    Done(Result<Outcome, HashError>),
}

pub(crate) struct Running {
    pub(crate) stop: Arc<AtomicBool>,
    pub(crate) events: Receiver<Event>,
}

impl Running {
    pub(crate) fn finish(&self, outcome: Result<Outcome, HashError>) -> Result<Outcome, HashError> {
        if self.stop.load(Ordering::Relaxed) {
            Err(HashError::Cancelled)
        } else {
            outcome
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Job {
    pub(crate) fn is_writing(&self) -> bool {
        matches!(self, Self::Export { .. } | Self::Report { .. })
    }

    pub(crate) fn start(self) -> io::Result<Running> {
        let (send, events) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        std::thread::Builder::new()
            .name("hash-tools-worker".into())
            .spawn(move || {
                let mut worker = Worker {
                    stop: &flag,
                    send: &send,
                    last: None,
                };
                let result = worker.run(self);
                let _ = send.send(Event::Done(result));
            })?;
        Ok(Running { stop, events })
    }
}

struct Worker<'a> {
    stop: &'a AtomicBool,
    send: &'a Sender<Event>,
    last: Option<Instant>,
}

fn fraction(done: u64, total: u64) -> f32 {
    if total == 0 {
        return 1.0;
    }
    let scaled = (u128::from(done.min(total)) * 10_000) / u128::from(total);
    f32::from(u16::try_from(scaled).expect("progress fits")) / 10_000.0
}

impl Worker<'_> {
    fn progress(
        &mut self,
        done: u64,
        total: u64,
        step: Option<(u64, u64)>,
        label: impl FnOnce() -> Message,
    ) {
        let now = Instant::now();
        if self
            .last
            .is_some_and(|last| now.duration_since(last) < Duration::from_millis(80))
        {
            return;
        }
        self.last = Some(now);
        let current = fraction(done, total);
        let overall = step
            .map(|(index, count)| (fraction(index, count) + current * fraction(1, count)).min(1.0));
        let caption = label().map(|_, label| format!("{label}　{} / {}", size(done), size(total)));
        let _ = self.send.send(Event::Progress {
            caption,
            current,
            overall,
        });
    }

    fn calculate(
        &mut self,
        (path, file): (&Path, &File),
        algorithms: &[Algorithm],
        buffer: &mut [u8],
        index: usize,
        count: usize,
    ) -> Result<Digests, HashError> {
        let step = (
            u64::try_from(index).expect("index fits"),
            u64::try_from(count).expect("count fits"),
        );
        hashing::hash_file(file, algorithms, self.stop, buffer, |done, total| {
            self.progress(done, total, Some(step), || {
                Message::same(format!("{} / {count}　{}", index + 1, filename(path)))
            });
        })
    }

    fn batch(&mut self, files: &[PathBuf], algorithms: &[Algorithm]) -> Result<Outcome, HashError> {
        let mut complete = 0;
        let mut failed = 0;
        let mut buffer = vec![0; hashing::BUFFER_SIZE];
        for (index, path) in files.iter().enumerate() {
            if self.stop.load(Ordering::Relaxed) {
                return Err(HashError::Cancelled);
            }
            let result = hashing::open_source(path)
                .map_err(HashError::from)
                .and_then(|file| {
                    self.calculate((path, &file), algorithms, &mut buffer, index, files.len())
                });
            match result {
                Ok(_) => complete += 1,
                Err(HashError::Cancelled) => return Err(HashError::Cancelled),
                Err(_) => failed += 1,
            }
            if self.send.send(Event::BatchRow { index, result }).is_err() {
                break;
            }
        }
        Ok(Outcome::Batch { complete, failed })
    }

    fn run(&mut self, job: Job) -> Result<Outcome, HashError> {
        match job {
            Job::Scan {
                paths,
                known,
                recurse,
            } => scan_paths(paths, known, recurse, self.stop).map(Outcome::Added),
            Job::Batch { files, algorithms } => self.batch(&files, &algorithms),
            Job::Match {
                path,
                algorithms,
                expected,
            } => {
                let mut buffer = vec![0; hashing::BUFFER_SIZE];
                let file = hashing::open_source(&path)?;
                let digests = self.calculate((&path, &file), algorithms, &mut buffer, 0, 1)?;
                let found = digests
                    .values
                    .iter()
                    .find(|(_, value)| value.eq_ignore_ascii_case(&expected));
                let actual = match (found, digests.values.as_slice()) {
                    (Some((_, value)), _) | (None, [(_, value)]) => value.clone(),
                    (None, values) => values
                        .iter()
                        .map(|(kind, value)| format!("{}  {value}", kind.name()))
                        .collect::<Vec<_>>()
                        .join("\n"),
                };
                Ok(Outcome::Matched {
                    matched: found.map(|(kind, _)| *kind),
                    actual,
                })
            }
            Job::Compare {
                files: [a, b],
                algorithm,
            } => {
                let mut buffer = vec![0; hashing::BUFFER_SIZE];
                let first = hashing::open_source(&a)?;
                let second = hashing::open_source(&b)?;
                let left = self.calculate((&a, &first), &[algorithm], &mut buffer, 0, 2)?;
                let right = self.calculate((&b, &second), &[algorithm], &mut buffer, 1, 2)?;
                let exact = left.bytes == right.bytes && left.values == right.values;
                Ok(Outcome::Compared {
                    exact,
                    algorithm,
                    digests: [left, right],
                })
            }
            Job::Verify { list, directory } => {
                manifest::verify(&list, &directory, self.stop, |event| match event {
                    VerifyEvent::Row(row) => {
                        let _ = self.send.send(Event::Check(row));
                    }
                    VerifyEvent::Progress { line, done, total } => {
                        self.progress(done, total, None, || {
                            message!(
                                "驗證第 {line} 行",
                                "Verifying line {line}",
                                "{line} 行目を検証中"
                            )
                        });
                    }
                })
                .map(Outcome::Verified)
            }
            Job::Export {
                outputs,
                sources,
                protected,
                upper,
            } => Self::export(outputs, &sources, &protected, upper),
            Job::Report {
                output,
                rows,
                summary,
                language,
                protected,
            } => {
                output.ensure_unrelated(&protected)?;
                output.ensure_not_verified(&rows)?;
                output.write(|writer| manifest::write_report(writer, &rows, &summary, language))?;
                Ok(Outcome::Written(message!(
                    "已匯出校驗報告",
                    "Verification report exported",
                    "検証レポートをエクスポートしました"
                )))
            }
        }
    }

    fn export(
        outputs: Vec<(Algorithm, manifest::Output)>,
        sources: &[(PathBuf, Digests)],
        protected: &[PathBuf],
        upper: HexCase,
    ) -> Result<Outcome, HashError> {
        let mut names = Vec::new();
        for (kind, output) in &outputs {
            output.ensure_unrelated(protected)?;
            let directory = output.path.parent().ok_or_else(scope::blocked)?;
            manifest::write_manifest(&mut io::sink(), directory, *kind, sources, upper)?;
        }
        for (kind, output) in outputs {
            let directory = output.path.parent().ok_or_else(scope::blocked)?.to_owned();
            if let Err(error) = output
                .write(|writer| manifest::write_manifest(writer, &directory, kind, sources, upper))
            {
                let existing = if names.is_empty() {
                    message!(
                        "尚未寫入清單",
                        "No lists were written",
                        "書き込み済みの一覧はありません"
                    )
                } else {
                    message!(
                        "已寫入 {}",
                        "Written: {}",
                        "書き込み済み: {}",
                        names.join(", ")
                    )
                };
                let name = kind.manifest_name();
                let details = io_message(&error);
                let message = existing.map(|language, written| {
                    let detail = details.get(language);
                    match language {
                        Language::TraditionalChinese => {
                            format!("{written}，無法寫入 {name}（{detail}）")
                        }
                        Language::Japanese => {
                            format!("{written}。{name} に書き込めませんでした（{detail}）")
                        }
                        _ => format!("{written}. Could not write {name} ({detail})"),
                    }
                });
                return Err(message.io(io::ErrorKind::Other).into());
            }
            names.push(kind.manifest_name());
        }
        Ok(Outcome::Written(message!(
            "已匯出 {}",
            "Exported {}",
            "{} をエクスポートしました",
            names.join(", ")
        )))
    }
}
