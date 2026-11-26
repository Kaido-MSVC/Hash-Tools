use std::cell::RefCell;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::TryRecvError;
use std::time::Duration;

use arboard::Clipboard;
use rfd::{FileDialog, MessageButtons, MessageDialog, MessageDialogResult, MessageLevel};
use slint::winit_030::{EventResult, WinitWindowAccessor, winit::event::WindowEvent};
use slint::{ComponentHandle, Model, ModelRc, StandardListViewItem, Timer, TimerMode, VecModel};

use crate::hashing::{self, Algorithm, Digests, HashError, HexCase};
use crate::jobs::{self, Event, Input, Job, Outcome, Running};
use crate::manifest::{self, Verification};
use crate::settings::{Settings, Theme};
use crate::{Data, MainWindow};

type Rows = VecModel<ModelRc<StandardListViewItem>>;

struct FileRow {
    input: Input,
    result: Option<Result<Digests, HashError>>,
}

impl FileRow {
    fn display(&self, upper: HexCase) -> ModelRc<StandardListViewItem> {
        let (status, values) = match &self.result {
            None => ("待計算", String::new()),
            Some(Ok(value)) => {
                let summary = value
                    .values
                    .first()
                    .map_or_else(String::new, |(algorithm, hex)| {
                        hashing::display_hex(hex, upper).get(..20).map_or_else(
                            String::new,
                            |prefix| {
                                let more = if value.values.len() > 1 {
                                    format!(" +{}", value.values.len() - 1)
                                } else {
                                    String::new()
                                };
                                format!("{}  {prefix}…{more}", algorithm.name())
                            },
                        )
                    });
                ("完成", summary)
            }
            Some(Err(error)) => ("讀取失敗", error.to_string()),
        };
        row([
            jobs::filename(&self.input.path),
            jobs::size(self.input.size),
            status.into(),
            values,
        ])
    }
}

fn row<const N: usize>(cells: [String; N]) -> ModelRc<StandardListViewItem> {
    let items: Vec<_> = cells
        .into_iter()
        .map(|text| StandardListViewItem::from(text.as_str()))
        .collect();
    ModelRc::new(VecModel::from(items))
}

#[derive(Clone, Copy)]
enum Phase {
    Scan,
    Batch,
    Match,
    Compare,
    Verify,
    Write,
}

struct App {
    settings: Settings,
    files: Vec<FileRow>,
    file_model: Rc<Rows>,
    checks: Vec<Verification>,
    check_model: Rc<Rows>,
    source: Option<PathBuf>,
    file_a: Option<PathBuf>,
    file_b: Option<PathBuf>,
    list: Option<PathBuf>,
    directory: Option<PathBuf>,
    actual: Option<String>,
    pair: Option<(Algorithm, [Digests; 2])>,
    running: Option<(Phase, Running)>,
    dropped: Vec<PathBuf>,
}

impl App {
    fn new(window: &MainWindow) -> Self {
        let settings = Settings::load();
        let ui = window.global::<Data<'_>>();
        ui.set_version(concat!("v", env!("CARGO_PKG_VERSION")).into());
        ui.set_license_text(
            concat!(
                include_str!("../LICENSE"),
                "\n\n",
                include_str!("../THIRD-PARTY-NOTICES.md")
            )
            .into(),
        );
        ui.set_upper(settings.upper);
        ui.set_recursive(settings.recursive);
        ui.set_remember(settings.remember);
        ui.set_theme(settings.theme.index());
        ui.set_default_algorithm(algorithm_index(settings.algorithm));
        ui.set_compare_algorithm(algorithm_index(settings.algorithm));
        set_default(&ui, settings.algorithm);

        let file_model = Rc::new(Rows::default());
        let check_model = Rc::new(Rows::default());
        ui.set_files(ModelRc::from(Rc::clone(&file_model)));
        ui.set_checks(ModelRc::from(Rc::clone(&check_model)));
        ui.set_file_detail("選擇檔案列以查看完整路徑與雜湊值。".into());

        Self {
            settings,
            files: Vec::new(),
            file_model,
            checks: Vec::new(),
            check_model,
            source: None,
            file_a: None,
            file_b: None,
            list: None,
            directory: None,
            actual: None,
            pair: None,
            running: None,
            dropped: Vec::new(),
        }
    }

    fn start(&mut self, ui: &Data<'_>, phase: Phase, job: Job, status: &str) -> bool {
        if self.running.is_some() {
            return false;
        }
        let writing = job.is_writing();
        match job.start() {
            Ok(running) => {
                self.running = Some((phase, running));
                ui.set_busy(true);
                ui.set_can_cancel(!writing);
                ui.set_writing(writing);
                ui.set_file_progress(0.0);
                ui.set_overall_progress(0.0);
                ui.set_overall_unknown(matches!(phase, Phase::Scan | Phase::Verify));
                ui.set_progress_caption(status.into());
                ui.set_notice(status.into());
                true
            }
            Err(error) => {
                notice(ui, format!("無法啟動背景作業（{error}）"));
                false
            }
        }
    }

    fn poll(&mut self, ui: &Data<'_>) {
        for _ in 0..256 {
            let Some((phase, task)) = self.running.as_ref() else {
                break;
            };
            let phase = *phase;
            match task.events.try_recv() {
                Ok(Event::Progress {
                    caption,
                    current,
                    overall,
                }) => {
                    if !task.stop.load(Ordering::Relaxed) {
                        ui.set_progress_caption(caption.into());
                        ui.set_file_progress(current);
                        ui.set_overall_unknown(overall.is_none());
                        ui.set_overall_progress(overall.unwrap_or_default());
                    }
                }
                Ok(Event::BatchRow { index, result }) => {
                    if let Some(file) = self.files.get_mut(index) {
                        if let Ok(value) = &result {
                            file.input.size = value.bytes;
                        }
                        file.result = Some(result);
                        self.file_model
                            .set_row_data(index, file.display(self.settings.upper.into()));
                        if as_index(ui.get_file_index()) == Some(index) {
                            self.select_file(ui, ui.get_file_index());
                        }
                    }
                }
                Ok(Event::Check(record)) => {
                    self.check_model.push(row([
                        record.line.to_string(),
                        record.status.label().into(),
                        record.name.clone(),
                    ]));
                    self.checks.push(record);
                }
                Ok(Event::Done(outcome)) => {
                    let outcome = task.finish(outcome);
                    self.finish(ui, phase, outcome);
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.finish(ui, phase, Err(io::Error::other("背景作業意外中止").into()));
                }
            }
        }
    }

    fn finish(&mut self, ui: &Data<'_>, phase: Phase, result: Result<Outcome, HashError>) {
        self.running = None;
        ui.set_busy(false);
        ui.set_can_cancel(false);
        ui.set_writing(false);
        ui.set_progress_caption("".into());
        match result {
            Ok(Outcome::Added(scan)) => {
                let count = scan.files.len();
                for input in scan.files {
                    self.files.push(FileRow {
                        input,
                        result: None,
                    });
                }
                self.refresh_files(ui);
                let capped = if scan.limit_reached {
                    "，已達掃描容量上限"
                } else {
                    ""
                };
                notice(
                    ui,
                    format!(
                        "已加入 {count} 個檔案，略過 {} 個，重複 {} 個{capped}",
                        scan.skipped, scan.duplicates
                    ),
                );
            }
            Ok(Outcome::Batch { complete, failed }) => {
                ui.set_export_ready(self.can_export());
                notice(ui, format!("計算完成 {complete} 個，讀取失敗 {failed} 個"));
            }
            Ok(Outcome::Matched { exact, actual }) => {
                ui.set_actual(hashing::display_hex(&actual, self.settings.upper.into()).into());
                self.actual = Some(actual);
                let status = if exact { "一致" } else { "不一致" };
                ui.set_hash_verdict(status.into());
                notice(ui, format!("雜湊比對完成，結果{status}"));
            }
            Ok(Outcome::Compared {
                exact,
                algorithm,
                digests,
            }) => {
                self.pair = Some((algorithm, digests));
                self.display_pair(ui);
                let status = if exact {
                    "檔案大小與雜湊值一致"
                } else {
                    "檔案大小或雜湊值不一致"
                };
                ui.set_pair_verdict(status.into());
                notice(ui, status);
            }
            Ok(Outcome::Verified(counts)) => {
                ui.set_check_summary(counts.summary().into());
                if !self.checks.is_empty() {
                    ui.set_check_index(0);
                    self.select_check(ui, 0);
                }
                ui.set_report_ready(true);
                notice(ui, format!("驗證完成，共 {} 筆", self.checks.len()));
            }
            Ok(Outcome::Written(message)) => notice(ui, message),
            Err(error) => {
                let message = if matches!(error, HashError::Cancelled) {
                    "作業已取消".to_owned()
                } else {
                    format!("無法完成（{error}）")
                };
                match phase {
                    Phase::Match => ui.set_hash_verdict(message.clone().into()),
                    Phase::Compare => ui.set_pair_verdict(message.clone().into()),
                    Phase::Verify => {
                        let mut counts = manifest::Counts::default();
                        for record in &self.checks {
                            counts.add(record.status);
                        }
                        let summary = if self.checks.is_empty() {
                            message.clone()
                        } else {
                            format!("部分結果　{}", counts.summary())
                        };
                        ui.set_check_summary(summary.into());
                        if !self.checks.is_empty() {
                            ui.set_check_index(0);
                            self.select_check(ui, 0);
                        }
                    }
                    _ => {}
                }
                notice(ui, message);
            }
        }
    }

    fn refresh_files(&self, ui: &Data<'_>) {
        self.file_model.set_vec(
            self.files
                .iter()
                .map(|file| file.display(self.settings.upper.into()))
                .collect::<Vec<_>>(),
        );
        ui.set_file_count(i32::try_from(self.files.len()).expect("file limit fits in i32"));
        ui.set_export_ready(self.can_export());
        if as_index(ui.get_file_index()).is_none_or(|index| index >= self.files.len()) {
            ui.set_file_index(if self.files.is_empty() { -1 } else { 0 });
        }
        self.select_file(ui, ui.get_file_index());
    }

    fn can_export(&self) -> bool {
        !self.files.is_empty()
            && self
                .files
                .iter()
                .all(|row| matches!(row.result, Some(Ok(_))))
    }

    fn select_file(&self, ui: &Data<'_>, index: i32) {
        let file = as_index(index).and_then(|index| self.files.get(index));
        ui.set_file_copyable(file.is_some_and(|row| matches!(row.result, Some(Ok(_)))));
        if let Some(file) = file {
            let body = match &file.result {
                Some(Ok(values)) => values.formatted(self.settings.upper.into()),
                Some(Err(error)) => error.to_string(),
                None => "待計算".to_owned(),
            };
            let detail = format!("{}\n{body}", file.input.path.display());
            ui.set_file_detail(detail.into());
        } else {
            ui.set_file_detail("選擇檔案列以查看完整路徑與雜湊值。".into());
        }
    }

    fn select_check(&self, ui: &Data<'_>, index: i32) {
        let info = as_index(index)
            .and_then(|index| self.checks.get(index))
            .map_or_else(String::new, |row| {
                format!(
                    "第 {} 行　{}　{}\n{}",
                    row.line,
                    row.status.label(),
                    row.name,
                    row.details
                )
            });
        ui.set_check_detail(info.into());
    }

    fn save(&self, ui: &Data<'_>) {
        if let Err(error) = self.settings.save() {
            notice(ui, format!("無法儲存設定（{error}）"));
        }
    }

    fn update_settings(&mut self, ui: &Data<'_>) {
        if self.running.is_some() {
            return;
        }
        let old_algorithm = self.settings.algorithm;
        let old_upper = self.settings.upper;
        self.settings.theme = Theme::from_index(ui.get_theme());
        self.settings.upper = ui.get_upper();
        self.settings.algorithm = algorithm(ui.get_default_algorithm());
        self.settings.recursive = ui.get_recursive();
        self.settings.remember = ui.get_remember();
        if !self.settings.remember {
            self.settings.directory = None;
        }
        if old_algorithm != self.settings.algorithm {
            set_default(ui, self.settings.algorithm);
            ui.set_compare_algorithm(algorithm_index(self.settings.algorithm));
            self.clear_pair(ui);
        }
        if old_upper != self.settings.upper {
            self.refresh_files(ui);
            self.display_pair(ui);
            if let Some(value) = &self.actual {
                ui.set_actual(hashing::display_hex(value, self.settings.upper.into()).into());
            }
        }
        self.save(ui);
    }

    fn remember(&mut self, ui: &Data<'_>, path: &Path) {
        if self.settings.remember {
            self.settings.directory = Some(path.to_owned());
            self.save(ui);
        }
    }

    fn dialog(&self, window: &MainWindow, title: &str) -> FileDialog {
        let mut dialog = FileDialog::new().set_title(title);
        dialog = window
            .window()
            .with_winit_window(|parent| dialog.clone().set_parent(parent))
            .unwrap_or(dialog);
        if let Some(directory) = &self.settings.directory {
            dialog = dialog.set_directory(directory);
        }
        dialog
    }

    fn pick(&mut self, window: &MainWindow, target: i32) {
        if self.running.is_some() {
            return;
        }
        let ui = window.global::<Data<'_>>();
        let title = match target {
            0 => "新增檔案",
            1 => "新增資料夾",
            2 => "選擇來源檔案",
            3 => "選擇檔案 A",
            4 => "選擇檔案 B",
            5 => "選擇校驗清單",
            6 => "選擇驗證資料夾",
            _ => return,
        };
        let dialog = self.dialog(window, title);
        if target == 0 {
            if let Some(paths) = dialog.pick_files() {
                if let Some(parent) = paths.first().and_then(|path| path.parent()) {
                    self.remember(&ui, parent);
                }
                self.add(&ui, paths);
            }
            return;
        }
        let folder = matches!(target, 1 | 6);
        let selected = if folder {
            dialog.pick_folder()
        } else {
            dialog.pick_file()
        };
        let Some(path) = selected else {
            return;
        };
        if folder {
            self.remember(&ui, &path);
        } else if let Some(parent) = path.parent() {
            self.remember(&ui, parent);
        }
        let text = path.to_string_lossy().as_ref().into();
        match target {
            1 => self.add(&ui, vec![path]),
            2 => {
                self.source = Some(path);
                ui.set_source(text);
                self.clear_actual(&ui);
            }
            3 => {
                self.file_a = Some(path);
                ui.set_file_a(text);
                self.clear_pair(&ui);
            }
            4 => {
                self.file_b = Some(path);
                ui.set_file_b(text);
                self.clear_pair(&ui);
            }
            5 => {
                self.list = Some(path);
                ui.set_manifest(text);
                self.clear_checks(&ui);
            }
            6 => {
                self.directory = Some(path);
                ui.set_directory(text);
                self.clear_checks(&ui);
            }
            _ => {}
        }
    }

    fn add(&mut self, ui: &Data<'_>, paths: Vec<PathBuf>) {
        let known = self
            .files
            .iter()
            .map(|row| row.input.path.clone())
            .collect();
        let job = Job::Scan {
            paths,
            known,
            recurse: ui.get_recursive().into(),
        };
        self.start(ui, Phase::Scan, job, "正在加入檔案…");
    }

    fn clear_actual(&mut self, ui: &Data<'_>) {
        self.actual = None;
        ui.set_actual("".into());
        ui.set_hash_verdict("".into());
    }

    fn change_expected(&mut self, ui: &Data<'_>) {
        self.clear_actual(ui);
        let expected = ui.get_expected();
        let label = if let Some(algorithm) = Algorithm::identify(expected.as_str()) {
            let legacy = if matches!(algorithm, Algorithm::Md5 | Algorithm::Sha1) {
                "（舊格式相容）"
            } else {
                ""
            };
            format!("已辨識為 {}{legacy}", algorithm.name())
        } else if expected.is_empty() {
            String::new()
        } else {
            "格式錯誤，請輸入 32、40、64 或 128 個十六進位字元。".into()
        };
        ui.set_identified(label.into());
    }

    fn clear_pair(&mut self, ui: &Data<'_>) {
        self.pair = None;
        ui.set_pair_values("".into());
        ui.set_pair_verdict("".into());
    }

    fn display_pair(&self, ui: &Data<'_>) {
        if let Some((algorithm, [a, b])) = &self.pair {
            let left = self
                .file_a
                .as_deref()
                .map(jobs::filename)
                .unwrap_or_default();
            let right = self
                .file_b
                .as_deref()
                .map(jobs::filename)
                .unwrap_or_default();
            let left_hex = hashing::display_hex(
                a.value(*algorithm).unwrap_or_default(),
                self.settings.upper.into(),
            );
            let right_hex = hashing::display_hex(
                b.value(*algorithm).unwrap_or_default(),
                self.settings.upper.into(),
            );
            let values = format!(
                "檔案 A　{left}　{} 位元組\n{}  {left_hex}\n\n檔案 B　{right}　{} 位元組\n{}  {right_hex}",
                a.bytes,
                algorithm.name(),
                b.bytes,
                algorithm.name()
            );
            ui.set_pair_values(values.into());
        }
    }

    fn clear_checks(&mut self, ui: &Data<'_>) {
        self.checks.clear();
        self.check_model.set_vec(Vec::new());
        ui.set_check_index(-1);
        ui.set_report_ready(false);
        ui.set_check_summary("".into());
        ui.set_check_detail("".into());
    }

    fn run_batch(&mut self, ui: &Data<'_>) {
        let algorithms = Algorithm::ALL
            .into_iter()
            .zip([
                ui.get_md5(),
                ui.get_sha1(),
                ui.get_sha256(),
                ui.get_sha512(),
            ])
            .filter_map(|(kind, chosen)| chosen.then_some(kind))
            .collect::<Vec<_>>();
        if self.files.is_empty() || algorithms.is_empty() {
            return;
        }
        let files = self
            .files
            .iter()
            .map(|row| row.input.path.clone())
            .collect();
        if self.start(
            ui,
            Phase::Batch,
            Job::Batch { files, algorithms },
            "正在計算雜湊值…",
        ) {
            for file in &mut self.files {
                file.result = None;
            }
            self.refresh_files(ui);
        }
    }

    fn run_match(&mut self, ui: &Data<'_>) {
        let Some(path) = self.source.clone() else {
            return;
        };
        let expected = ui.get_expected();
        let expected = expected.as_str().trim();
        self.clear_actual(ui);
        let Some(algorithm) = Algorithm::identify(expected) else {
            ui.set_hash_verdict("格式錯誤".into());
            return;
        };
        self.start(
            ui,
            Phase::Match,
            Job::Match {
                path,
                algorithm,
                expected: expected.to_owned(),
            },
            "正在比對雜湊值…",
        );
    }

    fn run_compare(&mut self, ui: &Data<'_>) {
        let (Some(a), Some(b)) = (self.file_a.clone(), self.file_b.clone()) else {
            return;
        };
        self.clear_pair(ui);
        self.start(
            ui,
            Phase::Compare,
            Job::Compare {
                files: [a, b],
                algorithm: algorithm(ui.get_compare_algorithm()),
            },
            "正在讀取比對檔案…",
        );
    }

    fn run_verify(&mut self, ui: &Data<'_>) {
        let (Some(list), Some(directory)) = (self.list.clone(), self.directory.clone()) else {
            return;
        };
        self.clear_checks(ui);
        self.start(
            ui,
            Phase::Verify,
            Job::Verify { list, directory },
            "正在驗證清單…",
        );
    }

    fn export(&mut self, window: &MainWindow) -> io::Result<()> {
        let ui = window.global::<Data<'_>>();
        if !self.can_export() {
            return Err(io::Error::other("清單內仍有未完成計算的檔案"));
        }
        let sources: Vec<_> = self
            .files
            .iter()
            .filter_map(|row| {
                let value = row.result.as_ref()?.as_ref().ok()?;
                Some((row.input.path.clone(), value.clone()))
            })
            .collect();
        if sources.is_empty() {
            return Ok(());
        }
        let Some(folder) = self
            .dialog(window, "選擇來源檔案的共同上層資料夾")
            .pick_folder()
        else {
            return Ok(());
        };
        let outputs = Algorithm::ALL
            .into_iter()
            .filter(|kind| {
                sources
                    .iter()
                    .any(|(_, digests)| digests.value(*kind).is_some())
            })
            .map(|kind| {
                manifest::Output::inspect(&folder.join(kind.manifest_name()))
                    .map(|output| (kind, output))
            })
            .collect::<io::Result<Vec<_>>>()?;
        if !confirm(window, outputs.iter().map(|(_, output)| output)) {
            return Ok(());
        }
        self.remember(&ui, &folder);
        let protected = self
            .files
            .iter()
            .map(|row| row.input.path.clone())
            .collect();
        let job = Job::Export {
            outputs,
            sources,
            protected,
            upper: self.settings.upper.into(),
        };
        self.start(&ui, Phase::Write, job, "正在匯出校驗清單…");
        Ok(())
    }

    fn report(&mut self, window: &MainWindow) -> io::Result<()> {
        let ui = window.global::<Data<'_>>();
        if !ui.get_report_ready() {
            return Ok(());
        }
        let Some(path) = self
            .dialog(window, "匯出校驗報告")
            .add_filter("文字檔", &["txt"])
            .set_file_name("Hash-Tools-report.txt")
            .save_file()
        else {
            return Ok(());
        };
        let output = manifest::Output::inspect(&path)?;
        if !confirm(window, std::iter::once(&output)) {
            return Ok(());
        }
        let protected = self.list.iter().cloned().collect();
        let job = Job::Report {
            output,
            rows: self.checks.clone(),
            summary: ui.get_check_summary().to_string(),
            protected,
        };
        self.start(&ui, Phase::Write, job, "正在匯出校驗報告…");
        Ok(())
    }

    fn action(&mut self, window: &MainWindow, action: i32) {
        let ui = window.global::<Data<'_>>();
        if matches!(action, 3 | 7 | 9) {
            let message = match action {
                3 => as_index(ui.get_file_index())
                    .and_then(|index| self.files.get(index))
                    .and_then(|row| row.result.as_ref()?.as_ref().ok())
                    .map(|values| values.formatted(self.settings.upper.into())),
                7 => self
                    .actual
                    .as_ref()
                    .map(|text| hashing::display_hex(text, self.settings.upper.into())),
                _ => Some(ui.get_pair_values().to_string()),
            };
            if let Some(text) = message.filter(|text| !text.is_empty()) {
                copy(&ui, text);
            }
            return;
        }
        if action == 12 {
            if let Some((phase, running)) = &self.running
                && !matches!(phase, Phase::Write)
            {
                running.stop.store(true, Ordering::Relaxed);
                ui.set_can_cancel(false);
                ui.set_progress_caption("正在取消，等候目前的檔案讀取結束…".into());
            }
            return;
        }
        if self.running.is_some() {
            return;
        }
        match action {
            0 => self.run_batch(&ui),
            1 => {
                if let Some(index) =
                    as_index(ui.get_file_index()).filter(|index| *index < self.files.len())
                {
                    self.files.remove(index);
                    self.refresh_files(&ui);
                }
            }
            2 => {
                self.files.clear();
                self.refresh_files(&ui);
                notice(&ui, "已清除檔案清單");
            }
            4 => {
                if let Err(error) = self.export(window) {
                    notice(&ui, format!("無法匯出（{error}）"));
                }
            }
            5 => self.run_match(&ui),
            6 => {
                self.source = None;
                ui.set_source("".into());
                ui.set_expected("".into());
                self.change_expected(&ui);
            }
            8 => self.run_compare(&ui),
            10 => self.run_verify(&ui),
            11 => {
                if let Err(error) = self.report(window) {
                    notice(&ui, format!("無法匯出（{error}）"));
                }
            }
            _ => {}
        }
    }
}

fn as_index(index: i32) -> Option<usize> {
    usize::try_from(index).ok()
}

fn algorithm(index: i32) -> Algorithm {
    as_index(index)
        .and_then(|index| Algorithm::ALL.get(index).copied())
        .unwrap_or_default()
}

fn algorithm_index(value: Algorithm) -> i32 {
    i32::try_from(value.index()).expect("algorithm index fits")
}

fn set_default(ui: &Data<'_>, kind: Algorithm) {
    ui.set_md5(kind == Algorithm::Md5);
    ui.set_sha1(kind == Algorithm::Sha1);
    ui.set_sha256(kind == Algorithm::Sha256);
    ui.set_sha512(kind == Algorithm::Sha512);
}

fn notice(ui: &Data<'_>, text: impl Into<slint::SharedString>) {
    ui.set_notice(text.into());
}

fn copy(ui: &Data<'_>, text: String) {
    match Clipboard::new().and_then(|mut clipboard| clipboard.set_text(text)) {
        Ok(()) => notice(ui, "已複製到剪貼簿"),
        Err(error) => notice(ui, format!("無法使用剪貼簿（{error}）")),
    }
}

fn confirm<'a>(window: &MainWindow, outputs: impl Iterator<Item = &'a manifest::Output>) -> bool {
    let paths: Vec<_> = outputs
        .filter(|output| output.needs_confirmation())
        .map(|output| output.path.display().to_string())
        .collect();
    if paths.is_empty() {
        return true;
    }
    let dialog = MessageDialog::new()
        .set_level(MessageLevel::Warning)
        .set_title("確認覆寫")
        .set_description(format!(
            "以下檔案已存在。要覆寫這些檔案嗎？\n\n{}",
            paths.join("\n")
        ))
        .set_buttons(MessageButtons::YesNo);
    let dialog = window
        .window()
        .with_winit_window(|parent| dialog.clone().set_parent(parent))
        .unwrap_or(dialog);
    dialog.show() == MessageDialogResult::Yes
}

pub(crate) fn connect(window: &MainWindow) -> Timer {
    let app = Rc::new(RefCell::new(App::new(window)));
    let ui = window.global::<Data<'_>>();

    macro_rules! bind {
        ($callback:ident, |$app:ident, $window:ident $(, $arg:ident)?| $body:expr) => {{
            let state = Rc::clone(&app);
            let weak = window.as_weak();
            ui.$callback(move |$($arg)?| {
                if let (Some($window), Ok(mut state)) = (weak.upgrade(), state.try_borrow_mut()) {
                    let $app = &mut *state;
                    $body;
                }
            });
        }};
    }

    bind!(on_action, |app, window, index| app.action(&window, index));
    bind!(on_pick, |app, window, index| app.pick(&window, index));
    bind!(on_select_file, |app, window, index| app
        .select_file(&window.global::<Data<'_>>(), index));
    bind!(on_select_check, |app, window, index| app
        .select_check(&window.global::<Data<'_>>(), index));
    bind!(on_expected_edited, |app, window| app
        .change_expected(&window.global::<Data<'_>>()));
    bind!(on_compare_edited, |app, window| app
        .clear_pair(&window.global::<Data<'_>>()));
    bind!(on_save_settings, |app, window| app
        .update_settings(&window.global::<Data<'_>>()));

    let weak = window.as_weak();
    window.window().on_close_requested(move || {
        if weak
            .upgrade()
            .is_some_and(|window| window.global::<Data<'_>>().get_writing())
        {
            slint::CloseRequestResponse::KeepWindowShown
        } else {
            slint::CloseRequestResponse::HideWindow
        }
    });

    let weak = window.as_weak();
    let drop_state = Rc::clone(&app);
    window
        .window()
        .on_winit_window_event(move |_window, event| {
            if let Some(window) = weak.upgrade()
                && let Ok(mut app) = drop_state.try_borrow_mut()
            {
                let ui = window.global::<Data<'_>>();
                match event {
                    WindowEvent::HoveredFile(_) if app.running.is_none() && ui.get_page() == 0 => {
                        ui.set_dragging(true);
                    }
                    WindowEvent::HoveredFileCancelled => ui.set_dragging(false),
                    WindowEvent::DroppedFile(path)
                        if app.running.is_none() && ui.get_page() == 0 =>
                    {
                        ui.set_dragging(false);
                        app.dropped.push(path.clone());
                    }
                    _ => {}
                }
            }
            EventResult::Propagate
        });

    let weak = window.as_weak();
    let timer = Timer::default();
    timer.start(TimerMode::Repeated, Duration::from_millis(45), move || {
        if let Some(window) = weak.upgrade()
            && let Ok(mut app) = app.try_borrow_mut()
        {
            let ui = window.global::<Data<'_>>();
            app.poll(&ui);
            if !app.dropped.is_empty() && app.running.is_none() {
                let paths = std::mem::take(&mut app.dropped);
                app.add(&ui, paths);
            }
        }
    });
    timer
}
