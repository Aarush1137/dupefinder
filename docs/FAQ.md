# FAQ

**Does dupefinder send data anywhere?** No — fully offline, no account/telemetry.

**Which OS?** Linux, macOS, Windows (terminal UI needs a modern terminal).

**Is there a GUI?** Yes — `dupefinder --gui` opens a desktop window (folder picker, Scan button with progress, results table, JSON/CSV export). On Linux the file dialogs use xdg-desktop-portal. Build with `--no-default-features` if you only want the CLI/TUI.

**Can it delete duplicates for me?** No, by design — dupefinder is report-only in the CLI, TUI and GUI alike. It shows you the groups and wasted space; removing copies is your call.

**How do I update?** Re-run the installer or `cargo install --git https://github.com/Aarush1137/dupefinder --locked --force`.

**Found a bug?** Open an issue with OS, version (`dupefinder --version`), command and output.
