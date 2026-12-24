//! What the advisor may call safe to delete, and what it may not read.

use std::fs;
use std::path::{Path, PathBuf};

use crate::scan::CREDENTIAL_PATHS;

/// Folders under home that apps and tools fill again on their own, safe as a whole.
const SAFE_FOLDERS: &[&str] = &[
    "Library/Developer/Xcode/DerivedData",
    "Library/Developer/CoreSimulator/Caches",
    ".npm",
    ".cargo/registry",
    ".gradle/caches",
    ".bun/install/cache",
    ".yarn/berry/cache",
    "go/pkg/mod",
];

/// Folders under home whose contents are safe, but which should stay in place themselves.
const SAFE_CONTENTS: &[&str] = &["Library/Caches", "Library/Logs", ".cache"];

/// Inside a safe folder, yet holding sign-ins or downloads too big to call disposable.
const NOT_SAFE: &[&str] = &[".cache/huggingface"];

/// Personal data the advisor has no reason to open, besides `CREDENTIAL_PATHS`.
const PRIVATE_PATHS: &[&str] = &[
    "Library/Mail",
    "Library/Messages",
    "Library/Cookies",
    "Library/Safari",
    "Library/Application Support/Google/Chrome",
    "Library/Application Support/Firefox",
    "Library/Application Support/BraveSoftware",
    "Library/Application Support/Microsoft Edge",
    "Library/Application Support/Arc",
    ".zsh_history",
    ".bash_history",
];

/// Whether `path` is a cache or log the app itself recognises as safe to delete.
pub(super) fn is_known_safe(path: &Path) -> bool {
    let Ok(home) = std::env::var("HOME") else {
        return false;
    };
    let home = Path::new(&home);
    // A linked parent can make a file elsewhere look like a cache, so check where it really sits.
    let resolved = path
        .parent()
        .and_then(|parent| fs::canonicalize(parent).ok())
        .zip(path.file_name())
        .map(|(parent, name)| parent.join(name));
    let real_home = fs::canonicalize(home).unwrap_or_else(|_| home.to_path_buf());
    matches_safe_rule(path, home)
        && resolved.is_none_or(|resolved| matches_safe_rule(&resolved, &real_home))
}

pub(super) fn matches_safe_rule(path: &Path, home: &Path) -> bool {
    // APFS ignores case by default.
    let path = lowercase(path);
    let Ok(rel) = path.strip_prefix(lowercase(home)) else {
        return false;
    };
    let under = |folder: &&str| rel.starts_with(folder.to_lowercase());
    if NOT_SAFE.iter().any(under) {
        return false;
    }
    SAFE_FOLDERS.iter().any(under)
        || SAFE_CONTENTS
            .iter()
            .any(|folder| under(folder) && rel != Path::new(&folder.to_lowercase()))
        || is_container_cache(rel)
}

/// Sandboxed apps keep their caches in `Library/Containers/<app>/Data/Library/Caches`.
fn is_container_cache(rel: &Path) -> bool {
    let Ok(rest) = rel.strip_prefix("library/containers") else {
        return false;
    };
    let mut parts = rest.components();
    parts.next().is_some() && parts.as_path().starts_with("data/library/caches")
}

fn lowercase(path: &Path) -> PathBuf {
    PathBuf::from(path.to_string_lossy().to_lowercase())
}

/// Settings for the Claude CLI that keep its file tools away from keys and personal data.
pub(super) fn claude_settings(home: &str) -> String {
    let mut deny: Vec<String> = CREDENTIAL_PATHS
        .iter()
        .chain(PRIVATE_PATHS)
        // A leading `//` marks an absolute path. `home` brings the second slash.
        .flat_map(|rel| {
            [
                format!("Read(/{home}/{rel})"),
                format!("Read(/{home}/{rel}/**)"),
            ]
        })
        .collect();
    deny.extend(["Read(//**/.env)".into(), "Read(//**/.env.*)".into()]);
    serde_json::json!({ "permissions": { "deny": deny } }).to_string()
}
