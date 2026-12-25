//! AI coding tool cache, old history, and protected state detection.

use std::collections::HashSet;
use std::fs::{self, Metadata};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use super::types::{
    DevEnv, DevGroup, DevItem, DevItemKind, DevSafety, DevScanConfig, ReclaimableSize,
};

const DAY_SECS: u64 = 86_400;

const CLAUDE_KNOWN_NAMES: &[&str] = &[
    "cache",
    "debug",
    "paste-cache",
    "projects",
    "file-history",
    "sessions",
    "session-env",
    "settings.json",
    "settings.local.json",
    ".credentials.json",
    "CLAUDE.md",
    "skills",
    "plugins",
    "agents",
    "plans",
    "ide",
    "backups",
    "chrome",
    "shell-snapshots",
    "state",
    "rm-guard",
    "spares",
];

const CODEX_KNOWN_NAMES: &[&str] = &[
    ".tmp",
    "tmp",
    "cache",
    "sessions",
    "archived_sessions",
    "memories",
    "skills",
    "sqlite",
    "shell_snapshots",
];

const T3_USERDATA_KNOWN_NAMES: &[&str] = &[
    "logs",
    "attachments",
    "browser-artifacts",
    "antigravity-tmp",
    "secrets",
    "clerk",
    "providers",
    "opencode-servers",
    "relay-clients",
    "server-browser",
];

const OPENCODE_DATA_KNOWN_NAMES: &[&str] = &[
    "log",
    "snapshot",
    "tool-output",
    "storage",
    "repos",
    "shell",
];

const PI_KNOWN_NAMES: &[&str] = &["sessions"];

pub(super) fn detect_ai_tools(env: &DevEnv, config: &DevScanConfig) -> Vec<DevItem> {
    let mut items = Vec::new();
    let mut detected_tools = Vec::new();

    let old_cutoff = env
        .now_secs
        .saturating_sub(config.old_session_days.saturating_mul(DAY_SECS));
    let log_cutoff = env.now_secs.saturating_sub(DAY_SECS);

    detect_claude(env, config, old_cutoff, &mut detected_tools, &mut items);
    detect_codex(env, config, old_cutoff, &mut detected_tools, &mut items);
    detect_t3(env, log_cutoff, &mut detected_tools, &mut items);
    detect_opencode(env, log_cutoff, &mut detected_tools, &mut items);
    detect_pi(env, config, old_cutoff, &mut detected_tools, &mut items);
    detect_cursor(env, &mut detected_tools, &mut items);
    detect_gemini(env, &mut detected_tools, &mut items);

    if !detected_tools.is_empty() {
        items.push(DevItem {
            id: "ai-tools:protected-credentials".into(),
            group: DevGroup::AiTools,
            kind: DevItemKind::AiToolKeep,
            title: "Sign-ins and settings".into(),
            subtitle: detected_tools.join(", "),
            explanation: "Protected sign-in tokens, settings, skills, and memories. Storage Saver never offers to remove these.".into(),
            path: None,
            safety: DevSafety::Keep,
            command: None,
            allocated_bytes: None,
            reclaimable: ReclaimableSize::NotApplicable,
            modified: None,
        });
    }

    items
}

fn detect_claude(
    env: &DevEnv,
    config: &DevScanConfig,
    old_cutoff: u64,
    detected_tools: &mut Vec<&'static str>,
    items: &mut Vec<DevItem>,
) {
    let default_dir = env.home.as_ref().map(|h| h.join(".claude"));
    let Some(claude_dir) = env.claude_config_dir.as_deref().or(default_dir.as_deref()) else {
        return;
    };
    if !is_real_dir(claude_dir) {
        return;
    }
    detected_tools.push("Claude");

    for (name, label) in [
        ("cache", "Claude cache"),
        ("debug", "Claude debug logs"),
        ("paste-cache", "Claude paste cache"),
    ] {
        push_dir_item(
            items,
            claude_dir.join(name),
            DevItemKind::AiToolCache,
            DevSafety::Safe,
            label,
            "Cache",
            "Rebuilt automatically when needed.",
        );
    }

    // Old per-project session transcripts and matching sibling directories (never memory or project dir).
    let projects_dir = claude_dir.join("projects");
    if is_real_dir(&projects_dir)
        && let Ok(projects) = fs::read_dir(&projects_dir)
    {
        for project in projects.flatten() {
            let proj_dir = project.path();
            if !is_real_dir(&proj_dir) {
                continue;
            }
            let Ok(entries) = fs::read_dir(&proj_dir) else {
                continue;
            };
            let mut old_stems = HashSet::new();
            let mut subdirs = Vec::new();
            let mut old_transcripts = Vec::new();

            for entry in entries.flatten() {
                let path = entry.path();
                let Ok(meta) = fs::symlink_metadata(&path) else {
                    continue;
                };
                let ft = meta.file_type();
                if ft.is_symlink() {
                    continue;
                }
                let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                if is_claude_memory_name(name) {
                    continue;
                }
                if ft.is_file() {
                    if path
                        .extension()
                        .and_then(|ext| ext.to_str())
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("jsonl"))
                        && let Some(mtime) = modified_secs(&meta)
                        && mtime < old_cutoff
                        && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
                    {
                        let stem = stem.to_owned();
                        old_stems.insert(stem.clone());
                        old_transcripts.push((path, stem, mtime));
                    }
                } else if ft.is_dir() {
                    let name = name.to_owned();
                    subdirs.push((path, name, modified_secs(&meta)));
                }
            }

            let subtitle = format!("Older than {} days", config.old_session_days);
            for (path, stem, mtime) in old_transcripts {
                push_guarded_item(
                    items,
                    path,
                    DevItemKind::AiToolHistory,
                    DevSafety::Review,
                    format!("Claude session: {stem}"),
                    subtitle.clone(),
                    "Old session transcript. Review before removing if you may want to resume or search it.",
                    Some(mtime),
                );
            }
            for (path, name, mtime) in subdirs {
                if old_stems.contains(&name) {
                    push_guarded_item(
                        items,
                        path,
                        DevItemKind::AiToolHistory,
                        DevSafety::Review,
                        format!("Claude session data: {name}"),
                        subtitle.clone(),
                        "Sibling data directory for an old Claude session transcript.",
                        mtime,
                    );
                }
            }
        }
    }

    push_old_entries(
        items,
        &claude_dir.join("file-history"),
        old_cutoff,
        config.old_session_days,
        "Claude file history",
        "Old file edit history snapshot from Claude Code.",
    );

    push_unknown_subdirs(items, claude_dir, "Claude", CLAUDE_KNOWN_NAMES);
}

fn detect_codex(
    env: &DevEnv,
    config: &DevScanConfig,
    old_cutoff: u64,
    detected_tools: &mut Vec<&'static str>,
    items: &mut Vec<DevItem>,
) {
    let default_dir = env.home.as_ref().map(|h| h.join(".codex"));
    let Some(codex_dir) = env.codex_home.as_deref().or(default_dir.as_deref()) else {
        return;
    };
    if !is_real_dir(codex_dir) {
        return;
    }
    detected_tools.push("Codex");

    for name in [".tmp", "tmp", "cache"] {
        push_dir_item(
            items,
            codex_dir.join(name),
            DevItemKind::AiToolCache,
            DevSafety::Safe,
            &format!("Codex {name}"),
            "Cache",
            "Rebuilt automatically when needed.",
        );
    }

    push_old_entries(
        items,
        &codex_dir.join("sessions"),
        old_cutoff,
        config.old_session_days,
        "Codex session",
        "Old Codex session history. Review before removing.",
    );
    push_old_entries(
        items,
        &codex_dir.join("archived_sessions"),
        old_cutoff,
        config.old_session_days,
        "Codex archived session",
        "Old archived Codex session history. Review before removing.",
    );

    push_sqlite_files(items, codex_dir, "Codex");
    push_unknown_subdirs(items, codex_dir, "Codex", CODEX_KNOWN_NAMES);
}

fn detect_t3(
    env: &DevEnv,
    log_cutoff: u64,
    detected_tools: &mut Vec<&'static str>,
    items: &mut Vec<DevItem>,
) {
    let Some(home) = env.home.as_deref() else {
        return;
    };
    let t3_dir = home.join(".t3");
    if !is_real_dir(&t3_dir) {
        return;
    }
    detected_tools.push("T3 Code");

    push_dir_item(
        items,
        t3_dir.join("caches"),
        DevItemKind::AiToolCache,
        DevSafety::Safe,
        "T3 Code caches",
        "Cache",
        "Rebuilt automatically when needed.",
    );

    let userdata = t3_dir.join("userdata");
    if !is_real_dir(&userdata) {
        return;
    }

    for (path, mtime) in rotated_logs(&userdata.join("logs"), log_cutoff) {
        let name = file_name_lossy(&path);
        push_guarded_item(
            items,
            path,
            DevItemKind::AiToolCache,
            DevSafety::Safe,
            format!("T3 Code log: {name}"),
            "Rotated log".into(),
            "Old rotated log file. The newest log is always kept.",
            Some(mtime),
        );
    }

    for (name, label, explanation) in [
        (
            "attachments",
            "T3 Code attachments",
            "Saved message attachments. Review before removing.",
        ),
        (
            "browser-artifacts",
            "T3 Code browser artifacts",
            "Saved browser recordings and screenshots. Review before removing.",
        ),
        (
            "antigravity-tmp",
            "T3 Code Antigravity temp",
            "Temporary Antigravity workspace files. Review before removing.",
        ),
    ] {
        push_dir_item(
            items,
            userdata.join(name),
            DevItemKind::AiToolHistory,
            DevSafety::Review,
            label,
            "Saved artifacts",
            explanation,
        );
    }

    push_sqlite_files(items, &userdata, "T3 Code");
    push_unknown_subdirs(items, &userdata, "T3 Code", T3_USERDATA_KNOWN_NAMES);
}

fn detect_opencode(
    env: &DevEnv,
    log_cutoff: u64,
    detected_tools: &mut Vec<&'static str>,
    items: &mut Vec<DevItem>,
) {
    let cache_dir = env
        .xdg_cache_home
        .as_ref()
        .map(|d| d.join("opencode"))
        .or_else(|| env.home.as_ref().map(|h| h.join(".cache").join("opencode")));
    let data_dir = env
        .xdg_data_home
        .as_ref()
        .map(|d| d.join("opencode"))
        .or_else(|| {
            env.home
                .as_ref()
                .map(|h| h.join(".local").join("share").join("opencode"))
        });

    let has_cache = cache_dir.as_deref().is_some_and(is_real_dir);
    let has_data = data_dir.as_deref().is_some_and(is_real_dir);
    if !has_cache && !has_data {
        return;
    }
    detected_tools.push("OpenCode");

    if let Some(cache_dir) = cache_dir.filter(|p| is_real_dir(p)) {
        push_dir_item(
            items,
            cache_dir,
            DevItemKind::AiToolCache,
            DevSafety::Safe,
            "OpenCode cache",
            "Cache",
            "Rebuilt automatically when needed.",
        );
    }

    if let Some(data_dir) = data_dir.filter(|p| is_real_dir(p)) {
        for (path, mtime) in rotated_logs(&data_dir.join("log"), log_cutoff) {
            let name = file_name_lossy(&path);
            push_guarded_item(
                items,
                path,
                DevItemKind::AiToolCache,
                DevSafety::Safe,
                format!("OpenCode log: {name}"),
                "Rotated log".into(),
                "Old rotated log file. The newest log is always kept.",
                Some(mtime),
            );
        }

        for (name, label, explanation) in [
            (
                "snapshot",
                "OpenCode snapshots",
                "Saved workspace snapshots. Review before removing.",
            ),
            (
                "tool-output",
                "OpenCode tool output",
                "Saved tool output logs. Review before removing.",
            ),
        ] {
            push_dir_item(
                items,
                data_dir.join(name),
                DevItemKind::AiToolHistory,
                DevSafety::Review,
                label,
                "Saved history",
                explanation,
            );
        }

        let db_path = data_dir.join("opencode.db");
        if is_real_file(&db_path) {
            push_keep_path_item(
                items,
                db_path,
                "OpenCode database".into(),
                "Protected database".into(),
                "Tool database kept protected so state and history are not lost.".into(),
            );
        }

        push_unknown_subdirs(items, &data_dir, "OpenCode", OPENCODE_DATA_KNOWN_NAMES);
    }
}

fn detect_pi(
    env: &DevEnv,
    config: &DevScanConfig,
    old_cutoff: u64,
    detected_tools: &mut Vec<&'static str>,
    items: &mut Vec<DevItem>,
) {
    let default_dir = env.home.as_ref().map(|h| h.join(".pi").join("agent"));
    let Some(pi_dir) = env.pi_dir.as_deref().or(default_dir.as_deref()) else {
        return;
    };
    if !is_real_dir(pi_dir) {
        return;
    }
    detected_tools.push("Pi");

    push_old_entries(
        items,
        &pi_dir.join("sessions"),
        old_cutoff,
        config.old_session_days,
        "Pi session",
        "Old Pi session history. Review before removing.",
    );
    push_unknown_subdirs(items, pi_dir, "Pi", PI_KNOWN_NAMES);
}

fn detect_cursor(env: &DevEnv, detected_tools: &mut Vec<&'static str>, items: &mut Vec<DevItem>) {
    let Some(home) = env.home.as_deref() else {
        return;
    };
    let cursor_dir = home.join(".cursor");
    if !is_real_dir(&cursor_dir) {
        return;
    }
    detected_tools.push("Cursor");

    push_dir_item(
        items,
        cursor_dir.join("chats"),
        DevItemKind::AiToolHistory,
        DevSafety::Review,
        "Cursor chats",
        "Saved history",
        "Saved Cursor chat history. Review before removing.",
    );
}

fn detect_gemini(env: &DevEnv, detected_tools: &mut Vec<&'static str>, items: &mut Vec<DevItem>) {
    let Some(home) = env.home.as_deref() else {
        return;
    };
    let gemini_dir = home.join(".gemini");
    if !is_real_dir(&gemini_dir) {
        return;
    }
    detected_tools.push("Gemini / Antigravity");

    push_dir_item(
        items,
        gemini_dir.join("tmp"),
        DevItemKind::AiToolCache,
        DevSafety::Safe,
        "Gemini temp files",
        "Cache",
        "Rebuilt automatically when needed.",
    );
    push_dir_item(
        items,
        gemini_dir.join("antigravity-ide").join("conversations"),
        DevItemKind::AiToolHistory,
        DevSafety::Review,
        "Antigravity conversations",
        "Saved history",
        "Saved Antigravity conversation history. Review before removing.",
    );
    push_dir_item(
        items,
        gemini_dir
            .join("antigravity-ide")
            .join("browser_recordings"),
        DevItemKind::AiToolHistory,
        DevSafety::Review,
        "Antigravity browser recordings",
        "Saved artifacts",
        "Saved Antigravity browser recordings. Review before removing.",
    );
}

fn rotated_logs(dir: &Path, log_cutoff: u64) -> Vec<(PathBuf, u64)> {
    if !is_real_dir(dir) {
        return Vec::new();
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files = Vec::new();
    let mut newest: Option<u64> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.file_type().is_file() {
            continue;
        }
        let Some(mtime) = modified_secs(&meta) else {
            continue;
        };
        newest = Some(newest.map_or(mtime, |n| n.max(mtime)));
        files.push((path, mtime));
    }
    let Some(newest) = newest else {
        return Vec::new();
    };
    files
        .into_iter()
        .filter(|(_, mtime)| *mtime < log_cutoff && *mtime < newest)
        .collect()
}

fn push_old_entries(
    items: &mut Vec<DevItem>,
    dir: &Path,
    old_cutoff: u64,
    old_session_days: u64,
    title_prefix: &str,
    explanation: &str,
) {
    if !is_real_dir(dir) {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let subtitle = format!("Older than {old_session_days} days");
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        let ft = meta.file_type();
        if ft.is_symlink() || !(ft.is_file() || ft.is_dir()) {
            continue;
        }
        let Some(mtime) = modified_secs(&meta) else {
            continue;
        };
        if mtime >= old_cutoff {
            continue;
        }
        let name = file_name_lossy(&path);
        push_guarded_item(
            items,
            path,
            DevItemKind::AiToolHistory,
            DevSafety::Review,
            format!("{title_prefix}: {name}"),
            subtitle.clone(),
            explanation,
            Some(mtime),
        );
    }
}

fn push_sqlite_files(items: &mut Vec<DevItem>, dir: &Path, tool_label: &str) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.file_type().is_file() {
            continue;
        }
        if !path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("sqlite"))
        {
            continue;
        }
        let name = file_name_lossy(&path);
        push_keep_path_item(
            items,
            path,
            format!("{tool_label}: {name}"),
            "Protected database".into(),
            "Tool database kept protected so state and history are not lost.".into(),
        );
    }
}

fn push_unknown_subdirs(
    items: &mut Vec<DevItem>,
    dir: &Path,
    tool_label: &str,
    known_names: &[&str],
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if known_names.contains(&name) {
            continue;
        }
        let title = format!("{tool_label}: {name}");
        push_keep_path_item(
            items,
            path,
            title,
            "Unrecognized folder".into(),
            "Unrecognized folder kept protected so unfamiliar tool data is never removed.".into(),
        );
    }
}

fn push_dir_item(
    items: &mut Vec<DevItem>,
    path: PathBuf,
    kind: DevItemKind,
    safety: DevSafety,
    title: &str,
    subtitle: &str,
    explanation: &str,
) {
    let Ok(meta) = fs::symlink_metadata(&path) else {
        return;
    };
    if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
        return;
    }
    let modified = modified_secs(&meta);
    push_guarded_item(
        items,
        path,
        kind,
        safety,
        title.to_owned(),
        subtitle.to_owned(),
        explanation,
        modified,
    );
}

#[allow(clippy::too_many_arguments)]
fn push_guarded_item(
    items: &mut Vec<DevItem>,
    path: PathBuf,
    kind: DevItemKind,
    safety: DevSafety,
    title: String,
    subtitle: String,
    explanation: &str,
    modified: Option<u64>,
) {
    if matches!(safety, DevSafety::Safe | DevSafety::Review)
        && crate::scan::is_protected_path(&path)
    {
        return;
    }
    let path_str = path.to_string_lossy().into_owned();
    items.push(DevItem {
        id: path_str.clone(),
        group: DevGroup::AiTools,
        kind,
        title,
        subtitle,
        explanation: explanation.to_owned(),
        path: Some(path_str),
        safety,
        command: None,
        allocated_bytes: None,
        reclaimable: ReclaimableSize::Measuring,
        modified,
    });
}

fn push_keep_path_item(
    items: &mut Vec<DevItem>,
    path: PathBuf,
    title: String,
    subtitle: String,
    explanation: String,
) {
    let modified = fs::symlink_metadata(&path)
        .ok()
        .and_then(|m| modified_secs(&m));
    let path_str = path.to_string_lossy().into_owned();
    items.push(DevItem {
        id: path_str.clone(),
        group: DevGroup::AiTools,
        kind: DevItemKind::AiToolKeep,
        title,
        subtitle,
        explanation,
        path: Some(path_str),
        safety: DevSafety::Keep,
        command: None,
        allocated_bytes: None,
        reclaimable: ReclaimableSize::NotApplicable,
        modified,
    });
}

fn is_claude_memory_name(name: &str) -> bool {
    name.eq_ignore_ascii_case("memory") || name.eq_ignore_ascii_case("MEMORY.md")
}

fn file_name_lossy(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn is_real_dir(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .is_ok_and(|meta| !meta.file_type().is_symlink() && meta.file_type().is_dir())
}

fn is_real_file(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .is_ok_and(|meta| !meta.file_type().is_symlink() && meta.file_type().is_file())
}

fn modified_secs(meta: &Metadata) -> Option<u64> {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_env(home: PathBuf, now_secs: u64) -> DevEnv {
        DevEnv {
            home: Some(home),
            temp_dir: None,
            shared_tmp: None,
            claude_config_dir: None,
            claude_tmp_dir: None,
            codex_home: None,
            pi_dir: None,
            xdg_cache_home: None,
            xdg_data_home: None,
            local_app_data: None,
            uid: None,
            now_secs,
        }
    }

    fn make_temp_root(label: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "storage-saver-ai-tools-test-{label}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn claude_rules_protect_memory_and_emit_summary() {
        let root = make_temp_root("claude");
        let claude = root.join(".claude");
        let proj = claude.join("projects").join("-Users-alice-demo");
        fs::create_dir_all(claude.join("cache")).unwrap();
        fs::create_dir_all(claude.join("debug")).unwrap();
        fs::create_dir_all(claude.join("paste-cache")).unwrap();
        fs::create_dir_all(claude.join("custom-plugin-data")).unwrap();
        fs::create_dir_all(claude.join("file-history")).unwrap();
        fs::create_dir_all(proj.join("memory")).unwrap();
        fs::create_dir_all(proj.join("old-sess")).unwrap();
        fs::write(proj.join("old-sess.jsonl"), b"{}").unwrap();
        fs::write(proj.join("MEMORY.md"), b"mem").unwrap();
        fs::write(claude.join("file-history").join("fh1"), b"snap").unwrap();

        let now = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let env = test_env(root.clone(), now + 40 * DAY_SECS);
        let items = detect_ai_tools(&env, &DevScanConfig::default());

        let has_path = |p: &Path| {
            let s = p.to_string_lossy();
            items.iter().any(|i| i.path.as_deref() == Some(s.as_ref()))
        };

        assert!(has_path(&claude.join("cache")));
        assert!(has_path(&claude.join("debug")));
        assert!(has_path(&claude.join("paste-cache")));
        assert!(has_path(&proj.join("old-sess.jsonl")));
        assert!(has_path(&proj.join("old-sess")));
        assert!(has_path(&claude.join("file-history").join("fh1")));

        // Never offer memory, MEMORY.md, or the project directory itself.
        assert!(!has_path(&proj.join("memory")));
        assert!(!has_path(&proj.join("MEMORY.md")));
        assert!(!has_path(&proj));

        let unknown = items
            .iter()
            .find(|i| {
                i.path.as_deref()
                    == Some(claude.join("custom-plugin-data").to_string_lossy().as_ref())
            })
            .unwrap();
        assert_eq!(unknown.safety, DevSafety::Keep);
        assert_eq!(unknown.reclaimable, ReclaimableSize::NotApplicable);

        let summary = items
            .iter()
            .find(|i| i.id == "ai-tools:protected-credentials")
            .unwrap();
        assert_eq!(summary.safety, DevSafety::Keep);
        assert_eq!(summary.subtitle, "Claude");
        assert_eq!(summary.path, None);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rotated_logs_never_offer_newest_file() {
        let root = make_temp_root("logs");
        let logs = root.join(".t3").join("userdata").join("logs");
        fs::create_dir_all(&logs).unwrap();
        let old_log = logs.join("old.log");
        let new_log = logs.join("current.log");
        fs::write(&old_log, b"old").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(1100));
        fs::write(&new_log, b"new").unwrap();

        let now = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let old_mtime = modified_secs(&fs::symlink_metadata(&old_log).unwrap()).unwrap();
        let new_mtime = modified_secs(&fs::symlink_metadata(&new_log).unwrap()).unwrap();
        assert!(old_mtime < new_mtime);

        let env = test_env(root.clone(), now + 2 * DAY_SECS);
        let items = detect_ai_tools(&env, &DevScanConfig::default());

        assert!(
            items
                .iter()
                .any(|i| i.path.as_deref() == Some(old_log.to_string_lossy().as_ref()))
        );
        assert!(
            !items
                .iter()
                .any(|i| i.path.as_deref() == Some(new_log.to_string_lossy().as_ref()))
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn codex_sqlite_keeps_db_and_skips_wal_shm_duplicates() {
        let root = make_temp_root("codex");
        let codex = root.join(".codex");
        fs::create_dir_all(codex.join("cache")).unwrap();
        fs::create_dir_all(codex.join("mystery")).unwrap();
        fs::write(codex.join("state.sqlite"), b"db").unwrap();
        fs::write(codex.join("state.sqlite-wal"), b"wal").unwrap();
        fs::write(codex.join("state.sqlite-shm"), b"shm").unwrap();

        let now = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let env = test_env(root.clone(), now);
        let items = detect_ai_tools(&env, &DevScanConfig::default());

        assert!(
            items
                .iter()
                .any(|i| i.title == "Codex: state.sqlite" && i.safety == DevSafety::Keep)
        );
        assert!(!items.iter().any(|i| i.title.contains("state.sqlite-wal")));
        assert!(!items.iter().any(|i| i.title.contains("state.sqlite-shm")));
        assert!(
            items
                .iter()
                .any(|i| i.title == "Codex: mystery" && i.safety == DevSafety::Keep)
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn opencode_pi_cursor_and_gemini_detection() {
        let root = make_temp_root("multi");
        let xdg_cache = root.join("xdg-cache");
        let xdg_data = root.join("xdg-data");
        fs::create_dir_all(xdg_cache.join("opencode")).unwrap();
        fs::create_dir_all(xdg_data.join("opencode/snapshot")).unwrap();
        fs::create_dir_all(xdg_data.join("opencode/tool-output")).unwrap();
        fs::create_dir_all(xdg_data.join("opencode/weird")).unwrap();
        fs::write(xdg_data.join("opencode/opencode.db"), b"db").unwrap();

        fs::create_dir_all(root.join(".pi/agent/sessions/s1")).unwrap();
        fs::create_dir_all(root.join(".pi/agent/extra")).unwrap();
        fs::create_dir_all(root.join(".cursor/chats")).unwrap();
        fs::create_dir_all(root.join(".gemini/tmp")).unwrap();
        fs::create_dir_all(root.join(".gemini/antigravity-ide/conversations")).unwrap();
        fs::create_dir_all(root.join(".gemini/antigravity-ide/browser_recordings")).unwrap();

        let now = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let mut env = test_env(root.clone(), now + 45 * DAY_SECS);
        env.xdg_cache_home = Some(xdg_cache);
        env.xdg_data_home = Some(xdg_data);

        let items = detect_ai_tools(&env, &DevScanConfig::default());

        assert!(
            items
                .iter()
                .any(|i| i.title == "OpenCode cache" && i.safety == DevSafety::Safe)
        );
        assert!(
            items
                .iter()
                .any(|i| i.title == "OpenCode snapshots" && i.safety == DevSafety::Review)
        );
        assert!(
            items
                .iter()
                .any(|i| i.title == "OpenCode tool output" && i.safety == DevSafety::Review)
        );
        assert!(
            items
                .iter()
                .any(|i| i.title == "OpenCode database" && i.safety == DevSafety::Keep)
        );
        assert!(
            items
                .iter()
                .any(|i| i.title == "OpenCode: weird" && i.safety == DevSafety::Keep)
        );
        assert!(
            items
                .iter()
                .any(|i| i.title == "Pi session: s1" && i.safety == DevSafety::Review)
        );
        assert!(
            items
                .iter()
                .any(|i| i.title == "Pi: extra" && i.safety == DevSafety::Keep)
        );
        assert!(
            items
                .iter()
                .any(|i| i.title == "Cursor chats" && i.safety == DevSafety::Review)
        );
        assert!(
            items
                .iter()
                .any(|i| i.title == "Gemini temp files" && i.safety == DevSafety::Safe)
        );
        assert!(
            items
                .iter()
                .any(|i| i.title == "Antigravity conversations" && i.safety == DevSafety::Review)
        );
        assert!(
            items
                .iter()
                .any(|i| i.title == "Antigravity browser recordings"
                    && i.safety == DevSafety::Review)
        );

        let summary = items
            .iter()
            .find(|i| i.id == "ai-tools:protected-credentials")
            .unwrap();
        assert_eq!(
            summary.subtitle,
            "OpenCode, Pi, Cursor, Gemini / Antigravity"
        );

        let _ = fs::remove_dir_all(&root);
    }
}
