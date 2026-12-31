# Installing dupefinder

Find duplicate files fast — keep one copy, trash the rest (GUI, confirmed).

## One-liner (Linux/macOS)
```sh
curl -fsSL https://raw.githubusercontent.com/Aarush1137/dupefinder/main/install.sh | sh
```
## Windows
```powershell
iwr https://raw.githubusercontent.com/Aarush1137/dupefinder/main/install.ps1 | iex
```
## Cargo (any OS with Rust)
```sh
cargo install --git https://github.com/Aarush1137/dupefinder --locked
```
## From source
```sh
git clone https://github.com/Aarush1137/dupefinder && cd dupefinder && cargo build --release
```
Binary: `target/release/dupefinder`. Verify downloads against `SHA256SUMS` on the release page.
