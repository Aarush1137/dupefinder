# dupefinder

> Find duplicate files in seconds — without ever deleting anything.

[![Rust](https://img.shields.io/badge/Rust-2021-orange?logo=rust)](https://www.rust-lang.org)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Tests](https://img.shields.io/badge/tests-30%20passing-brightgreen)](#development)
[![Platform](https://img.shields.io/badge/platform-Linux%20%7C%20macOS%20%7C%20Windows-lightgrey)](#installation)

![dupefinder demo](assets/demo.svg)

## Why dupefinder?

Mainstream tools for this job are slow, memory-hungry, or unsafe. dupefinder is a
small, fast Rust binary with a CLI for scripting and a terminal UI for humans —
no runtime, no daemon, no account, works offline.

## Architecture

![dupefinder architecture](assets/architecture.svg)

## Benchmarks

Measured locally on the release build (indicative, not a lab benchmark):

| Workload | Time | Notes |
|---|---|---|
| 2,200 same-size files / 138 MiB, 200 true duplicate pairs | ~1.0 s | only 400 files fully hashed |

A fast, **report-only** duplicate file finder written in Rust, with a
command-line interface and an interactive terminal UI.

dupefinder finds files with identical contents, groups them, and tells you
how much space the redundant copies waste. It **never deletes, moves, or
modifies anything** — what to remove is always your decision.

## Features

- **Three-stage pipeline** so most files are never fully read:
  1. group by file size (unique-sized files are never opened),
  2. sampled partial hash over head/middle/tail windows (≤ 24 KiB read
     per file, however large it is),
  3. full SHA-256 only for files that survive both stages.
- **Parallel hashing** with [rayon](https://docs.rs/rayon) across all CPUs
  (or `--threads N`).
- **CLI + TUI**: plain-text report, `--json` / `--csv` export, or a
  [ratatui](https://ratatui.rs) interface with a scrollable group list and
  a detail pane.
- **Multiple roots**, `--exclude` for directory names like `.git` or
  `node_modules`, `--min-size` filtering, optional symlink following.
- **Light dependencies**: `walkdir`, `rayon`, `ratatui`, `crossterm`.
  SHA-256, argument parsing, and JSON/CSV serialisation are implemented in
  the crate itself.
- **Library + binary**: the engine is usable from other Rust code
  (`dupefinder::find_duplicates`), the binary is a thin shell over it.
- Deterministic output (groups sorted by wasted space), non-fatal handling
  of unreadable files, and pipeline statistics in every report so you can
  see how much work each stage actually did.


## Quick install

```sh
curl -fsSL https://raw.githubusercontent.com/Aarush1137/dupefinder/main/install.sh | sh   # Linux/macOS
cargo install --git https://github.com/Aarush1137/dupefinder --locked                  # any OS
```

Windows, Homebrew/Scoop/AUR/Nix and checksum verification: [docs/INSTALL.md](docs/INSTALL.md) · [FAQ](docs/FAQ.md)

## Installation

Requires a Rust toolchain (1.74+):

```sh
git clone <this-repo>
cd dupefinder
cargo build --release
# binary at target/release/dupefinder
```

Or install it onto your `PATH`:

```sh
cargo install --path .
```

## Usage

```sh
# Scan a directory (text report)
dupefinder ~/Downloads

# Scan several roots at once
dupefinder ~/Documents ~/Desktop ~/Pictures

# Interactive TUI
dupefinder --tui ~/Pictures

# Machine-readable export
dupefinder --json -o dupes.json ~/Documents
dupefinder --csv ~/Downloads > dupes.csv

# Only care about larger files; skip VCS/dependency directories
dupefinder --min-size 1MiB --exclude .git --exclude node_modules --exclude target .
```

### Options

| Option | Description |
|---|---|
| `--tui` | Open the interactive terminal UI after scanning |
| `--json` | Emit the report as JSON |
| `--csv` | Emit CSV, one row per duplicate file |
| `-o, --output <FILE>` | Write the report to a file instead of stdout |
| `--min-size <SIZE>` | Ignore smaller files (`1024`, `10KB`, `1MiB`, …). Default `1`, which skips zero-byte files |
| `--exclude <NAME>` | Skip directories with this name (repeatable) |
| `--threads <N>` | Hashing worker threads (default: all CPUs) |
| `--follow-symlinks` | Follow symlinks while walking (off by default) |
| `-h, --help` / `-V, --version` | Help / version |

Exit code is `0` on a successful scan whether or not duplicates were
found (this is a reporting tool), `2` for usage errors, `1` for
output/TUI failures.

### Example output

```text
$ dupefinder /tmp/dupe-smoke
Scanned 5 file(s) (390.7 KiB) in 1 root(s)
Pipeline: 5 size candidate(s) -> 5 sampled -> 2 fully hashed

Group 1: 2 file(s) x 195.3 KiB (wasted 195.3 KiB, sha256 95e0fe394fbb…)
  /tmp/dupe-smoke/big1.bin
  /tmp/dupe-smoke/sub/big2.bin

Group 2: 2 file(s) x 22 B (wasted 22 B, sha256 64058cd6d834…)
  /tmp/dupe-smoke/a.txt
  /tmp/dupe-smoke/sub/b.txt

2 duplicate group(s), 4 file(s), 195.3 KiB wasted if one copy of each is kept.
Report only: dupefinder never deletes or modifies files.
```

### TUI keys

| Key | Action |
|---|---|
| `q` / `Esc` | Quit |
| `↑` / `↓` or `k` / `j` | Move selection |
| `PgUp` / `PgDn` | Move by 10 groups |
| `g` / `G` (or `Home` / `End`) | First / last group |

The left pane lists groups (copies × size, wasted space, short hash); the
right pane shows the selected group's paths and full SHA-256. A header and
stats strip stay visible, and the footer repeats the key bindings.

## Architecture

```
src/
  lib.rs      Public API surface and crate docs
  main.rs     Thin CLI shell: parse → scan → print/export or TUI
  cli.rs      Hand-rolled argument parsing (unit-tested)
  finder.rs   The pipeline: walk, size-group, sampled hash, full hash
  hash.rs     Streaming SHA-256 + sampled/full file hashing
  report.rs   Text / JSON / CSV rendering with proper escaping
  tui.rs      ratatui + crossterm interface (viewer only)
tests/
  integration.rs   End-to-end tests on real temp files
```

### How the pipeline works

1. **Walk & size-group** (`walkdir`). Every regular file at least
   `--min-size` bytes is bucketed by size. Files with a unique size cannot
   have a duplicate and are dropped without being opened — on a typical
   mixed directory this eliminates the overwhelming majority of files.
2. **Sampled partial hash**. Same-size survivors are hashed over three
   8 KiB windows (head, middle, tail, with offsets mixed in). At most
   24 KiB is read per file regardless of its size, so a folder of 4 GB
   videos that merely share a size costs almost nothing to reject.
   Files ≤ 24 KiB are fully covered by this stage, so their sampled hash
   *is* their full hash and they skip stage 3.
3. **Full SHA-256**. Only files identical in size *and* sampled hash are
   read end to end. Two files are reported as duplicates only when their
   full SHA-256 digests match, so sampled-hash collisions can never
   produce a false duplicate — they only cost one extra full read.

Stages 2 and 3 run in parallel on a rayon thread pool. Results are sorted
deterministically (wasted space descending), unreadable entries are
collected into the report's error list instead of aborting the scan, and
the report includes per-stage counters (`size_candidates`,
`partial_hashed`, `full_hashed`) so the filtering effect is observable.

### Library use

```rust
use std::path::PathBuf;
use dupefinder::{find_duplicates, ScanOptions};

let report = find_duplicates(&[PathBuf::from(".")], &ScanOptions::default());
for group in &report.groups {
    println!("{} copies of {} bytes", group.paths.len(), group.size);
}
```

## Benchmark note

Measured on the development VM (release build, December 2026) against a
deliberately unfavourable dataset: **2,200 files of exactly the same size**
(64 KiB each, 138 MiB total), of which 200 pairs were true duplicates.
Because every file shares a size, stage 1 filters nothing and all 2,200
files go through the sampled hash; only the 400 true duplicates reach the
full hash.

```text
run 1: 0.990s   Pipeline: 2200 size candidate(s) -> 2200 sampled -> 400 fully hashed
run 2: 1.103s   200 duplicate group(s), 400 file(s), 12.5 MiB wasted
run 3: 0.993s
```

On real-world directories, where most file sizes are unique, stage 1
removes nearly everything before a single byte is hashed, so scans are
dominated by directory walking rather than hashing. Treat the numbers
above as a sanity check of the pipeline counters, not a cross-machine
benchmark claim.

## Safety

- **Read-only by design.** There is no delete/move/rename code path in the
  crate — the CLI, the TUI, and the library only ever open files for
  reading. "Wasted bytes" is informational: it is the space you *could*
  reclaim by keeping one copy, if you choose to.
- **No false duplicates.** A group is reported only when full SHA-256
  digests match (for small files the sampled stage already covers every
  byte). Same size or same sampled windows alone are never enough.
- **Symlinks are not followed by default**, so a link is never reported as
  a duplicate of its target. Opt in with `--follow-symlinks`.
- **Unreadable files don't abort the scan**; they are listed in the
  report's errors section.
- Hard links to the same inode will be reported as duplicates of each
  other (they do have identical contents); removing one hard link frees no
  space until the last link is removed, so check before acting on the
  wasted-bytes figure for such groups.

## Development

```sh
cargo test            # unit + integration + doc tests
cargo build --release
```

## License

MIT — see [LICENSE](LICENSE). Copyright (c) 2026 Aarush Jain.

## Development

```sh
cargo test            # 30 tests
cargo build --release
cargo clippy --all-targets   # if clippy is installed
```

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). Bug reports with a minimal reproducing
input are very welcome.

## Changelog

See [CHANGELOG.md](CHANGELOG.md).

## Licence

MIT © 2026 Aarush Jain — see [LICENSE](LICENSE). Use it, fork it, ship it;
just keep the copyright notice.
