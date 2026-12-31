# Changelog

## 0.3.0 — 2026-12-31

- Desktop GUI (`dupefinder --gui`, eframe/egui + rfd native dialogs, default
  `gui` feature): folder/file picker, min-size/exclude/threads/symlink
  options, worker-thread scan with live progress + Stop, summary cards
  (groups/files/wasted space), sortable/filterable results table with
  Copy/Reveal per path, JSON/CSV/text export via save dialog, dark/light
  toggle. Report-only like the CLI/TUI — no delete action. CLI behaviour
  unchanged (`--gui` is opt-in; `--no-default-features` builds CLI/TUI only).
- Engine: `find_duplicates_with_progress` with per-stage progress and
  cooperative cancellation (`ScanReport::cancelled`, also in text/JSON
  reports); `find_duplicates` unchanged.
- Docs: animated demo SVG and labelled GUI mockup SVG in README and the
  GitHub Pages site. MSRV is now 1.76 (eframe/egui).

## 0.2.0 — 2026-12-31

- Mainstream packaging: install.sh/install.ps1, Homebrew/Scoop/AUR/Nix/deb metadata, cargo-dist config, docs/INSTALL + FAQ, issue/PR templates, SECURITY + CODE_OF_CONDUCT.

## 0.1.0 — 2026-12-31

- Initial release: CLI + ratatui TUI, JSON output, 30 tests.
