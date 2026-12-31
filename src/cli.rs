//! Command-line parsing, kept in the library so it is unit-testable and
//! `main.rs` stays a thin shell. Parsing is hand-rolled: the flag surface
//! is small and this avoids a large argument-parsing dependency.

use std::path::PathBuf;

use crate::finder::ScanOptions;

pub const HELP: &str = "\
dupefinder — fast duplicate file finder (CLI/TUI report-only; GUI can trash duplicates)

USAGE:
    dupefinder [OPTIONS] <DIR>...
    dupefinder --tui <DIR>
    dupefinder --gui [DIR]...     (folders optional; pick them in the window)

ARGS:
    <DIR>...              One or more directories (or files) to scan

OPTIONS:
    --gui                 Open the desktop GUI (folder picker, scan button,
                          results table, JSON/CSV export). Any DIRs and
                          --min-size/--exclude/etc. pre-fill the window
    --tui                 Open the interactive terminal UI after scanning
    --json                Emit the report as JSON
    --csv                 Emit the report as CSV (one row per duplicate file)
    -o, --output <FILE>   Write the report to FILE instead of stdout
    --min-size <SIZE>     Ignore files smaller than SIZE (e.g. 1024, 10KB,
                          1MiB). Default: 1 (skips zero-byte files)
    --exclude <NAME>      Skip directories named NAME (repeatable),
                          e.g. --exclude .git --exclude node_modules
    --threads <N>         Hashing worker threads (default: all CPUs)
    --follow-symlinks     Follow symlinks while walking
    -h, --help            Print this help
    -V, --version         Print version

EXAMPLES:
    dupefinder ~/Downloads
    dupefinder --gui
    dupefinder --gui --min-size 1MiB ~/Pictures ~/Downloads
    dupefinder --tui ~/Pictures
    dupefinder --json -o dupes.json ~/Documents ~/Desktop
    dupefinder --min-size 1MiB --exclude .git --exclude target .

SAFETY:
    The CLI/TUI only read files. In the GUI you choose a Keep copy per
    group and may delete the rest (confirmation first, to trash/recycle bin).
";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputFormat {
    Text,
    Json,
    Csv,
}

#[derive(Debug, Clone)]
pub struct Cli {
    pub roots: Vec<PathBuf>,
    pub gui: bool,
    pub tui: bool,
    pub format: OutputFormat,
    pub output: Option<PathBuf>,
    pub options: ScanOptions,
}

#[derive(Debug)]
pub enum CliAction {
    Run(Box<Cli>),
    Help,
    Version,
}

/// Parse arguments (excluding the program name).
pub fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<CliAction, String> {
    let mut cli = Cli {
        roots: Vec::new(),
        gui: false,
        tui: false,
        format: OutputFormat::Text,
        output: None,
        options: ScanOptions::default(),
    };

    let mut iter = args.into_iter();
    let mut only_paths = false;
    while let Some(arg) = iter.next() {
        if only_paths || !arg.starts_with('-') || arg == "-" {
            cli.roots.push(PathBuf::from(arg));
            continue;
        }
        // Support --flag=value alongside --flag value.
        let (flag, inline_value) = match arg.split_once('=') {
            Some((flag, value)) => (flag.to_string(), Some(value.to_string())),
            None => (arg, None),
        };
        let mut take_value = |name: &str| -> Result<String, String> {
            match &inline_value {
                Some(value) => Ok(value.clone()),
                None => iter
                    .next()
                    .ok_or_else(|| format!("{name} requires a value")),
            }
        };

        match flag.as_str() {
            "--" => only_paths = true,
            "-h" | "--help" => return Ok(CliAction::Help),
            "-V" | "--version" => return Ok(CliAction::Version),
            "--gui" => cli.gui = true,
            "--tui" => cli.tui = true,
            "--json" => cli.format = OutputFormat::Json,
            "--csv" => cli.format = OutputFormat::Csv,
            "--follow-symlinks" => cli.options.follow_symlinks = true,
            "-o" | "--output" => cli.output = Some(PathBuf::from(take_value("--output")?)),
            "--min-size" => {
                cli.options.min_size = parse_size(&take_value("--min-size")?)?;
            }
            "--exclude" => cli.options.exclude.push(take_value("--exclude")?),
            "--threads" => {
                let value = take_value("--threads")?;
                let threads: usize = value
                    .parse()
                    .map_err(|_| format!("--threads expects a positive integer, got {value:?}"))?;
                if threads == 0 {
                    return Err("--threads must be at least 1".to_string());
                }
                cli.options.threads = Some(threads);
            }
            other => return Err(format!("unknown option {other:?} (try --help)")),
        }
    }

    // The GUI has its own folder picker, so roots are optional there;
    // the CLI/TUI still require at least one directory.
    if cli.roots.is_empty() && !cli.gui {
        return Err("no directory given (try --help)".to_string());
    }
    if cli.gui && cli.tui {
        return Err("--gui cannot be combined with --tui".to_string());
    }
    if cli.gui && cli.format != OutputFormat::Text {
        return Err("--gui cannot be combined with --json/--csv (export from the GUI instead)".to_string());
    }
    if cli.gui && cli.output.is_some() {
        return Err("--gui cannot be combined with --output (export from the GUI instead)".to_string());
    }
    if cli.tui && cli.format != OutputFormat::Text {
        return Err("--tui cannot be combined with --json/--csv".to_string());
    }
    if cli.tui && cli.output.is_some() {
        return Err("--tui cannot be combined with --output".to_string());
    }
    Ok(CliAction::Run(Box::new(cli)))
}

/// Parse a byte size: a plain integer, or an integer with a suffix.
/// `KB`/`MB`/`GB` are decimal (1000-based); `KiB`/`MiB`/`GiB` and the
/// single letters `K`/`M`/`G` are binary (1024-based).
pub fn parse_size(input: &str) -> Result<u64, String> {
    let trimmed = input.trim();
    let split = trimmed
        .find(|c: char| c.is_ascii_alphabetic())
        .unwrap_or(trimmed.len());
    let (number, suffix) = trimmed.split_at(split);
    let value: u64 = number
        .trim()
        .parse()
        .map_err(|_| format!("invalid size {input:?}"))?;
    let multiplier: u64 = match suffix.trim().to_ascii_lowercase().as_str() {
        "" | "b" => 1,
        "k" | "kib" => 1024,
        "kb" => 1_000,
        "m" | "mib" => 1024 * 1024,
        "mb" => 1_000_000,
        "g" | "gib" => 1024 * 1024 * 1024,
        "gb" => 1_000_000_000,
        "t" | "tib" => 1024u64.pow(4),
        "tb" => 1_000_000_000_000,
        other => return Err(format!("unknown size suffix {other:?} in {input:?}")),
    };
    value
        .checked_mul(multiplier)
        .ok_or_else(|| format!("size {input:?} is too large"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<CliAction, String> {
        parse_args(args.iter().map(|s| s.to_string()))
    }

    #[test]
    fn parses_basic_invocation() {
        let CliAction::Run(cli) = parse(&["--tui", "/tmp"]).unwrap() else {
            panic!("expected Run");
        };
        assert!(cli.tui);
        assert_eq!(cli.roots, vec![PathBuf::from("/tmp")]);
    }

    #[test]
    fn parses_flags_with_equals_and_repeats() {
        let CliAction::Run(cli) = parse(&[
            "--json",
            "--min-size=1MiB",
            "--exclude",
            ".git",
            "--exclude=target",
            "--threads",
            "4",
            "-o",
            "out.json",
            "a",
            "b",
        ])
        .unwrap() else {
            panic!("expected Run");
        };
        assert_eq!(cli.format, OutputFormat::Json);
        assert_eq!(cli.options.min_size, 1024 * 1024);
        assert_eq!(cli.options.exclude, vec![".git", "target"]);
        assert_eq!(cli.options.threads, Some(4));
        assert_eq!(cli.output, Some(PathBuf::from("out.json")));
        assert_eq!(cli.roots.len(), 2);
    }

    #[test]
    fn rejects_bad_invocations() {
        assert!(parse(&[]).is_err());
        assert!(parse(&["--nope", "/tmp"]).is_err());
        assert!(parse(&["--min-size"]).is_err());
        assert!(parse(&["--tui", "--json", "/tmp"]).is_err());
        assert!(parse(&["--threads", "0", "/tmp"]).is_err());
    }

    #[test]
    fn gui_needs_no_roots_but_conflicts_with_other_modes() {
        let CliAction::Run(cli) = parse(&["--gui"]).unwrap() else {
            panic!("expected Run");
        };
        assert!(cli.gui);
        assert!(cli.roots.is_empty());

        let CliAction::Run(cli) =
            parse(&["--gui", "--min-size", "1MiB", "--exclude", ".git", "/tmp"]).unwrap()
        else {
            panic!("expected Run");
        };
        assert_eq!(cli.roots, vec![PathBuf::from("/tmp")]);
        assert_eq!(cli.options.exclude, vec![".git"]);

        assert!(parse(&["--gui", "--tui", "/tmp"]).is_err());
        assert!(parse(&["--gui", "--json", "/tmp"]).is_err());
        assert!(parse(&["--gui", "-o", "x.json", "/tmp"]).is_err());
        // Plain CLI behaviour is unchanged: no roots is still an error.
        assert!(parse(&[]).is_err());
    }

    #[test]
    fn double_dash_allows_dash_prefixed_paths() {
        let CliAction::Run(cli) = parse(&["--", "-weird-dir"]).unwrap() else {
            panic!("expected Run");
        };
        assert_eq!(cli.roots, vec![PathBuf::from("-weird-dir")]);
    }

    #[test]
    fn parse_size_suffixes() {
        assert_eq!(parse_size("1024").unwrap(), 1024);
        assert_eq!(parse_size("10KB").unwrap(), 10_000);
        assert_eq!(parse_size("1MiB").unwrap(), 1024 * 1024);
        assert_eq!(parse_size("2G").unwrap(), 2 * 1024 * 1024 * 1024);
        assert!(parse_size("lots").is_err());
        assert!(parse_size("10XB").is_err());
    }
}
