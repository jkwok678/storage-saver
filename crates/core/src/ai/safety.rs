//! What the advisor may call safe to delete, and what it may not read.

use std::fs;
use std::path::Path;

use crate::platform::{self, PRIVATE_PATHS, lowercase};
use crate::scan::credential_paths;

/// Developer caches under home on any system, safe as a whole.
const SAFE_FOLDERS: &[&str] = &[
    ".npm",
    ".cargo/registry",
    ".gradle/caches",
    ".bun/install/cache",
    ".yarn/berry/cache",
    "go/pkg/mod",
];

/// Safe inside, but the folder itself should stay in place.
const SAFE_CONTENTS: &[&str] = &[".cache"];

/// Inside a safe folder, yet holding sign-ins or downloads too big to call disposable.
const NOT_SAFE: &[&str] = &[".cache/huggingface"];

/// Shell histories often hold pasted passwords and tokens.
const HISTORIES: &[&str] = &[".zsh_history", ".bash_history"];

/// AI tool chat histories, transcripts, and live databases the advisor must not open.
const AI_PRIVATE_PATHS: &[&str] = &[
    ".claude/projects",
    ".claude/file-history",
    ".claude/history.jsonl",
    ".codex/sessions",
    ".codex/archived_sessions",
    ".cursor/chats",
    ".cursor/projects",
    ".gemini/antigravity-ide/conversations",
    ".gemini/antigravity-ide/brain",
    ".t3/userdata",
    ".local/share/opencode",
    ".pi/agent",
];

/// Whether `path` is a cache or log the app itself recognises as safe to delete.
pub(super) fn is_known_safe(path: &Path) -> bool {
    let Some(home) = platform::home_dir() else {
        return false;
    };
    // A linked parent can make a file elsewhere look like a cache, so check where it really sits.
    let resolved = path
        .parent()
        .and_then(|parent| fs::canonicalize(parent).ok())
        .zip(path.file_name())
        .map(|(parent, name)| parent.join(name));
    let real_home = fs::canonicalize(&home).unwrap_or_else(|_| home.clone());
    matches_safe_rule(path, &home)
        && resolved.is_none_or(|resolved| matches_safe_rule(&resolved, &real_home))
}

pub(super) fn matches_safe_rule(path: &Path, home: &Path) -> bool {
    // macOS and Windows both ignore case by default.
    let path = lowercase(path);
    let Ok(rel) = path.strip_prefix(lowercase(home)) else {
        return false;
    };
    let under = |folder: &&str| rel.starts_with(folder.to_lowercase());
    if NOT_SAFE.iter().any(under) {
        return false;
    }
    SAFE_FOLDERS.iter().chain(platform::SAFE_FOLDERS).any(under)
        || SAFE_CONTENTS
            .iter()
            .chain(platform::SAFE_CONTENTS)
            .any(|folder| under(folder) && rel != Path::new(&folder.to_lowercase()))
        || is_container_cache(rel)
}

/// Sandboxed Mac apps keep their caches in `Library/Containers/<app>/Data/Library/Caches`.
fn is_container_cache(rel: &Path) -> bool {
    let Ok(rest) = rel.strip_prefix("library/containers") else {
        return false;
    };
    let mut parts = rest.components();
    parts.next().is_some() && parts.as_path().starts_with("data/library/caches")
}

/// Everything under home the advisor's file tools must stay out of.
fn unreadable_paths() -> impl Iterator<Item = &'static str> {
    credential_paths()
        .chain(PRIVATE_PATHS.iter().copied())
        .chain(HISTORIES.iter().copied())
        .chain(AI_PRIVATE_PATHS.iter().copied())
}

/// Config for the Cursor CLI with the same limits. It has no switch to leave out MCP servers, so
/// their tools are refused instead, along with anything that writes, runs, or goes online.
pub(super) fn cursor_config(home: &str) -> String {
    let home = home.replace('\\', "/");
    let mut deny: Vec<String> = unreadable_paths()
        .flat_map(|rel| {
            [
                format!("Read({home}/{rel})"),
                format!("Read({home}/{rel}/**)"),
            ]
        })
        .collect();
    deny.extend(
        [
            "Read(**/.env)",
            "Read(**/.env.*)",
            "Read(**/ccd-ssh.*/**)",
            "Read(**/ssh-*/**)",
            "Read(**/cc-socks/**)",
            "Read(**/storage-saver-*)",
            "Read(**/storage-saver-*/**)",
            "Read(**/*.pem)",
            "Read(**/*.key)",
            "Mcp(*:*)",
            "Shell(*)",
            "Write(**)",
            "WebFetch(*)",
        ]
        .map(String::from),
    );
    serde_json::json!({
        "version": 1,
        "editor": { "vimMode": false },
        "permissions": { "allow": [], "deny": deny },
    })
    .to_string()
}

/// Settings for the Claude CLI that keep its file tools away from keys and personal data.
pub(super) fn claude_settings() -> String {
    let mut deny: Vec<String> = unreadable_paths()
        // `~/` is the home folder on every system.
        .flat_map(|rel| [format!("Read(~/{rel})"), format!("Read(~/{rel}/**)")])
        .collect();
    deny.extend(
        [
            "Read(//**/.env)",
            "Read(//**/.env.*)",
            "Read(//**/ccd-ssh.*/**)",
            "Read(//**/ssh-*/**)",
            "Read(//**/cc-socks/**)",
            "Read(//**/storage-saver-*)",
            "Read(//**/storage-saver-*/**)",
            "Read(//**/*.pem)",
            "Read(//**/*.key)",
        ]
        .map(String::from),
    );
    serde_json::json!({ "permissions": { "deny": deny } }).to_string()
}
