//! Thin CLI shell over the `dupefinder` library: parse, scan, then either
//! print/export the report or open the TUI. Exit codes: 0 on success
//! (duplicates or not — this is a reporting tool), 2 on usage errors,
//! 1 on output/TUI failures.

use std::process::ExitCode;

use dupefinder::cli::{parse_args, CliAction, OutputFormat, HELP};
use dupefinder::{find_duplicates, format_csv, format_json, format_text, tui};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cli = match parse_args(args) {
        Ok(CliAction::Help) => {
            print!("{HELP}");
            return ExitCode::SUCCESS;
        }
        Ok(CliAction::Version) => {
            println!("dupefinder {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Ok(CliAction::Run(cli)) => cli,
        Err(message) => {
            eprintln!("error: {message}");
            return ExitCode::from(2);
        }
    };

    for root in &cli.roots {
        if !root.exists() {
            eprintln!("error: {} does not exist", root.display());
            return ExitCode::from(2);
        }
    }

    if cli.tui {
        eprintln!("Scanning…");
    }
    let report = find_duplicates(&cli.roots, &cli.options);

    if cli.tui {
        return match tui::run(&report) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: terminal UI failed: {e}");
                ExitCode::FAILURE
            }
        };
    }

    let rendered = match cli.format {
        OutputFormat::Text => format_text(&report),
        OutputFormat::Json => format_json(&report),
        OutputFormat::Csv => format_csv(&report),
    };

    match &cli.output {
        Some(path) => match std::fs::write(path, &rendered) {
            Ok(()) => {
                eprintln!(
                    "Wrote {} duplicate group(s) to {}",
                    report.groups.len(),
                    path.display()
                );
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("error: could not write {}: {e}", path.display());
                ExitCode::FAILURE
            }
        },
        None => {
            print!("{rendered}");
            ExitCode::SUCCESS
        }
    }
}
