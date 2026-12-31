# FAQ

**Does dupefinder send data anywhere?** No — fully offline, no account/telemetry.

**Which OS?** Linux, macOS, Windows (terminal UI needs a modern terminal).

**Is there a GUI?** Yes — `dupefinder --gui` opens a desktop window (folder picker, Scan button with progress, results table with Keep/Delete per copy, JSON/CSV export). `.git`/`node_modules`/`target`/caches are excluded by default; press `F1` in the window for hotkeys. On Linux the file dialogs use xdg-desktop-portal. Build with `--no-default-features` if you only want the CLI/TUI.

**Can it delete duplicates for me?** In the GUI, yes — safely. Pick the **Keep** copy in each group (radio button or `K`), then **🗑 Delete** a single duplicate or **Delete all duplicates** (`Ctrl+Shift+D`). Both ask for confirmation and move files to the trash/recycle bin (recoverable); the kept copy can never be deleted. The CLI/TUI stay report-only.

**How do I update?** Re-run the installer or `cargo install --git https://github.com/Aarush1137/dupefinder --locked --force`.

**Found a bug?** Open an issue with OS, version (`dupefinder --version`), command and output.
