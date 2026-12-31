//! End-to-end tests against real files in a temporary directory.
//! No test-helper crates: a tiny RAII temp dir keeps deps light.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use dupefinder::{find_duplicates, format_csv, format_json, ScanOptions};

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "dupefinder-test-{}-{label}-{unique}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }

    fn write(&self, relative: &str, contents: &[u8]) -> PathBuf {
        let path = self.0.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent dirs");
        }
        fs::write(&path, contents).expect("write test file");
        path
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn scan(dir: &TempDir) -> dupefinder::ScanReport {
    find_duplicates(&[dir.path().to_path_buf()], &ScanOptions::default())
}

#[test]
fn finds_identical_files_across_subdirectories() {
    let dir = TempDir::new("identical");
    dir.write("a.txt", b"hello duplicates");
    dir.write("nested/b.txt", b"hello duplicates");
    dir.write("nested/deeper/c.txt", b"hello duplicates");
    dir.write("unique.txt", b"something else entirely");

    let report = scan(&dir);
    assert_eq!(report.groups.len(), 1);
    assert_eq!(report.groups[0].paths.len(), 3);
    assert_eq!(report.stats.duplicate_files, 3);
    assert_eq!(
        report.stats.wasted_bytes,
        2 * b"hello duplicates".len() as u64
    );
    assert!(report.errors.is_empty());
}

#[test]
fn same_size_different_content_is_not_a_duplicate() {
    let dir = TempDir::new("same-size");
    dir.write("a.bin", b"AAAAAAAA");
    dir.write("b.bin", b"AAAAAAAB");
    dir.write("c.bin", b"BBBBBBBB");

    let report = scan(&dir);
    assert!(report.groups.is_empty());
    // All three shared a size, so all three reached the sampled stage.
    assert_eq!(report.stats.size_candidates, 3);
    assert_eq!(report.stats.partial_hashed, 3);
}

#[test]
fn unique_sizes_are_never_hashed() {
    let dir = TempDir::new("unique-sizes");
    dir.write("a", b"1");
    dir.write("b", b"22");
    dir.write("c", b"333");

    let report = scan(&dir);
    assert!(report.groups.is_empty());
    assert_eq!(report.stats.files_scanned, 3);
    assert_eq!(report.stats.size_candidates, 0);
    assert_eq!(report.stats.partial_hashed, 0);
    assert_eq!(report.stats.full_hashed, 0);
}

#[test]
fn large_files_differing_only_in_the_middle_are_rejected() {
    // 1 MiB files whose head and tail match but whose sampled middle
    // window differs: the partial hash must separate them, so neither
    // should need a full read.
    let dir = TempDir::new("middle-diff");
    let mut a = vec![7u8; 1024 * 1024];
    let mut b = a.clone();
    a[512 * 1024] = 1;
    b[512 * 1024] = 2;
    dir.write("a.bin", &a);
    dir.write("b.bin", &b);

    let report = scan(&dir);
    assert!(report.groups.is_empty());
    assert_eq!(report.stats.full_hashed, 0);
}

#[test]
fn large_identical_files_are_confirmed_by_full_hash() {
    let dir = TempDir::new("large-identical");
    let contents: Vec<u8> = (0..300_000u32).map(|i| (i % 253) as u8).collect();
    dir.write("a.bin", &contents);
    dir.write("copy/b.bin", &contents);

    let report = scan(&dir);
    assert_eq!(report.groups.len(), 1);
    assert_eq!(report.stats.full_hashed, 2);
    assert_eq!(report.groups[0].hash.len(), 64);
}

#[test]
fn large_files_differing_outside_sampled_windows_need_full_hash() {
    // Difference sits between the head and middle windows, so the sampled
    // hashes collide and only the full hash can tell them apart.
    let dir = TempDir::new("unsampled-diff");
    let mut a = vec![3u8; 1024 * 1024];
    let mut b = a.clone();
    a[100_000] = 9;
    b[100_000] = 10;
    dir.write("a.bin", &a);
    dir.write("b.bin", &b);

    let report = scan(&dir);
    assert!(report.groups.is_empty(), "full hash must separate them");
    assert_eq!(report.stats.full_hashed, 2);
}

#[test]
fn min_size_filters_small_files() {
    let dir = TempDir::new("min-size");
    dir.write("a.txt", b"tiny");
    dir.write("b.txt", b"tiny");

    let options = ScanOptions {
        min_size: 1024,
        ..ScanOptions::default()
    };
    let report = find_duplicates(&[dir.path().to_path_buf()], &options);
    assert!(report.groups.is_empty());
    assert_eq!(report.stats.files_scanned, 2);
}

#[test]
fn zero_byte_files_are_ignored_by_default() {
    let dir = TempDir::new("empty");
    dir.write("a", b"");
    dir.write("b", b"");
    assert!(scan(&dir).groups.is_empty());

    let options = ScanOptions {
        min_size: 0,
        ..ScanOptions::default()
    };
    let report = find_duplicates(&[dir.path().to_path_buf()], &options);
    assert_eq!(report.groups.len(), 1);
}

#[test]
fn excluded_directories_are_pruned() {
    let dir = TempDir::new("exclude");
    dir.write("keep/a.txt", b"same contents");
    dir.write("node_modules/b.txt", b"same contents");

    let options = ScanOptions {
        exclude: vec!["node_modules".to_string()],
        ..ScanOptions::default()
    };
    let report = find_duplicates(&[dir.path().to_path_buf()], &options);
    assert!(report.groups.is_empty());
    assert_eq!(report.stats.files_scanned, 1);
}

#[test]
fn multiple_roots_are_scanned_together() {
    let one = TempDir::new("root-one");
    let two = TempDir::new("root-two");
    one.write("a.txt", b"cross-root duplicate");
    two.write("b.txt", b"cross-root duplicate");

    let report = find_duplicates(
        &[one.path().to_path_buf(), two.path().to_path_buf()],
        &ScanOptions::default(),
    );
    assert_eq!(report.groups.len(), 1);
    assert_eq!(report.groups[0].paths.len(), 2);
}

#[test]
fn groups_are_sorted_by_wasted_space() {
    let dir = TempDir::new("sorting");
    dir.write("small-a", &[1u8; 100]);
    dir.write("small-b", &[1u8; 100]);
    dir.write("big-a", &[2u8; 5000]);
    dir.write("big-b", &[2u8; 5000]);
    dir.write("big-c", &[2u8; 5000]);

    let report = scan(&dir);
    assert_eq!(report.groups.len(), 2);
    assert_eq!(report.groups[0].size, 5000);
    assert_eq!(report.groups[0].wasted_bytes(), 10_000);
}

#[test]
fn json_and_csv_exports_contain_the_group() {
    let dir = TempDir::new("export");
    dir.write("a.txt", b"export me");
    dir.write("b.txt", b"export me");

    let report = scan(&dir);
    let json = format_json(&report);
    assert!(json.contains("\"duplicate_groups\": 1"), "{json}");
    assert!(json.contains("a.txt") && json.contains("b.txt"));

    let csv = format_csv(&report);
    assert_eq!(csv.lines().count(), 3, "header + one row per file: {csv}");
}

#[test]
fn scanning_never_modifies_files() {
    let dir = TempDir::new("read-only");
    let a = dir.write("a.txt", b"do not touch");
    let b = dir.write("b.txt", b"do not touch");

    let report = scan(&dir);
    assert_eq!(report.groups.len(), 1);
    assert_eq!(fs::read(&a).unwrap(), b"do not touch");
    assert_eq!(fs::read(&b).unwrap(), b"do not touch");
}
