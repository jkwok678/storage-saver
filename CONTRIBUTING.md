# Contributing

Storage Saver is a Rust workspace. The desktop app, the shared engine, and the read-only CLI live
in this repository.

## Setup

1. Install [Rust](https://rustup.rs). `rust-toolchain.toml` selects the pinned toolchain, including
   `clippy` and `rustfmt`.
2. On Windows, install the Visual Studio Build Tools with the "Desktop development with C++"
   workload. On macOS, the Command Line Tools are enough.
3. Clone [jkwok678/storage-saver-for-developers](https://github.com/jkwok678/storage-saver-for-developers)
   and run the app:

```sh
cargo run
```

## Layout

| Path | Role |
|---|---|
| `crates/app` | GPUI desktop app: Browse, Disk Map, Largest Files, Developer, Settings, AI Advisor |
| `crates/core` | Disk scanning, Trash / Recycle Bin, developer cleanup, Docker, AI advisor |
| `crates/cli` | Read-only `storage-saver` CLI (`scan`, `explain`) |
| `docs/agent-cli.md` | CLI flags and JSON fields |
| `.github/workflows` | CI and the tag-driven release |

`crates/core` must stay UI-free. Calls that touch the disk or run a CLI block until they finish, so
the app runs them off the UI thread.

## Checks

Run the same commands CI uses:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

Useful narrower runs:

```sh
cargo test -p storage-saver-core
cargo test -p storage-saver-cli
cargo test -p storage-saver-gpui
cargo run -p storage-saver-cli -- scan --json
```

## Safety rules

- The CLI never deletes, trashes, or moves files.
- The app moves items to the Trash or Recycle Bin. It does not permanently delete them.
- Do not weaken path protection, in-use checks, or safety verdicts to make a cleanup succeed.
- Do not commit the update private key, its password, or any other secret.

## Changes

Open a pull request against `main`. Keep the diff focused, and include tests when behaviour
changes. CI must pass on macOS and Windows.

Releases are cut from a `v*` tag after the version in `crates/app/Cargo.toml` is raised. The
README has the release steps.
