# Storage Saver

Desktop disk usage analyzer and cleanup assistant for developers. The GitHub repository is
`jkwok678/storage-saver-for-developers`.

## Layout

- `crates/app`: GPUI desktop app
- `crates/core`: scanning, Trash, developer cleanup, Docker, AI advisor
- `crates/cli`: read-only `storage-saver` CLI
- `docs/agent-cli.md`: CLI flags and JSON fields

## Checks

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

## Disk cleanup inspection

The CLI never deletes files. Before recommending cleanup for developer caches, scratch folders,
build artifacts, or Git worktrees:

1. Run `storage-saver explain "<path>" --json` for a specific path, or
   `storage-saver scan --json [--kind ...] [--tool ...]` for a broader survey.
2. Summarize the findings using `verdict`, `kind`, `owner`, `in_use`, `allocated_bytes`,
   `rebuildable_bytes`, `original_file_count`, `reasons`, `safe_parts`, and `command`.
3. Never upgrade a safety verdict (for example, do not treat `review`, `command`, `in_use`, or
   `keep` as `safe`).
4. Never delete files yourself. Do not run `rm`, `rmdir`, `trash`, `git clean -fd`, or
   `git worktree remove --force`.
5. Direct the user to review and delete approved items in the Storage Saver desktop app, or show
   the exact safe, non-`--force` command from `command` for the user to run themselves.

From a checkout, build the CLI with `cargo run -p storage-saver-cli -- …`.

## Safety

- Do not weaken path protection, in-use checks, or Trash guards.
- Do not commit secrets, including the update private key.
- Keep `crates/core` independent of the UI.
