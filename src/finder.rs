//! The duplicate-finding pipeline.
//!
//! Three stages, each strictly cheaper than the next one it feeds:
//!
//! 1. **Size grouping** — files with a unique size cannot have a duplicate
//!    and are never opened.
//! 2. **Sampled partial hash** — same-size files are hashed over head /
//!    middle / tail windows (at most 24 KiB read per file). Most same-size
//!    non-duplicates die here.
//! 3. **Full hash** — only files that survived both stages are read end to
//!    end. Small files (<= 24 KiB) skip this stage because stage 2 already
//!    covered every byte.
//!
//! Stages 2 and 3 run in parallel on a rayon thread pool. This module only
//! ever *reads* files; nothing here deletes, moves or modifies anything.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use rayon::prelude::*;
use walkdir::WalkDir;

use crate::hash::{hash_file_full, hash_file_sampled, SAMPLE_THRESHOLD};

/// Knobs for a scan.
#[derive(Debug, Clone)]
pub struct ScanOptions {
    /// Files smaller than this are ignored. Defaults to 1, so zero-byte
    /// files (which are trivially "identical") don't create noise groups.
    pub min_size: u64,
    /// Follow symlinks while walking. Off by default: a symlink to a file
    /// is not itself a duplicate of its target.
    pub follow_symlinks: bool,
    /// Directory names to prune wherever they appear (e.g. `.git`,
    /// `node_modules`, `target`).
    pub exclude: Vec<String>,
    /// Rayon worker count. `None` uses one thread per logical CPU.
    pub threads: Option<usize>,
}

impl Default for ScanOptions {
    fn default() -> Self {
        Self {
            min_size: 1,
            follow_symlinks: false,
            exclude: Vec::new(),
            threads: None,
        }
    }
}

/// One set of files with identical size and identical full SHA-256.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DuplicateGroup {
    /// Size of each file in the group, in bytes.
    pub size: u64,
    /// Full SHA-256 of the shared contents, lowercase hex.
    pub hash: String,
    /// Paths in the group, sorted. Always at least two entries.
    pub paths: Vec<PathBuf>,
}

impl DuplicateGroup {
    /// Bytes reclaimable by keeping one copy and removing the rest.
    /// (dupefinder itself never removes anything; this is informational.)
    pub fn wasted_bytes(&self) -> u64 {
        self.size.saturating_mul(self.paths.len().saturating_sub(1) as u64)
    }
}

/// Counters describing how much work each pipeline stage actually did.
/// These make the staged design observable: `full_hashed` should normally
/// be a tiny fraction of `files_scanned`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScanStats {
    pub files_scanned: u64,
    pub bytes_scanned: u64,
    /// Files that shared their size with at least one other file.
    pub size_candidates: u64,
    /// Files that went through the sampled partial hash.
    pub partial_hashed: u64,
    /// Files that needed a full read. Small files are excluded: their
    /// sampled hash already covered the whole file.
    pub full_hashed: u64,
    pub duplicate_groups: usize,
    pub duplicate_files: usize,
    pub wasted_bytes: u64,
}

/// A non-fatal problem encountered while scanning (unreadable file,
/// vanished directory, ...). Scanning continues past these.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanError {
    pub path: PathBuf,
    pub message: String,
}

/// The complete result of a scan.
#[derive(Debug, Clone)]
pub struct ScanReport {
    pub roots: Vec<PathBuf>,
    /// Duplicate groups, largest wasted space first.
    pub groups: Vec<DuplicateGroup>,
    pub stats: ScanStats,
    pub errors: Vec<ScanError>,
    /// True when the scan was cancelled part-way (see
    /// [`find_duplicates_with_progress`]). Groups reported are still real
    /// duplicates, but the scan may not have covered everything.
    pub cancelled: bool,
}

/// Which pipeline stage a [`ScanProgress`] update comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanStage {
    /// Walking the roots and grouping by size (total unknown).
    Walking,
    /// Sampled partial hashing of same-size candidates.
    PartialHash,
    /// Full SHA-256 of the survivors.
    FullHash,
}

impl ScanStage {
    pub fn label(self) -> &'static str {
        match self {
            ScanStage::Walking => "Walking folders",
            ScanStage::PartialHash => "Sampled hashing",
            ScanStage::FullHash => "Full SHA-256 hashing",
        }
    }
}

/// A progress update from a running scan, for UIs. `total` is `None`
/// while walking (the file count isn't known until the walk finishes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScanProgress {
    pub stage: ScanStage,
    pub done: u64,
    pub total: Option<u64>,
}

impl ScanProgress {
    /// Completion fraction in `0.0..=1.0`, when a total is known.
    pub fn fraction(&self) -> Option<f32> {
        self.total
            .filter(|&total| total > 0)
            .map(|total| (self.done as f32 / total as f32).clamp(0.0, 1.0))
    }
}

impl ScanReport {
    pub fn has_duplicates(&self) -> bool {
        !self.groups.is_empty()
    }
}

/// Scan `roots` (files or directories) and report duplicate groups.
///
/// Never panics on I/O problems and never modifies the filesystem:
/// unreadable entries land in [`ScanReport::errors`] and the scan carries on.
pub fn find_duplicates(roots: &[PathBuf], options: &ScanOptions) -> ScanReport {
    find_duplicates_with_progress(roots, options, &AtomicBool::new(false), &|_| {})
}

/// Like [`find_duplicates`], but reports [`ScanProgress`] as it goes and
/// stops early when `cancel` is set (the report then has
/// `cancelled: true` and may be partial). The progress callback is called
/// from worker threads, so it must be `Sync`; it is throttled (not called
/// for every single file on huge scans).
pub fn find_duplicates_with_progress(
    roots: &[PathBuf],
    options: &ScanOptions,
    cancel: &AtomicBool,
    progress: &(dyn Fn(ScanProgress) + Sync),
) -> ScanReport {
    let mut errors: Vec<ScanError> = Vec::new();
    let mut stats = ScanStats::default();

    // ---- Stage 1: walk + group by size ----------------------------------
    let mut by_size: HashMap<u64, Vec<PathBuf>> = HashMap::new();
    for root in roots {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        collect_files(root, options, cancel, progress, &mut stats, &mut by_size, &mut errors);
    }
    by_size.retain(|_, paths| paths.len() > 1);
    stats.size_candidates = by_size.values().map(|p| p.len() as u64).sum();

    // Hashing stages run on a dedicated pool when a thread count is given,
    // otherwise on rayon's global pool.
    let run = |errors: &mut Vec<ScanError>, stats: &mut ScanStats| {
        hash_stages(by_size, cancel, progress, errors, stats)
    };
    let groups = match options.threads {
        Some(n) if n > 0 => match rayon::ThreadPoolBuilder::new().num_threads(n).build() {
            Ok(pool) => pool.install(|| run(&mut errors, &mut stats)),
            Err(_) => run(&mut errors, &mut stats),
        },
        _ => run(&mut errors, &mut stats),
    };

    stats.duplicate_groups = groups.len();
    stats.duplicate_files = groups.iter().map(|g| g.paths.len()).sum();
    stats.wasted_bytes = groups.iter().map(DuplicateGroup::wasted_bytes).sum();

    ScanReport {
        roots: roots.to_vec(),
        groups,
        stats,
        errors,
        cancelled: cancel.load(Ordering::Relaxed),
    }
}

/// Walk one root, recording every regular file of at least `min_size`
/// bytes into `by_size`.
fn collect_files(
    root: &PathBuf,
    options: &ScanOptions,
    cancel: &AtomicBool,
    progress: &(dyn Fn(ScanProgress) + Sync),
    stats: &mut ScanStats,
    by_size: &mut HashMap<u64, Vec<PathBuf>>,
    errors: &mut Vec<ScanError>,
) {
    // A root may be a single file.
    match std::fs::metadata(root) {
        Ok(meta) if meta.is_file() => {
            record_file(root.clone(), meta.len(), options, stats, by_size);
            return;
        }
        Ok(_) => {}
        Err(e) => {
            errors.push(ScanError {
                path: root.clone(),
                message: e.to_string(),
            });
            return;
        }
    }

    let walker = WalkDir::new(root)
        .follow_links(options.follow_symlinks)
        .into_iter();
    for entry in walker.filter_entry(|entry| {
        // Prune excluded directories by name (but never the root itself).
        !(entry.depth() > 0
            && entry.file_type().is_dir()
            && entry
                .file_name()
                .to_str()
                .is_some_and(|name| options.exclude.iter().any(|x| x == name)))
    }) {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        match entry {
            Ok(entry) => {
                let is_file = if options.follow_symlinks {
                    entry.path().is_file()
                } else {
                    entry.file_type().is_file()
                };
                if !is_file {
                    continue;
                }
                match entry.metadata() {
                    Ok(meta) => {
                        record_file(entry.into_path(), meta.len(), options, stats, by_size);
                        if stats.files_scanned % 512 == 0 {
                            progress(ScanProgress {
                                stage: ScanStage::Walking,
                                done: stats.files_scanned,
                                total: None,
                            });
                        }
                    }
                    Err(e) => errors.push(ScanError {
                        path: entry.into_path(),
                        message: e.to_string(),
                    }),
                }
            }
            Err(e) => errors.push(ScanError {
                path: e.path().map(|p| p.to_path_buf()).unwrap_or_default(),
                message: e.to_string(),
            }),
        }
    }
}

fn record_file(
    path: PathBuf,
    size: u64,
    options: &ScanOptions,
    stats: &mut ScanStats,
    by_size: &mut HashMap<u64, Vec<PathBuf>>,
) {
    stats.files_scanned += 1;
    stats.bytes_scanned = stats.bytes_scanned.saturating_add(size);
    if size >= options.min_size {
        by_size.entry(size).or_default().push(path);
    }
}

/// Stages 2 and 3: sampled hash, then full hash for the survivors.
fn hash_stages(
    by_size: HashMap<u64, Vec<PathBuf>>,
    cancel: &AtomicBool,
    progress: &(dyn Fn(ScanProgress) + Sync),
    errors: &mut Vec<ScanError>,
    stats: &mut ScanStats,
) -> Vec<DuplicateGroup> {
    // ---- Stage 2: sampled partial hash, in parallel ----------------------
    let candidates: Vec<(u64, PathBuf)> = by_size
        .into_iter()
        .flat_map(|(size, paths)| paths.into_iter().map(move |p| (size, p)))
        .collect();
    stats.partial_hashed = candidates.len() as u64;

    let partial_results = hash_in_parallel(
        &candidates,
        ScanStage::PartialHash,
        cancel,
        progress,
        |size, path| hash_file_sampled(path, size),
    );

    let mut by_partial: HashMap<(u64, String), Vec<PathBuf>> = HashMap::new();
    for result in partial_results {
        match result {
            Ok((size, hash, path)) => by_partial.entry((size, hash)).or_default().push(path),
            Err(e) => errors.push(e),
        }
    }
    by_partial.retain(|_, paths| paths.len() > 1);

    // Small files were fully hashed in stage 2; large files need stage 3.
    let mut groups: Vec<DuplicateGroup> = Vec::new();
    let mut needs_full: Vec<(u64, PathBuf)> = Vec::new();
    for ((size, hash), mut paths) in by_partial {
        if size <= SAMPLE_THRESHOLD {
            paths.sort();
            groups.push(DuplicateGroup { size, hash, paths });
        } else {
            needs_full.extend(paths.into_iter().map(|p| (size, p)));
        }
    }

    // ---- Stage 3: full hash, in parallel ---------------------------------
    stats.full_hashed = needs_full.len() as u64;
    let full_results = hash_in_parallel(
        &needs_full,
        ScanStage::FullHash,
        cancel,
        progress,
        |_size, path| hash_file_full(path),
    );

    let mut by_full: HashMap<(u64, String), Vec<PathBuf>> = HashMap::new();
    for result in full_results {
        match result {
            Ok((size, hash, path)) => by_full.entry((size, hash)).or_default().push(path),
            Err(e) => errors.push(e),
        }
    }
    for ((size, hash), mut paths) in by_full {
        if paths.len() > 1 {
            paths.sort();
            groups.push(DuplicateGroup { size, hash, paths });
        }
    }

    // Deterministic output: most wasted space first, then largest files,
    // then first path. Identical scans produce identical reports.
    groups.sort_by(|a, b| {
        b.wasted_bytes()
            .cmp(&a.wasted_bytes())
            .then_with(|| b.size.cmp(&a.size))
            .then_with(|| a.paths.first().cmp(&b.paths.first()))
    });
    errors.sort_by(|a, b| a.path.cmp(&b.path));
    groups
}

/// Hash `items` in parallel, reporting throttled progress. Items not
/// started before cancellation are dropped silently (not errors); the
/// caller learns about the cancellation from `ScanReport::cancelled`.
fn hash_in_parallel<F>(
    items: &[(u64, PathBuf)],
    stage: ScanStage,
    cancel: &AtomicBool,
    progress: &(dyn Fn(ScanProgress) + Sync),
    hash: F,
) -> Vec<Result<(u64, String, PathBuf), ScanError>>
where
    F: Fn(u64, &PathBuf) -> std::io::Result<String> + Sync,
{
    let total = items.len() as u64;
    progress(ScanProgress { stage, done: 0, total: Some(total) });
    let done = AtomicU64::new(0);
    let results: Vec<Option<Result<(u64, String, PathBuf), ScanError>>> = items
        .par_iter()
        .map(|(size, path)| {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            let result = hash(*size, path)
                .map(|hash| (*size, hash, path.clone()))
                .map_err(|e| ScanError {
                    path: path.clone(),
                    message: e.to_string(),
                });
            let done = done.fetch_add(1, Ordering::Relaxed) + 1;
            if done % 64 == 0 || done == total {
                progress(ScanProgress { stage, done, total: Some(total) });
            }
            Some(result)
        })
        .collect();
    results.into_iter().flatten().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wasted_bytes_counts_all_but_one_copy() {
        let group = DuplicateGroup {
            size: 100,
            hash: "x".to_string(),
            paths: vec![PathBuf::from("a"), PathBuf::from("b"), PathBuf::from("c")],
        };
        assert_eq!(group.wasted_bytes(), 200);
    }

    #[test]
    fn progress_fraction_and_cancel() {
        let p = ScanProgress { stage: ScanStage::PartialHash, done: 25, total: Some(100) };
        assert_eq!(p.fraction(), Some(0.25));
        let walking = ScanProgress { stage: ScanStage::Walking, done: 9, total: None };
        assert_eq!(walking.fraction(), None);

        // A pre-set cancel flag stops the scan before any root is walked.
        let cancel = AtomicBool::new(true);
        let report = find_duplicates_with_progress(
            &[PathBuf::from(".")],
            &ScanOptions::default(),
            &cancel,
            &|_| {},
        );
        assert!(report.cancelled);
        assert_eq!(report.stats.files_scanned, 0);
    }

    #[test]
    fn missing_root_is_an_error_not_a_panic() {
        let report = find_duplicates(
            &[PathBuf::from("/definitely/does/not/exist/dupefinder")],
            &ScanOptions::default(),
        );
        assert!(report.groups.is_empty());
        assert_eq!(report.errors.len(), 1);
        assert_eq!(report.stats.files_scanned, 0);
    }
}
