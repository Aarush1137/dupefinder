//! dupefinder — a fast duplicate file finder (CLI, TUI and GUI).
//!
//! The library exposes the whole engine so it can be embedded or tested
//! without the CLI:
//!
//! ```no_run
//! use std::path::PathBuf;
//! use dupefinder::{find_duplicates, ScanOptions};
//!
//! let report = find_duplicates(&[PathBuf::from(".")], &ScanOptions::default());
//! for group in &report.groups {
//!     println!("{} copies of {} bytes", group.paths.len(), group.size);
//! }
//! ```
//!
//! # How it works
//!
//! 1. **Size grouping** — unique-sized files are never opened.
//! 2. **Sampled partial hash** — same-size files are hashed over head /
//!    middle / tail windows (≤ 24 KiB read per file).
//! 3. **Full SHA-256** — only survivors are read end to end.
//!
//! Stages 2–3 run in parallel via rayon. The engine only reads files;
//! deletion exists solely in the GUI, behind Keep selection + confirmation,
//! and moves files to the OS trash/recycle bin.

pub mod cli;
pub mod finder;
pub mod gui;
pub mod hash;
pub mod report;
pub mod tui;

pub use finder::{
    find_duplicates, find_duplicates_with_progress, DuplicateGroup, ScanError, ScanOptions,
    ScanProgress, ScanReport, ScanStage, ScanStats,
};
pub use report::{format_csv, format_json, format_text, human_bytes};
