//! Rendering a [`ScanReport`] as text, JSON or CSV.
//!
//! JSON and CSV are serialised by hand (with proper escaping) to keep the
//! dependency tree to the four crates the tool actually needs.

use std::fmt::Write as _;

use crate::finder::ScanReport;

/// Human-readable byte size, e.g. `1.5 MiB`. Values below 1 KiB are exact.
pub fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

/// Plain-text report for terminals.
pub fn format_text(report: &ScanReport) -> String {
    let mut out = String::new();
    let stats = &report.stats;

    let _ = writeln!(
        out,
        "Scanned {} file(s) ({}) in {} root(s)",
        stats.files_scanned,
        human_bytes(stats.bytes_scanned),
        report.roots.len()
    );
    let _ = writeln!(
        out,
        "Pipeline: {} size candidate(s) -> {} sampled -> {} fully hashed",
        stats.size_candidates, stats.partial_hashed, stats.full_hashed
    );
    out.push('\n');
    if report.cancelled {
        out.push_str("Scan cancelled — results below may be partial.\n\n");
    }

    if report.groups.is_empty() {
        out.push_str("No duplicates found.\n");
    } else {
        for (index, group) in report.groups.iter().enumerate() {
            let _ = writeln!(
                out,
                "Group {}: {} file(s) x {} (wasted {}, sha256 {}…)",
                index + 1,
                group.paths.len(),
                human_bytes(group.size),
                human_bytes(group.wasted_bytes()),
                &group.hash[..group.hash.len().min(12)]
            );
            for path in &group.paths {
                let _ = writeln!(out, "  {}", path.display());
            }
            out.push('\n');
        }
        let _ = writeln!(
            out,
            "{} duplicate group(s), {} file(s), {} wasted if one copy of each is kept.",
            stats.duplicate_groups,
            stats.duplicate_files,
            human_bytes(stats.wasted_bytes)
        );
        out.push_str("Report only: this report never deletes or modifies files (GUI deletion is confirmed, to trash).\n");
    }

    if !report.errors.is_empty() {
        let _ = writeln!(out, "\n{} entr(ies) could not be read:", report.errors.len());
        for error in &report.errors {
            let _ = writeln!(out, "  {}: {}", error.path.display(), error.message);
        }
    }
    out
}

/// Pretty-printed JSON report. Paths are emitted lossily if they are not
/// valid UTF-8 (the text/CSV formats keep the raw display form).
pub fn format_json(report: &ScanReport) -> String {
    let stats = &report.stats;
    let mut out = String::from("{\n");
    let _ = writeln!(out, "  \"roots\": [{}],", json_string_list(
        report.roots.iter().map(|p| p.to_string_lossy().into_owned())
    ));
    let _ = writeln!(out, "  \"cancelled\": {},", report.cancelled);
    let _ = writeln!(out, "  \"stats\": {{");
    let _ = writeln!(out, "    \"files_scanned\": {},", stats.files_scanned);
    let _ = writeln!(out, "    \"bytes_scanned\": {},", stats.bytes_scanned);
    let _ = writeln!(out, "    \"size_candidates\": {},", stats.size_candidates);
    let _ = writeln!(out, "    \"partial_hashed\": {},", stats.partial_hashed);
    let _ = writeln!(out, "    \"full_hashed\": {},", stats.full_hashed);
    let _ = writeln!(out, "    \"duplicate_groups\": {},", stats.duplicate_groups);
    let _ = writeln!(out, "    \"duplicate_files\": {},", stats.duplicate_files);
    let _ = writeln!(out, "    \"wasted_bytes\": {}", stats.wasted_bytes);
    out.push_str("  },\n  \"groups\": [");
    for (index, group) in report.groups.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        out.push_str("\n    {\n");
        let _ = writeln!(out, "      \"size_bytes\": {},", group.size);
        let _ = writeln!(out, "      \"wasted_bytes\": {},", group.wasted_bytes());
        let _ = writeln!(out, "      \"sha256\": {},", json_escape(&group.hash));
        let _ = writeln!(
            out,
            "      \"paths\": [{}]",
            json_string_list(group.paths.iter().map(|p| p.to_string_lossy().into_owned()))
        );
        out.push_str("    }");
    }
    if report.groups.is_empty() {
        out.push_str("],\n  \"errors\": [");
    } else {
        out.push_str("\n  ],\n  \"errors\": [");
    }
    for (index, error) in report.errors.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        let _ = write!(
            out,
            "\n    {{\"path\": {}, \"message\": {}}}",
            json_escape(&error.path.to_string_lossy()),
            json_escape(&error.message)
        );
    }
    if report.errors.is_empty() {
        out.push_str("]\n}\n");
    } else {
        out.push_str("\n  ]\n}\n");
    }
    out
}

fn json_string_list<I: IntoIterator<Item = String>>(items: I) -> String {
    items
        .into_iter()
        .map(|item| json_escape(&item))
        .collect::<Vec<_>>()
        .join(", ")
}

/// A JSON string literal (including the surrounding quotes) for `value`.
pub fn json_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// CSV report: one row per duplicate file, so it drops straight into a
/// spreadsheet or `sort`/`awk` pipeline.
pub fn format_csv(report: &ScanReport) -> String {
    let mut out = String::from("group,size_bytes,wasted_bytes,sha256,path\n");
    for (index, group) in report.groups.iter().enumerate() {
        for path in &group.paths {
            let _ = writeln!(
                out,
                "{},{},{},{},{}",
                index + 1,
                group.size,
                group.wasted_bytes(),
                group.hash,
                csv_escape(&path.to_string_lossy())
            );
        }
    }
    out
}

/// RFC 4180 field escaping: quote when the field contains a comma, quote or
/// newline, doubling any inner quotes.
pub fn csv_escape(value: &str) -> String {
    if value.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::finder::{DuplicateGroup, ScanStats};
    use std::path::PathBuf;

    fn sample_report() -> ScanReport {
        ScanReport {
            roots: vec![PathBuf::from("/tmp/data")],
            groups: vec![DuplicateGroup {
                size: 2048,
                hash: "abcdef".to_string(),
                paths: vec![
                    PathBuf::from("/tmp/data/a,b.txt"),
                    PathBuf::from("/tmp/data/quote\".txt"),
                ],
            }],
            stats: ScanStats {
                files_scanned: 2,
                bytes_scanned: 4096,
                duplicate_groups: 1,
                duplicate_files: 2,
                wasted_bytes: 2048,
                ..ScanStats::default()
            },
            errors: Vec::new(),
            cancelled: false,
        }
    }

    #[test]
    fn human_bytes_scales() {
        assert_eq!(human_bytes(0), "0 B");
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(1024), "1.0 KiB");
        assert_eq!(human_bytes(1536), "1.5 KiB");
        assert_eq!(human_bytes(5 * 1024 * 1024), "5.0 MiB");
    }

    #[test]
    fn json_escapes_special_characters() {
        assert_eq!(json_escape("a\"b\\c\nd"), "\"a\\\"b\\\\c\\nd\"");
        let json = format_json(&sample_report());
        assert!(json.contains("\\\""), "quote in path must be escaped: {json}");
        assert!(json.contains("\"wasted_bytes\": 2048"));
    }

    #[test]
    fn csv_quotes_fields_that_need_it() {
        assert_eq!(csv_escape("plain"), "plain");
        assert_eq!(csv_escape("a,b"), "\"a,b\"");
        assert_eq!(csv_escape("a\"b"), "\"a\"\"b\"");
        let csv = format_csv(&sample_report());
        assert!(csv.starts_with("group,size_bytes,wasted_bytes,sha256,path\n"));
        assert_eq!(csv.lines().count(), 3);
    }

    #[test]
    fn text_report_mentions_safety_and_totals() {
        let text = format_text(&sample_report());
        assert!(text.contains("Group 1"));
        assert!(text.contains("never deletes"));
    }
}
