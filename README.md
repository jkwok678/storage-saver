# Storage Saver

Desktop disk usage analyzer and cleanup assistant for macOS and Windows, built with Tauri, React, and TypeScript.

- **Browse**: folder-by-folder size table with sorting and live directory measurements, for the boot disk and any other local drive.
- **Disk Map**: interactive sunburst chart of nested folders and free space.
- **Largest Files**: streaming scan of the largest files. On macOS it covers the drive you are viewing, or every drive from This Mac; on Windows it covers every fixed drive.
- **AI Advisor**: read-only cleanup recommendations powered by your local Claude Code or Cursor CLI subscription, with safe move-to-Trash / Recycle Bin actions.

## Platforms

Storage Saver runs on macOS and Windows 10/11 (x64).

| Platform | Build                                | Output                          |
| -------- | ------------------------------------ | ------------------------------- |
| macOS    | `pnpm tauri build --bundles app,dmg` | `.app` and `.dmg`               |
| Windows  | `pnpm tauri build --bundles nsis`    | per-user `-setup.exe` installer |

Building on Windows needs the Visual Studio Build Tools with the "Desktop development with C++"
workload and the Rust MSVC toolchain. The installer bootstraps WebView2 if it is missing.

## Native UI preview

`crates/app` is a native UI built with [GPUI Kit](https://gpui-kit.com), meant to replace the Tauri
app. It has every view the Tauri app has. The scanning and AI code both apps use is in `crates/core`.
It takes its light or dark look and its date and number formats from the system, and the first time the
AI Advisor opens, it takes over the panel width and models chosen in the Tauri app.

```sh
cargo run -p storage-saver-gpui              # opens the boot disk (macOS) or This PC (Windows)
cargo run -p storage-saver-gpui -- ~/Code    # opens a folder
```

`rust-toolchain.toml` pins the Rust version because GPUI needs a recent one. Full Xcode is not needed.

### Packaging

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

## Dependency policy

`pnpm-workspace.yaml` sets `minimumReleaseAge` so pnpm only installs versions published at least
5 days ago. If a fresh release is genuinely needed, add it to `minimumReleaseAgeExclude`.

## Code quality

Run `pnpm check` before pushing; CI (`.github/workflows/ci.yml`) runs the same checks.

| Command                       | What it runs                                                  |
| ----------------------------- | ------------------------------------------------------------- |
| `pnpm typecheck`              | `tsc --noEmit`                                                |
| `pnpm lint` / `pnpm lint:fix` | Biome lint + format + import sorting                          |
| `pnpm test` / `pnpm test:coverage` | Vitest unit and component tests |
| `pnpm fallow` | Fallow unused code/deps, duplication, and complexity (run `test:coverage` first) |
| `pnpm check:rust`             | `cargo fmt --check`, `cargo clippy -D warnings`, `cargo test` |
| `pnpm check`                  | All of the above                                              |
