//! Desktop GUI (eframe/egui + rfd native dialogs), modelled on mainstream
//! duplicate finders such as dupeGuru and CCleaner's Duplicate Finder:
//! pick folders, set options, scan with a progress bar, browse duplicate
//! groups in a table with wasted space, export JSON/CSV.
//!
//! Like the CLI and TUI it is **report-only**: there is no delete, move or
//! rename action anywhere in this window. The most it can do to a file is
//! copy its path or reveal its folder.
//!
//! The scan itself runs on a worker thread (the same
//! [`find_duplicates_with_progress`](crate::find_duplicates_with_progress)
//! engine the CLI uses) and streams progress back over a channel, so the
//! window stays responsive and the scan can be cancelled.
//!
//! Built only with the default `gui` feature; without it [`run`] returns
//! an error explaining how to rebuild, and the CLI/TUI are unaffected.

use std::path::{Path, PathBuf};

#[cfg(not(feature = "gui"))]
use crate::cli::Cli;
use crate::finder::ScanReport;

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
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{mpsc, Arc};
    use std::time::Instant;

    use eframe::egui;

    use super::{add_roots, parse_exclude_input, reveal_dir, summary_line, truncate_middle,
                visible_group_indices, SortMode};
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

    pub struct DupefinderApp {
        roots: Vec<PathBuf>,
        manual_path: String,
        min_size_text: String,
        exclude_text: String,
        threads: usize, // 0 = all CPUs
        follow_symlinks: bool,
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
            }
        }

        fn options(&self) -> Result<ScanOptions, String> {
            let min_size = parse_size(&self.min_size_text)
                .map_err(|e| format!("Minimum size: {e} (try 1, 10KB, 1MiB)"))?;
            Ok(ScanOptions {
                min_size,
                follow_symlinks: self.follow_symlinks,
                exclude: parse_exclude_input(&self.exclude_text),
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
            if ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Enter)) {
                self.start_scan(ctx);
            }

            egui::TopBottomPanel::top("header").show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.heading("dupefinder");
                    ui.label(
                        egui::RichText::new("Find duplicate files — report-only, never deletes")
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
                            egui::RichText::new("Ctrl+Enter scans · nothing is ever deleted")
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
        }
    }

    impl DupefinderApp {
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
                    "Exports contain groups, sizes, wasted bytes, SHA-256 and paths. \
                     dupefinder never deletes, moves or modifies files — removing \
                     copies is always your decision.",
                )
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
                                        for path in &group.paths {
                                            ui.horizontal(|ui| {
                                                let text = path.display().to_string();
                                                ui.monospace(truncate_middle(&text, 78))
                                                    .on_hover_text(&text);
                                                if ui.small_button("Copy").clicked() {
                                                    copy_path = Some(text);
                                                }
                                                if ui.small_button("Reveal").clicked() {
                                                    reveal_path = Some(path.clone());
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
