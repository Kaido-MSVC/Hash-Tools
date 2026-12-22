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
use crate::i18n::{Language, Message, io_message, message};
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
    fn display(&self, upper: HexCase, language: Language) -> ModelRc<StandardListViewItem> {
        let (status, values) = match &self.result {
            None => (message!("待計算", "Pending", "計算待ち"), String::new()),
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
                (message!("完成", "Done", "完了"), summary)
            }
            Some(Err(error)) => (
                message!("讀取失敗", "Read error", "読み取りエラー"),
                error.message().get(language).to_owned(),
            ),
        };
        row([
            jobs::filename(&self.input.path),
            jobs::size(self.input.size),
            status.get(language).to_owned(),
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

fn check_row(record: &Verification, language: Language) -> ModelRc<StandardListViewItem> {
    row([
        record.line.to_string(),
        record.status.label().get(language).to_owned(),
        record.name.clone(),
    ])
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
    language: Language,
    files: Vec<FileRow>,
    file_model: Rc<Rows>,
    checks: Vec<Verification>,
    check_model: Rc<Rows>,
    source: Option<PathBuf>,
    file_a: Option<PathBuf>,
    file_b: Option<PathBuf>,
    list: Option<PathBuf>,
    directory: Option<PathBuf>,
    actual: Option<Digests>,
    pair: Option<(Algorithm, [Digests; 2])>,
    running: Option<(Phase, Running)>,
    dropped: Vec<PathBuf>,
}

impl App {
    fn new(window: &MainWindow, settings: Settings, language: Language) -> Self {
        let ui = window.global::<Data<'_>>();
        check_algorithm_names(&ui);
        ui.set_version(concat!("v", env!("CARGO_PKG_VERSION")).into());
        ui.set_license_text(
            concat!(
                include_str!("../LICENSE"),
                "\n\n",
                include_str!("../THIRD-PARTY-NOTICES.md")
            )
            .into(),
        );
        ui.set_language(settings.language.index());
        ui.set_resolved_language(language.index());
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
        ui.set_file_detail_text(
            message!(
                "選擇檔案列以查看完整路徑與雜湊值。",
                "Select a file to view its full path and hashes.",
                "ファイルを選択するとフルパスとハッシュ値が表示されます。"
            )
            .into(),
        );

        Self {
            settings,
            language,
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

    fn start(&mut self, ui: &Data<'_>, phase: Phase, job: Job, status: Message) -> bool {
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
                ui.set_progress_caption_text(status.clone().into());
                notice(ui, status);
                true
            }
            Err(error) => {
                notice(
                    ui,
                    message!(
                        "無法啟動背景作業（{error}）",
                        "Could not start the background task ({error})",
                        "バックグラウンド処理を開始できませんでした（{error}）"
                    ),
                );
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
                        ui.set_progress_caption_text(caption.into());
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
                        self.file_model.set_row_data(
                            index,
                            file.display(self.settings.upper.into(), self.language),
                        );
                        if as_index(ui.get_file_index()) == Some(index) {
                            self.select_file(ui, ui.get_file_index());
                        }
                    }
                }
                Ok(Event::Check(record)) => {
                    self.check_model.push(check_row(&record, self.language));
                    self.checks.push(record);
                }
                Ok(Event::Done(outcome)) => {
                    let outcome = task.finish(outcome);
                    self.finish(ui, phase, outcome);
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.finish(
                        ui,
                        phase,
                        Err(message!(
                            "背景作業意外中止",
                            "The background task ended unexpectedly",
                            "バックグラウンド処理が予期せず終了しました"
                        )
                        .io(io::ErrorKind::Other)
                        .into()),
                    );
                }
            }
        }
    }

    fn finish(&mut self, ui: &Data<'_>, phase: Phase, result: Result<Outcome, HashError>) {
        self.running = None;
        ui.set_busy(false);
        ui.set_can_cancel(false);
        ui.set_writing(false);
        ui.set_progress_caption_text(Message::default().into());
        match result {
            Ok(Outcome::Added(scan)) => {
                let status = scan_notice(&scan);
                for input in scan.files {
                    self.files.push(FileRow {
                        input,
                        result: None,
                    });
                }
                self.refresh_files(ui);
                notice(ui, status);
            }
            Ok(Outcome::Batch { complete, failed }) => {
                ui.set_export_ready(self.can_export());
                notice(
                    ui,
                    message!(
                        "計算完成 {complete} 個，讀取失敗 {failed} 個",
                        "Calculated: {complete} · Read errors: {failed}",
                        "計算完了: {complete} 件、読み取りエラー: {failed} 件"
                    ),
                );
            }
            Ok(Outcome::Matched { matched, digests }) => {
                ui.set_actual(digests.unlabeled(self.settings.upper.into()).into());
                self.actual = Some(digests);
                let status = if let Some(algorithm) = matched {
                    message!("一致（{}）", "Match ({})", "一致（{}）", algorithm.name())
                } else {
                    message!("不一致", "Mismatch", "不一致")
                };
                ui.set_hash_verdict_text(status.clone().into());
                notice(ui, status);
            }
            Ok(Outcome::Compared {
                exact,
                algorithm,
                digests,
            }) => {
                self.pair = Some((algorithm, digests));
                self.display_pair(ui);
                let status = if exact {
                    message!(
                        "檔案大小與雜湊值一致",
                        "File sizes and hashes match",
                        "ファイルサイズとハッシュ値が一致しました"
                    )
                } else {
                    message!(
                        "檔案大小或雜湊值不一致",
                        "File sizes or hashes differ",
                        "ファイルサイズまたはハッシュ値が一致しません"
                    )
                };
                ui.set_pair_verdict_text(status.clone().into());
                notice(ui, status);
            }
            Ok(Outcome::Verified(counts)) => {
                ui.set_check_summary_text(counts.summary().into());
                if !self.checks.is_empty() {
                    ui.set_check_index(0);
                    self.select_check(ui, 0);
                }
                ui.set_report_ready(true);
                notice(
                    ui,
                    message!(
                        "驗證完成，共 {} 筆",
                        "Verification complete · Entries: {}",
                        "検証完了: 全 {} 件",
                        self.checks.len()
                    ),
                );
            }
            Ok(Outcome::Written(message)) => notice(ui, message),
            Err(error) => self.finish_error(ui, phase, &error),
        }
    }

    fn finish_error(&self, ui: &Data<'_>, phase: Phase, error: &HashError) {
        let message = if matches!(error, HashError::Cancelled) {
            message!("作業已取消", "Task canceled", "処理をキャンセルしました")
        } else {
            error.message().map(|language, detail| {
                message!(
                    "無法完成（{detail}）",
                    "Could not complete the task ({detail})",
                    "処理を完了できませんでした（{detail}）"
                )
                .get(language)
                .to_owned()
            })
        };
        match phase {
            Phase::Match => ui.set_hash_verdict_text(message.clone().into()),
            Phase::Compare => ui.set_pair_verdict_text(message.clone().into()),
            Phase::Verify => {
                let mut counts = manifest::Counts::default();
                for record in &self.checks {
                    counts.add(record.status);
                }
                let summary = if self.checks.is_empty() {
                    message.clone()
                } else {
                    counts.summary().map(|language, summary| match language {
                        Language::TraditionalChinese => format!("部分結果　{summary}"),
                        Language::Japanese => format!("途中結果　{summary}"),
                        _ => format!("Partial results · {summary}"),
                    })
                };
                ui.set_check_summary_text(summary.into());
                if !self.checks.is_empty() {
                    ui.set_check_index(0);
                    self.select_check(ui, 0);
                }
            }
            _ => {}
        }
        notice(ui, message);
    }

    fn refresh_files(&self, ui: &Data<'_>) {
        self.file_model.set_vec(
            self.files
                .iter()
                .map(|file| file.display(self.settings.upper.into(), self.language))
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
                Some(Ok(values)) => Message::same(values.formatted(self.settings.upper.into())),
                Some(Err(error)) => error.message(),
                None => message!("待計算", "Pending", "計算待ち"),
            };
            let detail = body.map(|_, text| format!("{}\n{text}", file.input.path.display()));
            ui.set_file_detail_text(detail.into());
        } else {
            ui.set_file_detail_text(
                message!(
                    "選擇檔案列以查看完整路徑與雜湊值。",
                    "Select a file to view its full path and hashes.",
                    "ファイルを選択するとフルパスとハッシュ値が表示されます。"
                )
                .into(),
            );
        }
    }

    fn select_check(&self, ui: &Data<'_>, index: i32) {
        let info = as_index(index)
            .and_then(|index| self.checks.get(index))
            .map_or_else(Message::default, |row| {
                row.details.map(|language, details| {
                    let status = row.status.label();
                    let status = status.get(language);
                    match language {
                        Language::TraditionalChinese => {
                            format!("第 {} 行　{status}　{}\n{details}", row.line, row.name)
                        }
                        Language::Japanese => {
                            format!("{} 行目　{status}　{}\n{details}", row.line, row.name)
                        }
                        _ => format!("Line {} · {status} · {}\n{details}", row.line, row.name),
                    }
                })
            });
        ui.set_check_detail_text(info.into());
    }

    fn save(&self, ui: &Data<'_>) {
        if let Err(error) = self.settings.save() {
            notice(
                ui,
                io_message(&error).map(|language, detail| {
                    message!(
                        "無法儲存設定（{detail}）",
                        "Could not save settings ({detail})",
                        "設定を保存できませんでした（{detail}）"
                    )
                    .get(language)
                    .to_owned()
                }),
            );
        }
    }

    fn switch_language(&mut self, ui: &Data<'_>) {
        let choice = Language::from_index(ui.get_language());
        let language = choice.resolve();
        if let Err(error) = language.select_catalog() {
            ui.set_language(self.settings.language.index());
            notice(
                ui,
                message!(
                    "無法切換語言（{error}）",
                    "Could not change language ({error})",
                    "言語を切り替えられませんでした（{error}）"
                ),
            );
            return;
        }
        self.settings.language = choice;
        self.language = language;
        ui.set_resolved_language(language.index());
        for (index, file) in self.files.iter().enumerate() {
            self.file_model
                .set_row_data(index, file.display(self.settings.upper.into(), language));
        }
        for (index, record) in self.checks.iter().enumerate() {
            self.check_model
                .set_row_data(index, check_row(record, language));
        }
        self.save(ui);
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
                ui.set_actual(value.unlabeled(self.settings.upper.into()).into());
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

    fn dialog(&self, window: &MainWindow, title: &Message) -> FileDialog {
        let mut dialog = FileDialog::new().set_title(title.get(self.language));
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
            0 => message!("新增檔案", "Add files", "ファイルを追加"),
            1 => message!("新增資料夾", "Add folder", "フォルダーを追加"),
            2 => message!("選擇來源檔案", "Select source file", "対象ファイルを選択"),
            3 => message!("選擇檔案 A", "Select file A", "ファイル A を選択"),
            4 => message!("選擇檔案 B", "Select file B", "ファイル B を選択"),
            5 => message!(
                "選擇校驗清單",
                "Select checksum list",
                "チェックサム一覧を選択"
            ),
            6 => message!(
                "選擇驗證資料夾",
                "Select folder to verify",
                "検証対象フォルダーを選択"
            ),
            _ => return,
        };
        let folder = matches!(target, 1 | 6);
        let mut dialog = self.dialog(window, &title);
        if !folder {
            let label = message!("所有檔案", "All files", "すべてのファイル");
            dialog = dialog.add_filter(label.get(self.language), &["*"]);
        }
        if target == 0 {
            if let Some(paths) = dialog.pick_files() {
                if let Some(parent) = paths.first().and_then(|path| path.parent()) {
                    self.remember(&ui, parent);
                }
                self.add(&ui, paths);
            }
            return;
        }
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
        self.start(
            ui,
            Phase::Scan,
            job,
            message!(
                "正在加入檔案…",
                "Adding files…",
                "ファイルを追加しています…"
            ),
        );
    }

    fn clear_actual(&mut self, ui: &Data<'_>) {
        self.actual = None;
        ui.set_actual("".into());
        ui.set_hash_verdict_text(Message::default().into());
    }

    fn change_expected(&mut self, ui: &Data<'_>) {
        self.clear_actual(ui);
        Self::identify_expected(ui);
    }

    fn identify_expected(ui: &Data<'_>) {
        let expected = ui.get_expected();
        let chosen = match_algorithm(ui);
        let label = match (Algorithm::choices(expected.as_str(), chosen), chosen) {
            ([], _) if expected.is_empty() => Message::default(),
            ([], Some(chosen)) => message!(
                "格式錯誤，{} 需要 {} 個十六進位字元，可加 0x 開頭。",
                "Invalid format. {} needs {} hexadecimal characters, with or without 0x.",
                "形式エラー。{} には 16 進数 {} 文字が必要です（先頭の 0x は省略可）。",
                chosen.name(),
                chosen.digits()
            ),
            ([], None) => message!(
                "格式錯誤，請輸入 32、40、64 或 128 個十六進位字元，可加 0x 開頭。",
                "Enter 32, 40, 64, or 128 hexadecimal characters, with or without 0x.",
                "16 進数で 32、40、64、128 文字のいずれかを入力してください（先頭の 0x は省略可）。"
            ),
            (_, Some(chosen)) => message!(
                "只以 {} 比對。",
                "Only {} will be checked.",
                "{} のみで照合します。",
                chosen.name()
            ),
            ([algorithm @ (Algorithm::Md5 | Algorithm::Sha1)], None) => message!(
                "已辨識為 {}（舊格式相容）",
                "Detected {} (legacy compatibility)",
                "{} と判定しました（旧形式との互換用）",
                algorithm.name()
            ),
            ([algorithm], None) => message!(
                "已辨識為 {}",
                "Detected {}",
                "{} と判定しました",
                algorithm.name()
            ),
            (candidates, None) => message!(
                "可能為 {}，比對時會全部檢查。",
                "Possible algorithms: {}. All will be checked.",
                "候補: {}。照合時にすべて確認します。",
                candidates
                    .iter()
                    .map(|kind| kind.name())
                    .collect::<Vec<_>>()
                    .join(" / ")
            ),
        };
        ui.set_identified_text(label.into());
    }

    fn clear_pair(&mut self, ui: &Data<'_>) {
        self.pair = None;
        ui.set_pair_values_text(Message::default().into());
        ui.set_pair_verdict_text(Message::default().into());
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
            let values = message!(
                "檔案 A　{left}　{} 位元組\n{}  {left_hex}\n\n檔案 B　{right}　{} 位元組\n{}  {right_hex}",
                "File A  {left}  {} bytes\n{}  {left_hex}\n\nFile B  {right}  {} bytes\n{}  {right_hex}",
                "ファイル A　{left}　{} バイト\n{}  {left_hex}\n\nファイル B　{right}　{} バイト\n{}  {right_hex}",
                a.bytes,
                algorithm.name(),
                b.bytes,
                algorithm.name()
            );
            ui.set_pair_values_text(values.into());
        }
    }

    fn clear_checks(&mut self, ui: &Data<'_>) {
        self.checks.clear();
        self.check_model.set_vec(Vec::new());
        ui.set_check_index(-1);
        ui.set_report_ready(false);
        ui.set_check_summary_text(Message::default().into());
        ui.set_check_detail_text(Message::default().into());
    }

    fn run_batch(&mut self, ui: &Data<'_>) {
        let algorithms = Algorithm::ALL
            .into_iter()
            .filter(|kind| is_checked(ui, *kind))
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
            message!(
                "正在計算雜湊值…",
                "Calculating hashes…",
                "ハッシュ値を計算しています…"
            ),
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
        self.clear_actual(ui);
        let algorithms = Algorithm::choices(expected.as_str(), match_algorithm(ui));
        if algorithms.is_empty() {
            ui.set_hash_verdict_text(message!("格式錯誤", "Invalid format", "形式エラー").into());
            return;
        }
        self.start(
            ui,
            Phase::Match,
            Job::Match {
                path,
                algorithms,
                expected: expected.into(),
            },
            message!(
                "正在比對雜湊值…",
                "Checking hash…",
                "ハッシュ値を照合しています…"
            ),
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
            message!(
                "正在讀取比對檔案…",
                "Reading files for comparison…",
                "比較するファイルを読み取っています…"
            ),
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
            message!(
                "正在驗證清單…",
                "Verifying checksum list…",
                "チェックサム一覧を検証しています…"
            ),
        );
    }

    fn export(&mut self, window: &MainWindow) -> io::Result<()> {
        let ui = window.global::<Data<'_>>();
        if !self.can_export() {
            return Err(message!(
                "清單內仍有未完成計算的檔案",
                "Some files in the list still need to be hashed",
                "一覧にハッシュ値が未計算のファイルがあります"
            )
            .io(io::ErrorKind::Other));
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
            .dialog(
                window,
                &message!(
                    "選擇來源檔案的共同上層資料夾",
                    "Select a folder containing all source files",
                    "すべての対象ファイルを含む親フォルダーを選択"
                ),
            )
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
        if !confirm(
            window,
            self.language,
            outputs.iter().map(|(_, output)| output),
        ) {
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
        self.start(
            &ui,
            Phase::Write,
            job,
            message!(
                "正在匯出校驗清單…",
                "Exporting checksum lists…",
                "チェックサム一覧をエクスポートしています…"
            ),
        );
        Ok(())
    }

    fn report(&mut self, window: &MainWindow) -> io::Result<()> {
        let ui = window.global::<Data<'_>>();
        if !ui.get_report_ready() {
            return Ok(());
        }
        let Some(path) = self
            .dialog(
                window,
                &message!(
                    "匯出校驗報告",
                    "Export verification report",
                    "検証レポートをエクスポート"
                ),
            )
            .add_filter(
                message!("文字檔", "Text files", "テキスト ファイル").get(self.language),
                &["txt"],
            )
            .set_file_name("Hash-Tools-report.txt")
            .save_file()
        else {
            return Ok(());
        };
        let output = manifest::Output::inspect(&path)?;
        if !confirm(window, self.language, std::iter::once(&output)) {
            return Ok(());
        }
        let protected = self.list.iter().cloned().collect();
        let job = Job::Report {
            output,
            rows: self.checks.clone(),
            summary: ui.get_check_summary().to_string(),
            language: self.language,
            protected,
        };
        self.start(
            &ui,
            Phase::Write,
            job,
            message!(
                "正在匯出校驗報告…",
                "Exporting verification report…",
                "検証レポートをエクスポートしています…"
            ),
        );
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
                    .map(|digests| digests.unlabeled(self.settings.upper.into())),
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
                ui.set_progress_caption_text(
                    message!(
                        "正在取消，等候目前的檔案讀取結束…",
                        "Canceling after the current read finishes…",
                        "現在のファイルの読み取りが終わり次第、キャンセルします…"
                    )
                    .into(),
                );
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
                notice(
                    &ui,
                    message!(
                        "已清除檔案清單",
                        "File list cleared",
                        "ファイル一覧をクリアしました"
                    ),
                );
            }
            4 | 11 => {
                let result = if action == 4 {
                    self.export(window)
                } else {
                    self.report(window)
                };
                if let Err(error) = result {
                    notice(
                        &ui,
                        io_message(&error).map(|language, detail| {
                            message!(
                                "無法匯出（{detail}）",
                                "Could not export ({detail})",
                                "エクスポートできませんでした（{detail}）"
                            )
                            .get(language)
                            .to_owned()
                        }),
                    );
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
            _ => {}
        }
    }
}

fn scan_notice(scan: &jobs::Scan) -> Message {
    let count = scan.files.len();
    let skipped = scan.skipped;
    let duplicates = scan.duplicates;
    let capped = if scan.limit_reached {
        message!(
            "，已達掃描容量上限",
            " (scan limit reached)",
            "（スキャン上限に達しました）"
        )
    } else {
        Message::default()
    };
    capped.map(|language, suffix| match language {
        Language::TraditionalChinese => {
            format!("已加入 {count} 個檔案，略過 {skipped} 個，重複 {duplicates} 個{suffix}")
        }
        Language::Japanese => {
            format!("追加: {count} 件、スキップ: {skipped} 件、重複: {duplicates} 件{suffix}")
        }
        _ => format!("Added: {count} · Skipped: {skipped} · Duplicates: {duplicates}{suffix}"),
    })
}

fn as_index(index: i32) -> Option<usize> {
    usize::try_from(index).ok()
}

fn algorithm(index: i32) -> Algorithm {
    as_index(index)
        .and_then(|index| Algorithm::ALL.get(index).copied())
        .unwrap_or_default()
}

/// Returns the algorithm picked on the match page, or `None` for automatic detection.
fn match_algorithm(ui: &Data<'_>) -> Option<Algorithm> {
    let index = as_index(ui.get_match_algorithm())?.checked_sub(1)?;
    Algorithm::ALL.get(index).copied()
}

fn algorithm_index(value: Algorithm) -> i32 {
    i32::try_from(value.index()).expect("algorithm index fits")
}

fn is_checked(ui: &Data<'_>, kind: Algorithm) -> bool {
    match kind {
        Algorithm::Md5 => ui.get_md5(),
        Algorithm::Sha1 => ui.get_sha1(),
        Algorithm::Sha256 => ui.get_sha256(),
        Algorithm::Sha512 => ui.get_sha512(),
        Algorithm::Sha3_256 => ui.get_sha3_256(),
        Algorithm::Keccak256 => ui.get_keccak256(),
        Algorithm::Blake3 => ui.get_blake3(),
    }
}

fn set_default(ui: &Data<'_>, default: Algorithm) {
    for kind in Algorithm::ALL {
        let checked = kind == default;
        match kind {
            Algorithm::Md5 => ui.set_md5(checked),
            Algorithm::Sha1 => ui.set_sha1(checked),
            Algorithm::Sha256 => ui.set_sha256(checked),
            Algorithm::Sha512 => ui.set_sha512(checked),
            Algorithm::Sha3_256 => ui.set_sha3_256(checked),
            Algorithm::Keccak256 => ui.set_keccak256(checked),
            Algorithm::Blake3 => ui.set_blake3(checked),
        }
    }
}

/// Checks that the labels in main.slint line up with [`Algorithm::ALL`].
///
/// The drop-down lists exchange positions with Rust, so a missing or misplaced label would
/// silently select another algorithm.
///
/// # Panics
///
/// Panics when a label is missing, surplus, or out of order.
fn check_algorithm_names(ui: &Data<'_>) {
    let labels: Vec<_> = ui.get_algorithm_names().iter().collect();
    // The match page puts automatic detection before the algorithms.
    let match_labels: Vec<_> = ui.get_match_algorithm_names().iter().skip(1).collect();
    for labels in [labels, match_labels] {
        assert_eq!(
            labels.len(),
            Algorithm::ALL.len(),
            "main.slint must label every algorithm: {labels:?}"
        );
        for (kind, label) in Algorithm::ALL.into_iter().zip(&labels) {
            assert!(
                label.starts_with(kind.name()),
                "main.slint labels {kind:?} as {label:?}"
            );
        }
    }
}

fn notice(ui: &Data<'_>, text: Message) {
    ui.set_notice_text(text.into());
}

fn copy(ui: &Data<'_>, text: String) {
    match Clipboard::new().and_then(|mut clipboard| clipboard.set_text(text)) {
        Ok(()) => notice(
            ui,
            message!(
                "已複製到剪貼簿",
                "Copied to clipboard",
                "クリップボードにコピーしました"
            ),
        ),
        Err(error) => notice(
            ui,
            message!(
                "無法使用剪貼簿（{error}）",
                "Could not access the clipboard ({error})",
                "クリップボードにアクセスできませんでした（{error}）"
            ),
        ),
    }
}

fn confirm<'a>(
    window: &MainWindow,
    language: Language,
    outputs: impl Iterator<Item = &'a manifest::Output>,
) -> bool {
    let paths: Vec<_> = outputs
        .filter(|output| output.needs_confirmation())
        .map(|output| output.path.display().to_string())
        .collect();
    if paths.is_empty() {
        return true;
    }
    let dialog = MessageDialog::new()
        .set_level(MessageLevel::Warning)
        .set_title(message!("確認覆寫", "Confirm overwrite", "上書きの確認").get(language))
        .set_description(
            message!(
                "以下檔案已存在。要覆寫這些檔案嗎？\n\n{}",
                "The following files already exist. Overwrite them?\n\n{}",
                "次のファイルは既に存在します。上書きしますか？\n\n{}",
                paths.join("\n")
            )
            .get(language),
        )
        .set_buttons(MessageButtons::YesNo);
    let dialog = window
        .window()
        .with_winit_window(|parent| dialog.clone().set_parent(parent))
        .unwrap_or(dialog);
    dialog.show() == MessageDialogResult::Yes
}

pub(crate) fn connect(window: &MainWindow, settings: Settings, language: Language) -> Timer {
    let app = Rc::new(RefCell::new(App::new(window, settings, language)));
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

    bind!(on_switch_language, |app, window| app
        .switch_language(&window.global::<Data<'_>>()));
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
