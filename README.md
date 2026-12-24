# Storage Saver

Desktop disk usage analyzer and cleanup assistant for macOS and Windows, built in Rust with
[GPUI Kit](https://gpui-kit.com).

- **Browse**: folder-by-folder size table with sorting and live directory measurements, for the boot disk and any other local drive.
- **Disk Map**: interactive sunburst chart of nested folders and free space.
- **Largest Files**: streaming scan of the largest files. On macOS it covers the drive you are viewing, or every drive from This Mac; on Windows it covers every fixed drive.
- **AI Advisor**: read-only cleanup recommendations powered by your local Claude Code or Cursor CLI subscription, with safe move-to-Trash / Recycle Bin actions.

## Platforms

Storage Saver runs on macOS and Windows 10/11 (x64).

Building on Windows needs the Visual Studio Build Tools with the "Desktop development with C++"
workload. On macOS the Command Line Tools are enough; full Xcode is not needed.
`rust-toolchain.toml` pins the Rust version because GPUI needs a recent one.

## Running

```sh
cargo run              # opens the boot disk (macOS) or This PC (Windows)
cargo run -- ~/Code    # opens a folder
```

The interface is in `crates/app`; scanning, the Trash and the AI code are in `crates/core`.

The app takes its light or dark look and its date and number formats from the system. The first time the
AI Advisor opens, it takes over the panel width and models chosen in the earlier Tauri app.

## Packaging

[cargo-packager](https://github.com/crabnebula-dev/cargo-packager) makes the macOS `.app` and `.dmg` and
the Windows installer. Its settings are in `crates/app/Cargo.toml`, which also gives the version.

```sh
cargo install --locked --version 0.11.8 cargo-packager
cargo build --release --locked -p storage-saver-gpui
cargo packager --release -p storage-saver-gpui --formats app,dmg   # macOS
cargo packager --release -p storage-saver-gpui --formats nsis      # Windows
```

The packages are written to `target/release/native`. On macOS, `CI=true` skips the Finder step that
arranges the `.dmg` window. The `.app` needs macOS 12 or later and is only signed ad hoc, and the
Windows installer is unsigned and per user, so both systems warn when a downloaded copy is first opened.

## Code quality

CI (`.github/workflows/ci.yml`) runs these on macOS and Windows, then builds the packages:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```
