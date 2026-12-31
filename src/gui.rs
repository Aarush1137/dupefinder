//! Desktop GUI (eframe/egui + rfd native dialogs), modelled on mainstream
//! duplicate finders such as dupeGuru and CCleaner's Duplicate Finder:
//! pick folders, set options, scan with a progress bar, browse duplicate
//! groups in a table with wasted space, export JSON/CSV.
//!
//! Deletion is GUI-only and deliberate: every group has one **Keep** copy
//! (radio button, first path by default); only the other copies get a
//! Delete button, and both single-file and delete-all actions ask for
//! confirmation first, then move files to the OS trash/recycle bin
//! (recoverable — never a permanent unlink). The kept copy can never be
//! deleted from this window, so a group can never lose its last copy.
//! The CLI/TUI/library remain report-only.
//!
//! The scan itself runs on a worker thread (the same
//! [`find_duplicates_with_progress`](crate::find_duplicates_with_progress)
//! engine the CLI uses) and streams progress back over a channel, so the
//! window stays responsive and the scan can be cancelled.
//!
//! Built only with the default `gui` feature; without it [`run`] returns
//! an error explaining how to rebuild, and the CLI/TUI are unaffected.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

#[cfg(not(feature = "gui"))]
use crate::cli::Cli;
use crate::finder::{DuplicateGroup, ScanReport};

/// Directory names the GUI skips by default (VCS metadata, dependency and
/// build/cache folders — their contents are near-always generated copies).
/// Editable: untick the checkbox in Options to scan them anyway.
pub const DEFAULT_EXCLUDES: &[&str] = &[
    ".git", ".hg", ".svn", "node_modules", "target", "__pycache__", ".venv",
    "venv", ".cache", ".next", ".idea", ".vscode",
];

/// Effective exclude list: the user's own names plus (optionally) the
/// defaults, de-duplicated, user order first.
pub fn effective_excludes(user: &[String], use_defaults: bool) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for name in user.iter().map(String::as_str).chain(
        if use_defaults { DEFAULT_EXCLUDES.iter().copied() } else { [].iter().copied() },
    ) {
        if !out.iter().any(|existing| existing == name) {
            out.push(name.to_string());
        }
    }
    out
}

/// The copy of `group` that will be kept: the user's radio choice when it
/// is still in the group, otherwise the first path.
pub fn keep_path(group: &DuplicateGroup, keep_by_hash: &HashMap<String, PathBuf>) -> PathBuf {
    keep_by_hash
        .get(&group.hash)
        .filter(|chosen| group.paths.contains(chosen))
        .cloned()
        .unwrap_or_else(|| group.paths.first().cloned().unwrap_or_default())
}

/// Every file "Delete all duplicates" would trash: all copies except each
/// group's kept one. Never contains a kept/last copy.
pub fn deletion_plan(report: &ScanReport, keep_by_hash: &HashMap<String, PathBuf>) -> Vec<PathBuf> {
    report
        .groups
        .iter()
        .flat_map(|group| {
            let keep = keep_path(group, keep_by_hash);
            group.paths.iter().filter(move |path| **path != keep).cloned()
        })
        .collect()
}

/// Remove `deleted` paths from the report in place (groups left with fewer
/// than two copies disappear) and refresh the duplicate counters.
/// Returns how many paths were actually removed.
pub fn apply_deletions(report: &mut ScanReport, deleted: &HashSet<PathBuf>) -> usize {
    let mut removed = 0;
    for group in &mut report.groups {
        let before = group.paths.len();
        group.paths.retain(|path| !deleted.contains(path));
        removed += before - group.paths.len();
    }
    report.groups.retain(|group| group.paths.len() > 1);
    report.stats.duplicate_groups = report.groups.len();
    report.stats.duplicate_files = report.groups.iter().map(|g| g.paths.len()).sum();
    report.stats.wasted_bytes = report.groups.iter().map(DuplicateGroup::wasted_bytes).sum();
    removed
}

/// How the results table is ordered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortMode {
    #[default]
    Wasted,
    Size,
    Copies,
    FirstPath,
}

impl SortMode {
    pub fn label(self) -> &'static str {
        match self {
            SortMode::Wasted => "Wasted space (largest first)",
            SortMode::Size => "File size (largest first)",
            SortMode::Copies => "Copies (most first)",
            SortMode::FirstPath => "First path (A–Z)",
        }
    }

    pub const ALL: [SortMode; 4] = [
        SortMode::Wasted,
        SortMode::Size,
        SortMode::Copies,
        SortMode::FirstPath,
    ];
}

/// Parse the exclude text field: directory names separated by commas,
/// semicolons or whitespace (`.git, node_modules target`).
pub fn parse_exclude_input(input: &str) -> Vec<String> {
    input
        .split(|c: char| c == ',' || c == ';' || c.is_whitespace())
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect()
}

/// Indices of the groups to show, after the path filter and sort are
/// applied. Kept pure (no egui types) so it is unit-testable headless.
pub fn visible_group_indices(report: &ScanReport, sort: SortMode, filter: &str) -> Vec<usize> {
    let needle = filter.trim().to_ascii_lowercase();
    let mut indices: Vec<usize> = report
        .groups
        .iter()
        .enumerate()
        .filter(|(_, group)| {
            needle.is_empty()
                || group
                    .paths
                    .iter()
                    .any(|p| p.to_string_lossy().to_ascii_lowercase().contains(&needle))
                || group.hash.contains(&needle)
        })
        .map(|(index, _)| index)
        .collect();
    let group = |i: &usize| &report.groups[*i];
    indices.sort_by(|a, b| {
        let (a, b) = (group(a), group(b));
        match sort {
            SortMode::Wasted => b
                .wasted_bytes()
                .cmp(&a.wasted_bytes())
                .then_with(|| b.size.cmp(&a.size)),
            SortMode::Size => b.size.cmp(&a.size).then_with(|| b.paths.len().cmp(&a.paths.len())),
            SortMode::Copies => b
                .paths
                .len()
                .cmp(&a.paths.len())
                .then_with(|| b.wasted_bytes().cmp(&a.wasted_bytes())),
            SortMode::FirstPath => a.paths.first().cmp(&b.paths.first()),
        }
    });
    indices
}

/// Shorten a long path for the table, keeping the start and the file name:
/// `/very/long/…/photo.jpg`. The full path stays available as a tooltip.
pub fn truncate_middle(text: &str, max_chars: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max_chars || max_chars < 8 {
        return text.to_string();
    }
    let keep = max_chars - 1; // room for the ellipsis
    let head = keep / 3;
    let tail = keep - head;
    let head: String = chars[..head].iter().collect();
    let tail: String = chars[chars.len() - tail..].iter().collect();
    format!("{head}…{tail}")
}

/// One-line summary used in the status bar and summary strip.
pub fn summary_line(report: &ScanReport) -> String {
    format!(
        "{} group(s) · {} duplicate file(s) · {} wasted · {} file(s) scanned",
        report.stats.duplicate_groups,
        report.stats.duplicate_files,
        crate::report::human_bytes(report.stats.wasted_bytes),
        report.stats.files_scanned,
    )
}

/// Add `paths` to `roots`, skipping ones already present. Returns how
/// many were actually added.
pub fn add_roots(roots: &mut Vec<PathBuf>, paths: impl IntoIterator<Item = PathBuf>) -> usize {
    let mut added = 0;
    for path in paths {
        if !roots.contains(&path) {
            roots.push(path);
            added += 1;
        }
    }
    added
}

/// Directory to open for "Reveal": the file's parent, or the path itself
/// when it has no parent.
pub fn reveal_dir(path: &Path) -> &Path {
    path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(path)
}

#[cfg(not(feature = "gui"))]
pub fn run(_cli: &Cli) -> Result<(), String> {
    Err(
        "this build has no GUI (built with --no-default-features); \
         rebuild with `cargo build --release` or use the CLI/TUI"
            .to_string(),
    )
}

#[cfg(feature = "gui")]
pub use app::run;

#[cfg(feature = "gui")]
mod app {
    use std::collections::{HashMap, HashSet};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{mpsc, Arc};
    use std::time::Instant;

    use eframe::egui;

    use super::{add_roots, apply_deletions, deletion_plan, effective_excludes, keep_path,
                parse_exclude_input, reveal_dir, summary_line, truncate_middle,
                visible_group_indices, SortMode, DEFAULT_EXCLUDES};
    use crate::cli::{parse_size, Cli};
    use crate::finder::{find_duplicates_with_progress, ScanOptions, ScanProgress, ScanReport};
    use crate::report::{format_csv, format_json, format_text, human_bytes};

    /// Most groups rendered at once; the filter/sort still sees all of
    /// them, this only caps widget count on enormous reports.
    const MAX_RENDERED_GROUPS: usize = 500;
    const MAX_RENDERED_ERRORS: usize = 200;

    enum ScanMsg {
        Progress(ScanProgress),
        Done(Box<ScanReport>),
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum ExportKind {
        Json,
        Csv,
        Text,
    }

    impl ExportKind {
        fn file_name(self) -> &'static str {
            match self {
                ExportKind::Json => "dupes.json",
                ExportKind::Csv => "dupes.csv",
                ExportKind::Text => "dupes.txt",
            }
        }
        fn filter(self) -> (&'static str, &'static [&'static str]) {
            match self {
                ExportKind::Json => ("JSON", &["json"]),
                ExportKind::Csv => ("CSV", &["csv"]),
                ExportKind::Text => ("Text", &["txt"]),
            }
        }
        fn render(self, report: &ScanReport) -> String {
            match self {
                ExportKind::Json => format_json(report),
                ExportKind::Csv => format_csv(report),
                ExportKind::Text => format_text(report),
            }
        }
    }

    /// A deletion waiting for the confirmation dialog.
    enum PendingDelete {
        Single(PathBuf),
        All,
    }

    pub struct DupefinderApp {
        roots: Vec<PathBuf>,
        manual_path: String,
        min_size_text: String,
        exclude_text: String,
        threads: usize, // 0 = all CPUs
        follow_symlinks: bool,
        exclude_defaults: bool,
        status: String,
        scanning: bool,
        cancel: Arc<AtomicBool>,
        receiver: Option<mpsc::Receiver<ScanMsg>>,
        progress: Option<ScanProgress>,
        scan_started: Option<Instant>,
        last_scan_secs: Option<f32>,
        report: Option<ScanReport>,
        sort: SortMode,
        filter: String,
        show_errors: bool,
        dark: bool,
        /// hash -> chosen Keep copy (absent = first path).
        keep_by_hash: HashMap<String, PathBuf>,
        selected: Option<PathBuf>,
        pending_delete: Option<PendingDelete>,
        show_shortcuts: bool,
    }

    impl DupefinderApp {
        fn from_cli(cli: &Cli) -> Self {
            Self {
                roots: cli.roots.clone(),
                manual_path: String::new(),
                min_size_text: cli.options.min_size.to_string(),
                exclude_text: cli.options.exclude.join(", "),
                threads: cli.options.threads.unwrap_or(0),
                follow_symlinks: cli.options.follow_symlinks,
                exclude_defaults: true,
                status: if cli.roots.is_empty() {
                    "Add one or more folders, then press Scan.".to_string()
                } else {
                    "Press Scan to look for duplicates.".to_string()
                },
                scanning: false,
                cancel: Arc::new(AtomicBool::new(false)),
                receiver: None,
                progress: None,
                scan_started: None,
                last_scan_secs: None,
                report: None,
                sort: SortMode::default(),
                filter: String::new(),
                show_errors: false,
                dark: true,
                keep_by_hash: HashMap::new(),
                selected: None,
                pending_delete: None,
                show_shortcuts: false,
            }
        }

        fn options(&self) -> Result<ScanOptions, String> {
            let min_size = parse_size(&self.min_size_text)
                .map_err(|e| format!("Minimum size: {e} (try 1, 10KB, 1MiB)"))?;
            Ok(ScanOptions {
                min_size,
                follow_symlinks: self.follow_symlinks,
                exclude: effective_excludes(
                    &parse_exclude_input(&self.exclude_text),
                    self.exclude_defaults,
                ),
                threads: (self.threads > 0).then_some(self.threads),
            })
        }

        fn start_scan(&mut self, ctx: &egui::Context) {
            if self.scanning {
                return;
            }
            if self.roots.is_empty() {
                self.status = "Add at least one folder first.".to_string();
                return;
            }
            let options = match self.options() {
                Ok(options) => options,
                Err(message) => {
                    self.status = message;
                    return;
                }
            };
            let roots = self.roots.clone();
            self.cancel.store(false, Ordering::Relaxed);
            let cancel = Arc::clone(&self.cancel);
            let (sender, receiver) = mpsc::channel::<ScanMsg>();
            self.receiver = Some(receiver);
            self.scanning = true;
            self.progress = None;
            self.scan_started = Some(Instant::now());
            self.status = format!("Scanning {} root(s)…", roots.len());

            let progress_sender = sender.clone();
            let progress_ctx = ctx.clone();
            std::thread::spawn(move || {
                let report = find_duplicates_with_progress(
                    &roots,
                    &options,
                    &cancel,
                    &|progress| {
                        let _ = progress_sender.send(ScanMsg::Progress(progress));
                        progress_ctx.request_repaint();
                    },
                );
                let _ = sender.send(ScanMsg::Done(Box::new(report)));
                progress_ctx.request_repaint();
            });
        }

        fn poll_scan(&mut self) {
            // Take the receiver out so the Done arm can mutate self.
            let Some(receiver) = self.receiver.take() else { return };
            loop {
                match receiver.try_recv() {
                    Ok(ScanMsg::Progress(progress)) => self.progress = Some(progress),
                    Ok(ScanMsg::Done(report)) => {
                        self.scanning = false;
                        self.progress = None;
                        self.last_scan_secs =
                            self.scan_started.take().map(|t| t.elapsed().as_secs_f32());
                        self.status = if report.cancelled {
                            format!("Scan cancelled — partial results. {}", summary_line(&report))
                        } else if report.groups.is_empty() {
                            format!(
                                "No duplicates found. {} file(s) scanned.",
                                report.stats.files_scanned
                            )
                        } else {
                            summary_line(&report)
                        };
                        self.keep_by_hash.clear();
                        self.selected = None;
                        self.pending_delete = None;
                        self.report = Some(*report);
                        break;
                    }
                    Err(mpsc::TryRecvError::Empty) => {
                        self.receiver = Some(receiver);
                        break;
                    }
                    Err(mpsc::TryRecvError::Disconnected) => {
                        self.scanning = false;
                        self.status = "Scan worker stopped unexpectedly.".to_string();
                        break;
                    }
                }
            }
        }

        fn export(&mut self, kind: ExportKind) {
            let Some(report) = &self.report else {
                self.status = "Nothing to export yet — run a scan first.".to_string();
                return;
            };
            let (filter_name, extensions) = kind.filter();
            let Some(path) = rfd::FileDialog::new()
                .set_title("Export duplicate report")
                .set_file_name(kind.file_name())
                .add_filter(filter_name, extensions)
                .save_file()
            else {
                return; // user cancelled the dialog
            };
            match std::fs::write(&path, kind.render(report)) {
                Ok(()) => {
                    self.status = format!(
                        "Exported {} group(s) to {}",
                        report.groups.len(),
                        path.display()
                    )
                }
                Err(e) => self.status = format!("Could not write {}: {e}", path.display()),
            }
        }

        /// Trash `paths` (recoverable), then drop the successes from the
        /// report. Failures stay listed and are named in the status bar.
        fn execute_delete(&mut self, paths: Vec<PathBuf>) {
            if paths.is_empty() {
                return;
            }
            let mut deleted: HashSet<PathBuf> = HashSet::new();
            let mut failures: Vec<String> = Vec::new();
            for path in &paths {
                match trash::delete(path) {
                    Ok(()) => {
                        deleted.insert(path.clone());
                    }
                    Err(e) => failures.push(format!("{}: {e}", path.display())),
                }
            }
            if let Some(report) = &mut self.report {
                apply_deletions(report, &deleted);
            }
            if self.selected.as_ref().is_some_and(|p| deleted.contains(p)) {
                self.selected = None;
            }
            self.status = if failures.is_empty() {
                format!(
                    "Moved {} file(s) to trash — kept copy of each group untouched. {}",
                    deleted.len(),
                    self.report.as_ref().map(summary_line).unwrap_or_default()
                )
            } else {
                format!(
                    "Trashed {}, failed {}: {}",
                    deleted.len(),
                    failures.len(),
                    failures.join("; ")
                )
            };
        }

        fn delete_all_plan(&self) -> Vec<PathBuf> {
            self.report
                .as_ref()
                .map(|report| deletion_plan(report, &self.keep_by_hash))
                .unwrap_or_default()
        }

        fn reveal(&mut self, path: &PathBuf) {
            let dir = reveal_dir(path);
            #[cfg(target_os = "windows")]
            let program = "explorer";
            #[cfg(target_os = "macos")]
            let program = "open";
            #[cfg(not(any(target_os = "windows", target_os = "macos")))]
            let program = "xdg-open";
            match std::process::Command::new(program).arg(dir).spawn() {
                Ok(_) => self.status = format!("Opened {}", dir.display()),
                Err(e) => self.status = format!("Could not open {}: {e}", dir.display()),
            }
        }
    }

    impl eframe::App for DupefinderApp {
        fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
            self.poll_scan();
            if self.scanning {
                // Keep the elapsed timer / indeterminate bar moving even
                // between progress updates.
                ctx.request_repaint_after(std::time::Duration::from_millis(120));
            }
            self.handle_hotkeys(ctx);

            egui::TopBottomPanel::top("header").show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.heading("dupefinder");
                    ui.label(
                        egui::RichText::new("Find duplicates — choose what to keep, trash the rest")
                            .weak(),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .button(if self.dark { "Light theme" } else { "Dark theme" })
                            .clicked()
                        {
                            self.dark = !self.dark;
                            ctx.set_visuals(if self.dark {
                                egui::Visuals::dark()
                            } else {
                                egui::Visuals::light()
                            });
                        }
                        ui.label(egui::RichText::new(concat!("v", env!("CARGO_PKG_VERSION"))).weak());
                    });
                });
            });

            egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if self.scanning {
                        ui.spinner();
                    }
                    ui.label(&self.status);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if let Some(secs) = self.last_scan_secs {
                            ui.label(egui::RichText::new(format!("last scan {secs:.1}s")).weak());
                        }
                        ui.label(
                            egui::RichText::new("Ctrl+Enter scan · K keep · Del delete · F1 shortcuts")
                                .weak(),
                        );
                    });
                });
            });

            egui::SidePanel::left("controls")
                .resizable(true)
                .default_width(330.0)
                .width_range(260.0..=480.0)
                .show(ctx, |ui| self.controls(ui, ctx));

            egui::CentralPanel::default().show(ctx, |ui| self.results(ui, ctx));
            self.delete_dialog(ctx);
            self.shortcuts_dialog(ctx);
        }
    }

    impl DupefinderApp {
        fn handle_hotkeys(&mut self, ctx: &egui::Context) {
            // Don't steal keys while typing in a text field (except Esc).
            let typing = ctx.memory(|m| m.focused().is_some());
            let (command, shift, pressed) = ctx.input(|i| {
                (
                    i.modifiers.command,
                    i.modifiers.shift,
                    [
                        egui::Key::Enter, egui::Key::F5, egui::Key::O, egui::Key::E,
                        egui::Key::D, egui::Key::X, egui::Key::K, egui::Key::Delete,
                        egui::Key::Backspace, egui::Key::Escape, egui::Key::F1,
                        egui::Key::ArrowDown, egui::Key::ArrowUp,
                    ]
                    .into_iter()
                    .filter(|key| i.key_pressed(*key))
                    .collect::<Vec<_>>(),
                )
            });
            for key in pressed {
                match key {
                    egui::Key::Escape => {
                        if self.pending_delete.is_some() {
                            self.pending_delete = None;
                        } else if self.show_shortcuts {
                            self.show_shortcuts = false;
                        } else if self.scanning {
                            self.cancel.store(true, Ordering::Relaxed);
                            self.status = "Cancelling…".to_string();
                        }
                    }
                    _ if typing => {}
                    egui::Key::Enter if command => self.start_scan(ctx),
                    egui::Key::F5 => self.start_scan(ctx),
                    egui::Key::O if command => {
                        if let Some(paths) = rfd::FileDialog::new()
                            .set_title("Choose folders to scan")
                            .pick_folders()
                        {
                            let added = add_roots(&mut self.roots, paths);
                            self.status = format!("{added} folder(s) added — press Scan.");
                        }
                    }
                    egui::Key::E if command => self.export(ExportKind::Json),
                    egui::Key::D if command && shift => {
                        if !self.delete_all_plan().is_empty() {
                            self.pending_delete = Some(PendingDelete::All);
                        }
                    }
                    egui::Key::X if command && shift => {
                        self.exclude_defaults = !self.exclude_defaults;
                        self.status = format!(
                            "Default excludes (.git, node_modules, …) {}",
                            if self.exclude_defaults { "on" } else { "off" }
                        );
                    }
                    egui::Key::F1 => self.show_shortcuts = !self.show_shortcuts,
                    egui::Key::K => self.keep_selected(),
                    egui::Key::Delete | egui::Key::Backspace => self.delete_selected(),
                    egui::Key::ArrowDown => self.move_selection(1),
                    egui::Key::ArrowUp => self.move_selection(-1),
                    _ => {}
                }
            }
        }

        fn visible_paths(&self) -> Vec<PathBuf> {
            let Some(report) = &self.report else { return Vec::new() };
            visible_group_indices(report, self.sort, &self.filter)
                .into_iter()
                .flat_map(|index| report.groups[index].paths.clone())
                .collect()
        }

        fn move_selection(&mut self, delta: isize) {
            let paths = self.visible_paths();
            if paths.is_empty() {
                return;
            }
            let current = self
                .selected
                .as_ref()
                .and_then(|selected| paths.iter().position(|p| p == selected));
            let next = match current {
                Some(index) => (index as isize + delta).clamp(0, paths.len() as isize - 1),
                None => 0,
            };
            self.selected = Some(paths[next as usize].clone());
        }

        fn keep_selected(&mut self) {
            let (Some(selected), Some(report)) = (&self.selected, &self.report) else { return };
            if let Some(group) = report.groups.iter().find(|g| g.paths.contains(selected)) {
                self.keep_by_hash.insert(group.hash.clone(), selected.clone());
                self.status = format!("Keeping {}", selected.display());
            }
        }

        fn delete_selected(&mut self) {
            let (Some(selected), Some(report)) = (&self.selected, &self.report) else { return };
            let is_keep = report
                .groups
                .iter()
                .find(|g| g.paths.contains(selected))
                .is_some_and(|g| &keep_path(g, &self.keep_by_hash) == selected);
            if is_keep {
                self.status =
                    "That is the kept copy — pick another Keep (K) before deleting it.".to_string();
            } else {
                self.pending_delete = Some(PendingDelete::Single(selected.clone()));
            }
        }

        /// Confirmation dialog for single / delete-all. Nothing is trashed
        /// until the red button here is clicked.
        fn delete_dialog(&mut self, ctx: &egui::Context) {
            let Some(pending) = &self.pending_delete else { return };
            let (title, paths): (&str, Vec<PathBuf>) = match pending {
                PendingDelete::Single(path) => ("Delete this duplicate?", vec![path.clone()]),
                PendingDelete::All => ("Delete all duplicates?", self.delete_all_plan()),
            };
            if paths.is_empty() {
                self.pending_delete = None;
                return;
            }
            let bytes: u64 = self.report.as_ref().map_or(0, |report| {
                report
                    .groups
                    .iter()
                    .map(|g| {
                        g.size
                            * g.paths.iter().filter(|p| paths.contains(p)).count() as u64
                    })
                    .sum()
            });
            let mut confirm = false;
            let mut cancel = false;
            egui::Window::new(title)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.label(format!(
                        "{} file(s), {} will move to the trash/recycle bin                          (recoverable from there). The kept copy of every                          group stays exactly where it is.",
                        paths.len(),
                        human_bytes(bytes)
                    ));
                    egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                        for path in paths.iter().take(100) {
                            ui.monospace(path.display().to_string());
                        }
                        if paths.len() > 100 {
                            ui.label(format!("…and {} more", paths.len() - 100));
                        }
                    });
                    ui.horizontal(|ui| {
                        if ui.button("Cancel (Esc)").clicked() {
                            cancel = true;
                        }
                        let button = egui::Button::new(
                            egui::RichText::new(format!("🗑 Move {} to trash", paths.len()))
                                .color(egui::Color32::WHITE)
                                .strong(),
                        )
                        .fill(egui::Color32::from_rgb(180, 40, 40));
                        if ui.add(button).clicked() {
                            confirm = true;
                        }
                    });
                });
            if cancel {
                self.pending_delete = None;
            } else if confirm {
                self.pending_delete = None;
                self.execute_delete(paths);
            }
        }

        fn shortcuts_dialog(&mut self, ctx: &egui::Context) {
            if !self.show_shortcuts {
                return;
            }
            let mut open = true;
            egui::Window::new("Keyboard shortcuts")
                .open(&mut open)
                .collapsible(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    egui::Grid::new("shortcuts").num_columns(2).spacing([16.0, 4.0]).show(ui, |ui| {
                        for (keys, action) in [
                            ("Ctrl+O", "Add folder(s)"),
                            ("Ctrl+Enter / F5", "Scan"),
                            ("Esc", "Stop scan / close dialog"),
                            ("↑ / ↓", "Select previous / next file"),
                            ("K", "Keep selected copy"),
                            ("Delete", "Delete selected duplicate (confirm)"),
                            ("Ctrl+Shift+D", "Delete all duplicates (confirm)"),
                            ("Ctrl+Shift+X", "Toggle default excludes (.git, …)"),
                            ("Ctrl+E", "Export JSON"),
                            ("F1", "This shortcuts list"),
                        ] {
                            ui.monospace(keys);
                            ui.label(action);
                            ui.end_row();
                        }
                    });
                });
            self.show_shortcuts = open;
        }

        fn controls(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
            ui.heading("Folders to scan");
            ui.add_space(4.0);

            if self.roots.is_empty() {
                ui.label(egui::RichText::new("No folders yet.").weak());
            } else {
                let mut remove: Option<usize> = None;
                egui::ScrollArea::vertical()
                    .id_salt("roots")
                    .max_height(150.0)
                    .show(ui, |ui| {
                        for (index, root) in self.roots.iter().enumerate() {
                            ui.horizontal(|ui| {
                                if ui.small_button("✕").on_hover_text("Remove").clicked() {
                                    remove = Some(index);
                                }
                                let text = root.display().to_string();
                                ui.label(truncate_middle(&text, 44))
                                    .on_hover_text(text);
                            });
                        }
                    });
                if let Some(index) = remove {
                    self.roots.remove(index);
                }
            }

            ui.horizontal(|ui| {
                if ui.button("Add folder…").clicked() {
                    if let Some(paths) = rfd::FileDialog::new()
                        .set_title("Choose folders to scan")
                        .pick_folders()
                    {
                        let added = add_roots(&mut self.roots, paths);
                        self.status = format!("{added} folder(s) added — press Scan.");
                    }
                }
                if ui.button("Add files…").clicked() {
                    if let Some(paths) = rfd::FileDialog::new()
                        .set_title("Choose files to scan")
                        .pick_files()
                    {
                        let added = add_roots(&mut self.roots, paths);
                        self.status = format!("{added} file(s) added — press Scan.");
                    }
                }
                if ui
                    .add_enabled(!self.roots.is_empty(), egui::Button::new("Clear"))
                    .clicked()
                {
                    self.roots.clear();
                }
            });

            ui.horizontal(|ui| {
                let edit = ui.add(
                    egui::TextEdit::singleline(&mut self.manual_path)
                        .hint_text("…or type a path")
                        .desired_width(215.0),
                );
                let submitted =
                    edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if (ui.button("Add").clicked() || submitted) && !self.manual_path.trim().is_empty()
                {
                    let path = PathBuf::from(self.manual_path.trim());
                    self.manual_path.clear();
                    add_roots(&mut self.roots, [path]);
                }
            });

            ui.separator();
            ui.heading("Options");
            ui.add_space(4.0);
            egui::Grid::new("options").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
                ui.label("Minimum size");
                ui.add(
                    egui::TextEdit::singleline(&mut self.min_size_text)
                        .hint_text("1, 10KB, 1MiB")
                        .desired_width(110.0),
                )
                .on_hover_text("Ignore files smaller than this (1 skips zero-byte files)");
                ui.end_row();

                ui.label("Exclude dirs");
                ui.add(
                    egui::TextEdit::singleline(&mut self.exclude_text)
                        .hint_text(".git, node_modules")
                        .desired_width(170.0),
                )
                .on_hover_text("Directory names to skip, comma/space separated");
                ui.end_row();

                ui.label("Threads");
                ui.add(
                    egui::DragValue::new(&mut self.threads)
                        .range(0..=128)
                        .suffix(" (0 = all CPUs)"),
                );
                ui.end_row();
            });
            ui.checkbox(&mut self.follow_symlinks, "Follow symlinks");
            ui.checkbox(
                &mut self.exclude_defaults,
                "Exclude .git / node_modules / target / caches",
            )
            .on_hover_text(format!(
                "Skip these directories by default (Ctrl+Shift+X): {}",
                DEFAULT_EXCLUDES.join(", ")
            ));

            ui.separator();
            ui.horizontal(|ui| {
                let scan = ui.add_enabled(
                    !self.scanning && !self.roots.is_empty(),
                    egui::Button::new(egui::RichText::new("▶  Scan").size(17.0).strong())
                        .min_size(egui::vec2(150.0, 38.0)),
                );
                if scan.clicked() {
                    self.start_scan(ctx);
                }
                if self.scanning && ui.button("■ Stop").clicked() {
                    self.cancel.store(true, Ordering::Relaxed);
                    self.status = "Cancelling…".to_string();
                }
            });

            if self.scanning {
                ui.add_space(6.0);
                match self.progress {
                    Some(progress) => {
                        let label = match progress.total {
                            Some(total) => format!(
                                "{} — {} / {}",
                                progress.stage.label(),
                                progress.done,
                                total
                            ),
                            None => format!(
                                "{} — {} file(s) so far",
                                progress.stage.label(),
                                progress.done
                            ),
                        };
                        match progress.fraction() {
                            Some(fraction) => {
                                ui.add(
                                    egui::ProgressBar::new(fraction)
                                        .show_percentage()
                                        .animate(true),
                                );
                            }
                            None => {
                                ui.add(egui::ProgressBar::new(0.0).animate(true));
                            }
                        }
                        ui.label(label);
                    }
                    None => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("Starting…");
                        });
                    }
                }
                if let Some(started) = self.scan_started {
                    ui.label(
                        egui::RichText::new(format!("{:.1}s elapsed", started.elapsed().as_secs_f32()))
                            .weak(),
                    );
                }
            }

            ui.separator();
            ui.heading("Export report");
            ui.add_space(4.0);
            let has_report = self.report.is_some();
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(has_report, egui::Button::new("Export JSON…"))
                    .clicked()
                {
                    self.export(ExportKind::Json);
                }
                if ui
                    .add_enabled(has_report, egui::Button::new("Export CSV…"))
                    .clicked()
                {
                    self.export(ExportKind::Csv);
                }
                if ui
                    .add_enabled(has_report, egui::Button::new("Export text…"))
                    .clicked()
                {
                    self.export(ExportKind::Text);
                }
            });
            ui.label(
                egui::RichText::new(
                    "Exports contain groups, sizes, wasted bytes, SHA-256 and paths.",
                )
                .weak()
                .small(),
            );
            ui.separator();
            ui.heading("Delete duplicates");
            ui.add_space(4.0);
            let plan = self.delete_all_plan();
            let plan_bytes: u64 = self.report.as_ref().map_or(0, |report| {
                report
                    .groups
                    .iter()
                    .map(|g| g.size * g.paths.iter().filter(|p| plan.contains(p)).count() as u64)
                    .sum()
            });
            let delete_all = egui::Button::new(
                egui::RichText::new(format!(
                    "🗑 Delete all duplicates ({})",
                    plan.len()
                ))
                .strong(),
            )
            .min_size(egui::vec2(240.0, 36.0));
            if ui
                .add_enabled(!plan.is_empty() && !self.scanning, delete_all)
                .on_hover_text(
                    "Trash every copy except each group's Keep choice                      (Ctrl+Shift+D). Asks for confirmation first.",
                )
                .clicked()
            {
                self.pending_delete = Some(PendingDelete::All);
            }
            ui.label(
                egui::RichText::new(if plan.is_empty() {
                    "Scan first — then pick a Keep copy per group (radio / K)                      and delete single copies, or all of them at once.                      Deleted files go to the trash/recycle bin."
                        .to_string()
                } else {
                    format!(
                        "Keeps 1 copy per group, trashes {} file(s) ({}) after                          confirmation. Recoverable from trash/recycle bin.",
                        plan.len(),
                        human_bytes(plan_bytes)
                    )
                })
                .weak()
                .small(),
            );
        }

        fn results(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
            // Take the report out so the toolbar can mutate sort/filter
            // while we render it; put back at the end (no early returns).
            let Some(report) = self.report.take() else {
                ui.vertical_centered(|ui| {
                    ui.add_space(60.0);
                    ui.heading("No results yet");
                    ui.add_space(8.0);
                    ui.label("1. Add folders on the left (or launch with paths: dupefinder --gui ~/Pictures)");
                    ui.label("2. Optionally set a minimum size and directories to exclude");
                    ui.label("3. Press Scan — results appear here, largest wasted space first");
                    ui.label("4. Pick a Keep copy per group, then Delete single copies or Delete all duplicates");
                    ui.add_space(16.0);
                    ui.label(
                        egui::RichText::new(
                            "How it works: group by size → sampled head/middle/tail hash → \
                             full SHA-256. Most files are never fully read, and a group is \
                             reported only when full hashes match.",
                        )
                        .weak(),
                    );
                });
                return;
            };

            // Summary strip.
            ui.horizontal_wrapped(|ui| {
                summary_card(ui, "Duplicate groups", &report.stats.duplicate_groups.to_string());
                summary_card(ui, "Duplicate files", &report.stats.duplicate_files.to_string());
                summary_card(ui, "Wasted space", &human_bytes(report.stats.wasted_bytes));
                summary_card(
                    ui,
                    "Scanned",
                    &format!(
                        "{} files · {}",
                        report.stats.files_scanned,
                        human_bytes(report.stats.bytes_scanned)
                    ),
                );
                summary_card(
                    ui,
                    "Pipeline",
                    &format!(
                        "{} candidates → {} sampled → {} full",
                        report.stats.size_candidates,
                        report.stats.partial_hashed,
                        report.stats.full_hashed
                    ),
                );
            });
            if report.cancelled {
                ui.colored_label(
                    egui::Color32::from_rgb(230, 160, 60),
                    "⚠ Scan was cancelled — these results may be partial.",
                );
            }
            ui.add_space(6.0);

            // Toolbar: sort, filter, errors toggle.
            let visible = visible_group_indices(&report, self.sort, &self.filter);
            ui.horizontal(|ui| {
                ui.label("Sort:");
                egui::ComboBox::from_id_salt("sort")
                    .selected_text(self.sort.label())
                    .show_ui(ui, |ui| {
                        for mode in SortMode::ALL {
                            ui.selectable_value(&mut self.sort, mode, mode.label());
                        }
                    });
                ui.label("Filter:");
                ui.add(
                    egui::TextEdit::singleline(&mut self.filter)
                        .hint_text("path or hash contains…")
                        .desired_width(200.0),
                );
                if !report.errors.is_empty() {
                    ui.checkbox(
                        &mut self.show_errors,
                        format!("Show {} unreadable", report.errors.len()),
                    );
                }
                ui.label(
                    egui::RichText::new(format!(
                        "showing {} of {} group(s)",
                        visible.len().min(MAX_RENDERED_GROUPS),
                        report.groups.len()
                    ))
                    .weak(),
                );
            });
            ui.separator();

            if report.groups.is_empty() {
                ui.vertical_centered(|ui| {
                    ui.add_space(40.0);
                    ui.heading("No duplicates found");
                    ui.label(summary_line(&report));
                });
            } else if visible.is_empty() {
                ui.label("No groups match the current filter.");
            } else {
                let mut copy_path: Option<String> = None;
                let mut reveal_path: Option<PathBuf> = None;
                let mut keep_choice: Option<(String, PathBuf)> = None;
                let mut delete_one: Option<PathBuf> = None;
                let mut select_path: Option<PathBuf> = None;
                egui::ScrollArea::both()
                    .id_salt("results")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        egui::Grid::new("groups")
                            .striped(true)
                            .num_columns(6)
                            .spacing([14.0, 6.0])
                            .show(ui, |ui| {
                                for header in ["#", "Copies", "Size each", "Wasted", "SHA-256", "Paths"] {
                                    ui.label(egui::RichText::new(header).strong());
                                }
                                ui.end_row();
                                for (row, &index) in
                                    visible.iter().take(MAX_RENDERED_GROUPS).enumerate()
                                {
                                    let group = &report.groups[index];
                                    ui.label((row + 1).to_string());
                                    ui.label(group.paths.len().to_string());
                                    ui.label(human_bytes(group.size));
                                    ui.label(
                                        egui::RichText::new(human_bytes(group.wasted_bytes()))
                                            .strong(),
                                    );
                                    ui.monospace(&group.hash[..group.hash.len().min(12)])
                                        .on_hover_text(&group.hash);
                                    ui.vertical(|ui| {
                                        let keep = keep_path(group, &self.keep_by_hash);
                                        for path in &group.paths {
                                            let is_keep = *path == keep;
                                            ui.horizontal(|ui| {
                                                if ui
                                                    .radio(is_keep, "Keep")
                                                    .on_hover_text(
                                                        "Keep this copy; the others can be deleted (K)",
                                                    )
                                                    .clicked()
                                                {
                                                    keep_choice =
                                                        Some((group.hash.clone(), path.clone()));
                                                }
                                                let text = path.display().to_string();
                                                let label = if is_keep {
                                                    egui::RichText::new(truncate_middle(&text, 64))
                                                        .monospace()
                                                        .strong()
                                                        .color(egui::Color32::from_rgb(90, 200, 120))
                                                } else {
                                                    egui::RichText::new(truncate_middle(&text, 64))
                                                        .monospace()
                                                };
                                                if ui
                                                    .selectable_label(
                                                        self.selected.as_ref() == Some(path),
                                                        label,
                                                    )
                                                    .on_hover_text(&text)
                                                    .clicked()
                                                {
                                                    select_path = Some(path.clone());
                                                }
                                                if ui.small_button("Copy").clicked() {
                                                    copy_path = Some(text);
                                                }
                                                if ui.small_button("Reveal").clicked() {
                                                    reveal_path = Some(path.clone());
                                                }
                                                if ui
                                                    .add_enabled(
                                                        !is_keep,
                                                        egui::Button::new("🗑 Delete").small(),
                                                    )
                                                    .on_hover_text(if is_keep {
                                                        "Kept copy — choose another Keep first"
                                                    } else {
                                                        "Move this duplicate to trash (asks first)"
                                                    })
                                                    .clicked()
                                                {
                                                    delete_one = Some(path.clone());
                                                }
                                            });
                                        }
                                    });
                                    ui.end_row();
                                }
                            });
                        if visible.len() > MAX_RENDERED_GROUPS {
                            ui.label(
                                egui::RichText::new(format!(
                                    "…and {} more group(s) — narrow the filter, or export \
                                     JSON/CSV for the full list.",
                                    visible.len() - MAX_RENDERED_GROUPS
                                ))
                                .weak(),
                            );
                        }
                    });
                if let Some((hash, path)) = keep_choice {
                    self.status = format!("Keeping {}", path.display());
                    self.keep_by_hash.insert(hash, path);
                }
                if let Some(path) = select_path {
                    self.selected = Some(path);
                }
                if let Some(path) = delete_one {
                    self.selected = Some(path.clone());
                    self.pending_delete = Some(PendingDelete::Single(path));
                }
                if let Some(text) = copy_path {
                    ctx.copy_text(text.clone());
                    self.status = format!("Copied {text}");
                }
                if let Some(path) = reveal_path {
                    self.reveal(&path);
                }
            }

            if self.show_errors && !report.errors.is_empty() {
                ui.separator();
                ui.heading(format!("Unreadable entries ({})", report.errors.len()));
                egui::ScrollArea::vertical()
                    .id_salt("errors")
                    .max_height(160.0)
                    .show(ui, |ui| {
                        for error in report.errors.iter().take(MAX_RENDERED_ERRORS) {
                            ui.monospace(format!("{}: {}", error.path.display(), error.message));
                        }
                    });
            }
            self.report = Some(report);
        }
    }

    fn summary_card(ui: &mut egui::Ui, title: &str, value: &str) {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.vertical(|ui| {
                ui.label(egui::RichText::new(title).weak().small());
                ui.label(egui::RichText::new(value).size(17.0).strong());
            });
        });
    }

    /// Open the GUI window, pre-filled from the parsed CLI flags.
    pub fn run(cli: &Cli) -> Result<(), String> {
        let options = eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default()
                .with_title("dupefinder — duplicate file finder")
                .with_inner_size([1180.0, 760.0])
                .with_min_inner_size([860.0, 560.0]),
            ..Default::default()
        };
        let app = DupefinderApp::from_cli(cli);
        eframe::run_native(
            "dupefinder",
            options,
            Box::new(|cc| {
                cc.egui_ctx.set_visuals(egui::Visuals::dark());
                Ok(Box::new(app))
            }),
        )
        .map_err(|e| format!("could not open the GUI window: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::finder::{DuplicateGroup, ScanStats};

    fn report() -> ScanReport {
        ScanReport {
            roots: vec![PathBuf::from("/data")],
            groups: vec![
                DuplicateGroup {
                    size: 100,
                    hash: "aaaa".to_string(),
                    paths: vec![PathBuf::from("/data/x.txt"), PathBuf::from("/data/y.txt")],
                },
                DuplicateGroup {
                    size: 50,
                    hash: "bbbb".to_string(),
                    paths: vec![
                        PathBuf::from("/photos/a.jpg"),
                        PathBuf::from("/photos/b.jpg"),
                        PathBuf::from("/photos/c.jpg"),
                        PathBuf::from("/photos/d.jpg"),
                    ],
                },
            ],
            stats: ScanStats {
                files_scanned: 6,
                duplicate_groups: 2,
                duplicate_files: 6,
                wasted_bytes: 250,
                ..ScanStats::default()
            },
            errors: Vec::new(),
            cancelled: false,
        }
    }

    #[test]
    fn exclude_input_splits_on_commas_and_space() {
        assert_eq!(
            parse_exclude_input(".git, node_modules  target;.idea"),
            vec![".git", "node_modules", "target", ".idea"]
        );
        assert!(parse_exclude_input("  , ").is_empty());
    }

    #[test]
    fn visible_groups_sort_and_filter() {
        let report = report();
        // Wasted: group 1 wastes 150, group 0 wastes 100.
        assert_eq!(visible_group_indices(&report, SortMode::Wasted, ""), vec![1, 0]);
        assert_eq!(visible_group_indices(&report, SortMode::Size, ""), vec![0, 1]);
        assert_eq!(visible_group_indices(&report, SortMode::Copies, ""), vec![1, 0]);
        assert_eq!(visible_group_indices(&report, SortMode::FirstPath, ""), vec![0, 1]);
        assert_eq!(visible_group_indices(&report, SortMode::Wasted, "PHOTOS"), vec![1]);
        assert_eq!(visible_group_indices(&report, SortMode::Wasted, "aaaa"), vec![0]);
        assert!(visible_group_indices(&report, SortMode::Wasted, "nope").is_empty());
    }

    #[test]
    fn keep_choice_and_deletion_plan_never_touch_kept_copy() {
        let report = report();
        // Default: first path of each group is kept.
        let plan = deletion_plan(&report, &HashMap::new());
        assert_eq!(
            plan,
            vec![
                PathBuf::from("/data/y.txt"),
                PathBuf::from("/photos/b.jpg"),
                PathBuf::from("/photos/c.jpg"),
                PathBuf::from("/photos/d.jpg"),
            ]
        );
        // Choosing the other copy flips which file would be deleted.
        let mut keep = HashMap::new();
        keep.insert("aaaa".to_string(), PathBuf::from("/data/y.txt"));
        // A stale choice (path no longer in the group) falls back to first.
        keep.insert("bbbb".to_string(), PathBuf::from("/photos/gone.jpg"));
        let plan = deletion_plan(&report, &keep);
        assert!(plan.contains(&PathBuf::from("/data/x.txt")));
        assert!(!plan.contains(&PathBuf::from("/data/y.txt")));
        assert!(!plan.contains(&PathBuf::from("/photos/a.jpg")));
    }

    #[test]
    fn apply_deletions_drops_finished_groups_and_updates_stats() {
        let mut report = report();
        let deleted: HashSet<PathBuf> = [
            PathBuf::from("/data/y.txt"),
            PathBuf::from("/photos/b.jpg"),
            PathBuf::from("/photos/c.jpg"),
        ]
        .into_iter()
        .collect();
        assert_eq!(apply_deletions(&mut report, &deleted), 3);
        // Group 0 now has one copy -> gone; group 1 keeps a + d.
        assert_eq!(report.groups.len(), 1);
        assert_eq!(report.stats.duplicate_groups, 1);
        assert_eq!(report.stats.duplicate_files, 2);
        assert_eq!(report.stats.wasted_bytes, 50);
    }

    #[test]
    fn default_excludes_merge_without_duplicates() {
        let user = vec![".git".to_string(), "custom".to_string()];
        let merged = effective_excludes(&user, true);
        assert_eq!(merged[..2], [".git", "custom"]);
        assert!(merged.iter().any(|name| name == "node_modules"));
        assert_eq!(merged.iter().filter(|name| *name == ".git").count(), 1);
        assert_eq!(effective_excludes(&user, false), user);
        assert!(DEFAULT_EXCLUDES.contains(&".git"));
    }

    #[test]
    fn truncate_and_summary_and_roots() {
        assert_eq!(truncate_middle("/a/b.txt", 78), "/a/b.txt");
        let long = format!("/{}/file.txt", "x".repeat(100));
        let short = truncate_middle(&long, 40);
        assert_eq!(short.chars().count(), 40);
        assert!(short.ends_with("file.txt"));
        assert!(summary_line(&report()).contains("250 B wasted"));

        let mut roots = vec![PathBuf::from("/a")];
        assert_eq!(add_roots(&mut roots, [PathBuf::from("/a"), PathBuf::from("/b")]), 1);
        assert_eq!(roots.len(), 2);
        assert_eq!(reveal_dir(Path::new("/a/b/c.txt")), Path::new("/a/b"));
    }
}
