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

The interface is in `crates/app`; scanning, the Trash and the AI code are in `crates/core`; the read-only CLI is in `crates/cli`.

The app takes its light or dark look and its date and number formats from the system. The first time the
AI Advisor opens, it takes over the panel width and models chosen in the earlier Tauri app.

## Read-only CLI for coding agents

`storage-saver` (`crates/cli`) exposes the same classification and safety verdicts without ever deleting files:

```sh
cargo run -p storage-saver-cli -- scan --json
cargo run -p storage-saver-cli -- explain ~/.claude/cache --json
```

See [docs/agent-cli.md](docs/agent-cli.md) for filtering options, the JSON field reference, and a copy-pasteable `AGENTS.md` snippet.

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

## Updates

An installed release looks for a newer one when it starts, unless that is turned off in Settings, and
installs it when the user asks. It reads `latest.json` from the latest GitHub release and only accepts
downloads signed with the project's update key. Other builds have no key and never update themselves.

Releases are for macOS on Apple silicon and Windows x64.

### Once, before the first release

Make the update key, with a password:

```sh
cargo packager signer generate --path ~/storage-saver-update-key
cp ~/storage-saver-update-key.pub crates/app/packaging/update-key.pub   # commit this one
gh secret set UPDATE_PRIVATE_KEY < ~/storage-saver-update-key
gh secret set UPDATE_PRIVATE_KEY_PASSWORD
```

Keep the private key and its password somewhere safe, and out of the repository. Without them,
installed copies can never be updated again.

To sign and notarize the macOS app, also set the secrets `APPLE_SIGNING_IDENTITY`, `APPLE_CERTIFICATE`
(the `.p12` in Base64), `APPLE_CERTIFICATE_PASSWORD`, `APPLE_ID`, `APPLE_PASSWORD` (an app-specific
password) and `APPLE_TEAM_ID`.

### Each release

1. Raise the version in `crates/app/Cargo.toml`, run `cargo check` to update `Cargo.lock`, and merge that.
2. Tag it: `git tag v0.2.0 && git push origin v0.2.0`.
3. `.github/workflows/release.yml` tests, builds and signs it, and makes a draft release.
4. Try the packages from the draft, edit its notes, and publish it. Installed copies now find it.

## Code quality

CI (`.github/workflows/ci.yml`) runs these on macOS and Windows, then builds the packages:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```
