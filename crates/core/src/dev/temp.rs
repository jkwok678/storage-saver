//! Temporary file and Claude Code temp session detection.

use std::collections::HashSet;
use std::fs::{self, Metadata};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant, UNIX_EPOCH};

use super::trash::active_claude_sessions;
use super::types::{
    DevEnv, DevGroup, DevItem, DevItemKind, DevSafety, DevScanConfig, ReclaimableSize,
};
use crate::platform;

const DAY_SECS: u64 = 86_400;
const SESSION_MAX_DEPTH: usize = 6;
const SESSION_MAX_ENTRIES: usize = 20_000;
const MAX_GIT_STATUS_CHECKS: usize = 3;
const GIT_STATUS_TIMEOUT: Duration = Duration::from_millis(1500);
const GIT_FILE_READ_LIMIT: u64 = 4096;

const SKIP_EXACT: &[&str] = &[
    "audiocomponentregistrar",
    "audioconverterservice",
    "csexattrcryptoservice",
    "crashhandlerservice",
    "reportcrashservice",
    "sandboxhelper",
    "statuskitagent",
    "diagnostics",
    ".addressbooklocks",
    ".links",
    "cc-socks",
];

const SKIP_PREFIXES: &[&str] = &[
    "com.apple.",
    "temporarydirectory.",
    "ccd-ssh.",
    "ssh-",
    "claude-mcp-browser-bridge-",
    "launch-",
    ".com.google.chrome.",
    ".org.chromium.",
];

const SKIP_SUFFIXES: &[&str] = &[".sock", ".lock", ".pid"];

const REGENERABLE_CACHE_PREFIXES: &[&str] = &[
    "v8-compile-cache-",
    "tsx-",
    "esbuild-",
    "turbo-",
    "metro-cache",
    "pytest-of-",
];

pub(super) fn detect_temp(env: &DevEnv, config: &DevScanConfig) -> Vec<DevItem> {
    let mut items = Vec::new();
    detect_claude_temp_sessions(env, &mut items);
    detect_temp_roots(env, config, &mut items);
    items
}

fn detect_claude_temp_sessions(env: &DevEnv, items: &mut Vec<DevItem>) {
    let Some(claude_tmp_dir) = env.claude_tmp_dir.as_deref() else {
        return;
    };
    if !is_real_dir(claude_tmp_dir) {
        return;
    }

    let default_claude_dir = env.home.as_ref().map(|h| h.join(".claude"));
    let claude_config_dir = env
        .claude_config_dir
        .as_deref()
        .or(default_claude_dir.as_deref());
    let active_sessions = active_claude_sessions(claude_config_dir);

    let Ok(project_entries) = fs::read_dir(claude_tmp_dir) else {
        return;
    };

    for project_entry in project_entries.flatten() {
        let project_dir = project_entry.path();
        if !is_real_dir(&project_dir) {
            continue;
        }
        let Some(encoded_project) = project_dir.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let project_label = decode_project_label(encoded_project);
        let transcript_ids = collect_transcript_ids(claude_config_dir, encoded_project);

        let Ok(session_entries) = fs::read_dir(&project_dir) else {
            continue;
        };

        for session_entry in session_entries.flatten() {
            let session_dir = session_entry.path();
            let Ok(session_meta) = fs::symlink_metadata(&session_dir) else {
                continue;
            };
            if session_meta.file_type().is_symlink() || !session_meta.file_type().is_dir() {
                continue;
            }
            let Some(session_id) = session_dir
                .file_name()
                .and_then(|n| n.to_str())
                .map(str::to_owned)
            else {
                continue;
            };

            let latest_mtime = latest_session_mtime(&session_dir, &session_meta);
            let inspection = inspect_session_dir(&session_dir);
            let is_active = active_sessions.contains(&session_id);
            let is_recent = latest_mtime.is_some_and(|m| env.now_secs.saturating_sub(m) < DAY_SECS);
            let has_transcript = transcript_ids.contains(&session_id);

            let (dirty_found, checked_repos) =
                if !inspection.git_repos.is_empty() && !is_active && !is_recent {
                    let mut dirty = false;
                    let mut checked = 0usize;
                    for repo in inspection.git_repos.iter().take(MAX_GIT_STATUS_CHECKS) {
                        if let Some(is_dirty) = check_git_dirty(repo) {
                            checked += 1;
                            if is_dirty {
                                dirty = true;
                                break;
                            }
                        }
                    }
                    (dirty, checked)
                } else {
                    (false, 0)
                };

            let (safety, command, reclaimable) = if is_active || is_recent {
                (DevSafety::InUse, None, ReclaimableSize::NotApplicable)
            } else if !inspection.git_worktrees.is_empty() && inspection.git_repos.is_empty() {
                if inspection.git_worktrees.len() == 1 {
                    (
                        DevSafety::Command,
                        Some(format!(
                            "git worktree remove {:?}",
                            inspection.git_worktrees[0]
                        )),
                        ReclaimableSize::NotApplicable,
                    )
                } else {
                    (DevSafety::Review, None, ReclaimableSize::Measuring)
                }
            } else if !inspection.git_repos.is_empty() || !inspection.git_worktrees.is_empty() {
                (DevSafety::Review, None, ReclaimableSize::Measuring)
            } else {
                (DevSafety::Safe, None, ReclaimableSize::Measuring)
            };

            let subtitle =
                build_session_subtitle(is_active, latest_mtime, env.now_secs, &inspection);
            let explanation = build_session_explanation(
                is_active,
                is_recent,
                &inspection,
                dirty_found,
                checked_repos,
                has_transcript,
            );
            let path_str = session_dir.to_string_lossy().into_owned();

            items.push(DevItem {
                id: path_str.clone(),
                group: DevGroup::TempFiles,
                kind: DevItemKind::ClaudeTempSession { session_id },
                title: format!("Claude session: {project_label}"),
                subtitle,
                explanation,
                path: Some(path_str),
                safety,
                command,
                allocated_bytes: None,
                reclaimable,
                modified: latest_mtime,
            });
        }
    }
}

fn detect_temp_roots(env: &DevEnv, config: &DevScanConfig, items: &mut Vec<DevItem>) {
    let mut seen_roots = HashSet::new();
    let mut roots = Vec::new();
    for candidate in [env.temp_dir.as_deref(), env.shared_tmp.as_deref()]
        .into_iter()
        .flatten()
    {
        if !is_real_dir(candidate) {
            continue;
        }
        let key = canonical_key(candidate);
        if seen_roots.insert(key) {
            roots.push(candidate.to_path_buf());
        }
    }

    let claude_tmp_raw = env.claude_tmp_dir.as_deref().map(normalized_key);
    let claude_tmp_canon = env.claude_tmp_dir.as_deref().map(canonical_key);

    for root in roots {
        let Ok(entries) = fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            let ft = meta.file_type();
            if ft.is_symlink() || !(ft.is_file() || ft.is_dir()) {
                continue;
            }
            if !owned_by_current_user(&meta, env.uid) {
                continue;
            }
            if matches_claude_tmp(
                &path,
                claude_tmp_raw.as_deref(),
                claude_tmp_canon.as_deref(),
            ) {
                continue;
            }
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let lower = name.to_ascii_lowercase();
            if lower.starts_with("storage-saver-") || is_skipped_temp_name(&lower) {
                continue;
            }

            if ft.is_file() {
                let bytes = platform::allocated_bytes(&path, &meta);
                if bytes < config.temp_min_bytes {
                    continue;
                }
            } else if is_empty_dir(&path) {
                continue;
            }

            let modified = modified_secs(&meta);
            let is_cache = is_regenerable_temp_cache(&lower);
            let (safety, subtitle, explanation) = if is_cache {
                let sub = match modified {
                    Some(m) => format!("Temp cache · {}", format_age(Some(m), env.now_secs)),
                    None => "Temp cache".to_string(),
                };
                (
                    DevSafety::Safe,
                    sub,
                    "Rebuilt automatically when needed.".to_string(),
                )
            } else {
                let sub = match modified {
                    Some(m) => format!("Unknown owner · {}", format_age(Some(m), env.now_secs)),
                    None => "Unknown owner".to_string(),
                };
                (
                    DevSafety::Review,
                    sub,
                    "Found in a temporary folder, and Storage Saver cannot confirm what created it. Use Ask AI or Reveal to inspect before removing.".to_string(),
                )
            };

            let path_str = path.to_string_lossy().into_owned();
            items.push(DevItem {
                id: path_str.clone(),
                group: DevGroup::TempFiles,
                kind: DevItemKind::TempEntry,
                title: name.to_string(),
                subtitle,
                explanation,
                path: Some(path_str),
                safety,
                command: None,
                allocated_bytes: None,
                reclaimable: ReclaimableSize::Measuring,
                modified,
            });
        }
    }
}

#[derive(Default)]
struct SessionInspection {
    node_modules_count: usize,
    git_repos: Vec<PathBuf>,
    git_worktrees: Vec<PathBuf>,
}

fn inspect_session_dir(session_dir: &Path) -> SessionInspection {
    let mut result = SessionInspection::default();
    let mut stack = vec![(session_dir.to_path_buf(), 0usize)];
    let mut seen_entries = 0usize;

    while let Some((dir, depth)) = stack.pop() {
        let dot_git = dir.join(".git");
        if let Ok(git_meta) = fs::symlink_metadata(&dot_git) {
            let ft = git_meta.file_type();
            if !ft.is_symlink() {
                if ft.is_dir() {
                    result.git_repos.push(dir.clone());
                } else if ft.is_file() && git_file_is_worktree(&dot_git) {
                    result.git_worktrees.push(dir.clone());
                }
            }
        }

        if depth >= SESSION_MAX_DEPTH || seen_entries >= SESSION_MAX_ENTRIES {
            continue;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            seen_entries += 1;
            if seen_entries > SESSION_MAX_ENTRIES {
                break;
            }
            let child = entry.path();
            let Ok(meta) = fs::symlink_metadata(&child) else {
                continue;
            };
            let ft = meta.file_type();
            if ft.is_symlink() || !ft.is_dir() {
                continue;
            }
            let Some(name) = child.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if name == ".git" {
                continue;
            }
            if name == "node_modules" {
                result.node_modules_count += 1;
                continue;
            }
            stack.push((child, depth + 1));
        }
    }

    result
}

fn git_file_is_worktree(path: &Path) -> bool {
    let Ok(file) = fs::File::open(path) else {
        return false;
    };
    let mut buf = Vec::new();
    if file
        .take(GIT_FILE_READ_LIMIT)
        .read_to_end(&mut buf)
        .is_err()
    {
        return false;
    }
    let text = String::from_utf8_lossy(&buf);
    let trimmed = text.trim_start();
    trimmed.starts_with("gitdir:")
        && (trimmed.contains("/worktrees/") || trimmed.contains("\\worktrees\\"))
}

fn check_git_dirty(repo: &Path) -> Option<bool> {
    let mut cmd = Command::new("git");
    cmd.args(["-c", "core.fsmonitor=false", "-C"])
        .arg(repo)
        .args(["status", "--porcelain"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = cmd.spawn().ok()?;
    let stdout = child.stdout.take()?;
    let (tx, rx) = mpsc::channel();

    let reader = thread::spawn(move || {
        let mut buf = [0u8; 4096];
        let mut has_output = false;
        let mut stdout = stdout;
        while let Ok(n) = stdout.read(&mut buf) {
            if n == 0 {
                break;
            }
            if !has_output && buf[..n].iter().any(|b| !b.is_ascii_whitespace()) {
                has_output = true;
            }
        }
        let _ = tx.send(has_output);
    });

    let deadline = Instant::now() + GIT_STATUS_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };

    let has_output = rx.recv_timeout(Duration::from_millis(200)).ok();
    let _ = reader.join();

    let status = status?;
    if !status.success() {
        return None;
    }
    has_output
}

fn latest_session_mtime(session_dir: &Path, session_meta: &Metadata) -> Option<u64> {
    let mut latest = modified_secs(session_meta);
    update_latest_children(session_dir, &mut latest);

    let scratchpad = session_dir.join("scratchpad");
    if let Ok(scratch_meta) = fs::symlink_metadata(&scratchpad)
        && !scratch_meta.file_type().is_symlink()
        && scratch_meta.file_type().is_dir()
    {
        latest = max_opt(latest, modified_secs(&scratch_meta));
        update_latest_children(&scratchpad, &mut latest);
    }

    latest
}

fn update_latest_children(dir: &Path, latest: &mut Option<u64>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if let Ok(meta) = fs::symlink_metadata(entry.path()) {
            *latest = max_opt(*latest, modified_secs(&meta));
        }
    }
}

fn max_opt(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.max(y)),
        (Some(x), None) | (None, Some(x)) => Some(x),
        (None, None) => None,
    }
}

fn collect_transcript_ids(
    claude_config_dir: Option<&Path>,
    encoded_project: &str,
) -> HashSet<String> {
    let mut ids = HashSet::new();
    let Some(config_dir) = claude_config_dir else {
        return ids;
    };
    let project_transcripts = config_dir.join("projects").join(encoded_project);
    if !is_real_dir(&project_transcripts) {
        return ids;
    }
    let Ok(entries) = fs::read_dir(project_transcripts) else {
        return ids;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.file_type().is_file() {
            continue;
        }
        if path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("jsonl"))
            && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
        {
            ids.insert(stem.to_owned());
        }
    }
    ids
}

fn decode_project_label(encoded: &str) -> String {
    for prefix in ["-Users-", "-home-"] {
        if let Some(rest) = encoded.strip_prefix(prefix)
            && let Some((_, after_user)) = rest.split_once('-')
        {
            let trimmed = after_user.strip_prefix("projects-").unwrap_or(after_user);
            if !trimmed.is_empty() {
                return trimmed.to_owned();
            }
        }
    }
    encoded.to_owned()
}

fn build_session_subtitle(
    is_active: bool,
    latest_mtime: Option<u64>,
    now_secs: u64,
    inspection: &SessionInspection,
) -> String {
    if is_active {
        return "Running now".to_string();
    }
    let mut parts = vec![format_age(latest_mtime, now_secs)];
    if !inspection.git_repos.is_empty() {
        parts.push(count_label(
            inspection.git_repos.len(),
            "Git checkout",
            "Git checkouts",
        ));
    }
    if !inspection.git_worktrees.is_empty() {
        parts.push(count_label(
            inspection.git_worktrees.len(),
            "Git worktree",
            "Git worktrees",
        ));
    }
    if inspection.git_repos.is_empty() && inspection.git_worktrees.is_empty() {
        if inspection.node_modules_count > 0 {
            parts.push(count_label(
                inspection.node_modules_count,
                "dependency copy",
                "dependency copies",
            ));
        } else {
            parts.push("no Git checkouts".to_string());
        }
    }
    parts.join(" · ")
}

fn build_session_explanation(
    is_active: bool,
    is_recent: bool,
    inspection: &SessionInspection,
    dirty_found: bool,
    checked_repos: usize,
    has_transcript: bool,
) -> String {
    let mut explanation = if is_active {
        "This Claude Code session is currently running and cannot be moved.".to_string()
    } else if is_recent {
        "This Claude Code session changed within the last 24 hours and may still be in use."
            .to_string()
    } else if !inspection.git_worktrees.is_empty() && inspection.git_repos.is_empty() {
        if inspection.git_worktrees.len() == 1 {
            "Contains a linked Git worktree. Remove it with `git worktree remove` so Git updates its metadata cleanly.".to_string()
        } else {
            format!(
                "Contains {} linked Git worktrees. Inspect and remove them cleanly with `git worktree remove`.",
                inspection.git_worktrees.len()
            )
        }
    } else if !inspection.git_repos.is_empty() {
        let mut msg = format!(
            "Contains {} inside a Claude session folder.",
            count_label(inspection.git_repos.len(), "Git checkout", "Git checkouts")
        );
        if dirty_found {
            msg.push_str(" Uncommitted changes were found in at least one checkout.");
        } else if checked_repos > 0 {
            msg.push_str(" No uncommitted changes were seen in the checked checkouts, but review before removing.");
        } else {
            msg.push_str(" Review before removing in case there is unpushed or uncommitted work.");
        }
        if !inspection.git_worktrees.is_empty() {
            msg.push_str(&format!(
                " Also contains {}.",
                count_label(
                    inspection.git_worktrees.len(),
                    "linked Git worktree",
                    "linked Git worktrees"
                )
            ));
        }
        msg
    } else if inspection.node_modules_count > 0 {
        format!(
            "Old Claude session scratch folder with {} and no Git checkouts.",
            count_label(
                inspection.node_modules_count,
                "dependency copy",
                "dependency copies"
            )
        )
    } else {
        "Old Claude session scratch folder with no Git checkouts.".to_string()
    };

    if !has_transcript {
        explanation.push_str(" No matching transcript was found in ~/.claude/projects.");
    }
    explanation
}

fn count_label(count: usize, singular: &str, plural: &str) -> String {
    if count == 1 {
        format!("1 {singular}")
    } else {
        format!("{count} {plural}")
    }
}

fn format_age(modified: Option<u64>, now_secs: u64) -> String {
    let Some(modified) = modified else {
        return "Unknown age".to_string();
    };
    let age = now_secs.saturating_sub(modified);
    if age < 60 {
        "Just now".to_string()
    } else if age < 3600 {
        let mins = age / 60;
        count_label(mins as usize, "min ago", "mins ago")
    } else if age < DAY_SECS {
        let hours = age / 3600;
        count_label(hours as usize, "hour ago", "hours ago")
    } else {
        let days = age / DAY_SECS;
        count_label(days as usize, "day ago", "days ago")
    }
}

fn is_skipped_temp_name(lower: &str) -> bool {
    SKIP_EXACT.contains(&lower)
        || SKIP_PREFIXES.iter().any(|p| lower.starts_with(p))
        || SKIP_SUFFIXES.iter().any(|s| lower.ends_with(s))
}

fn is_regenerable_temp_cache(lower: &str) -> bool {
    lower == "node-compile-cache"
        || REGENERABLE_CACHE_PREFIXES
            .iter()
            .any(|p| lower.starts_with(p))
}

fn matches_claude_tmp(path: &Path, raw: Option<&Path>, canon: Option<&Path>) -> bool {
    if raw.is_none() && canon.is_none() {
        return false;
    }
    if let Some(target) = raw
        && normalized_key(path) == target
    {
        return true;
    }
    if let Some(target) = canon
        && canonical_key(path) == target
    {
        return true;
    }
    false
}

fn normalized_key(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        platform::lowercase(path)
    }
    #[cfg(not(windows))]
    {
        path.to_path_buf()
    }
}

fn canonical_key(path: &Path) -> PathBuf {
    let resolved = dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    normalized_key(&resolved)
}

#[cfg(unix)]
fn owned_by_current_user(meta: &Metadata, uid: Option<u32>) -> bool {
    use std::os::unix::fs::MetadataExt;
    uid.is_none_or(|expected| meta.uid() == expected)
}

#[cfg(not(unix))]
fn owned_by_current_user(_meta: &Metadata, _uid: Option<u32>) -> bool {
    true
}

fn is_real_dir(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .is_ok_and(|meta| !meta.file_type().is_symlink() && meta.file_type().is_dir())
}

fn is_empty_dir(path: &Path) -> bool {
    fs::read_dir(path).is_ok_and(|mut entries| entries.next().is_none())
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

    fn test_env(now_secs: u64) -> DevEnv {
        DevEnv {
            home: None,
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
            "storage-saver-temp-test-{label}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn decodes_claude_project_labels() {
        assert_eq!(
            decode_project_label("-Users-alice-projects-bull-run"),
            "bull-run"
        );
        assert_eq!(decode_project_label("-Users-alice-my-app"), "my-app");
        assert_eq!(decode_project_label("-home-bob-projects-api"), "api");
        assert_eq!(decode_project_label("-home-bob-notes"), "notes");
        assert_eq!(decode_project_label("custom-name"), "custom-name");
    }

    #[test]
    fn classifies_claude_sessions_by_activity_git_and_worktrees() {
        let root = make_temp_root("sessions");
        let claude_config = root.join("claude-config");
        let claude_tmp = root.join("claude-501");
        let proj_encoded = "-Users-alice-projects-demo";
        let proj_tmp = claude_tmp.join(proj_encoded);
        let proj_transcripts = claude_config.join("projects").join(proj_encoded);
        fs::create_dir_all(&proj_transcripts).unwrap();
        fs::create_dir_all(claude_config.join("sessions")).unwrap();

        let now = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let future = now + 5 * DAY_SECS;

        // Transcript only for sess-clean
        fs::write(proj_transcripts.join("sess-clean.jsonl"), b"{}").unwrap();

        // Active session (our PID)
        let active_dir = proj_tmp.join("sess-active");
        fs::create_dir_all(&active_dir).unwrap();
        fs::write(
            claude_config.join("sessions/active.json"),
            format!(
                r#"{{"sessionId":"sess-active","pid":{}}}"#,
                std::process::id()
            ),
        )
        .unwrap();

        // Clean session with node_modules
        let clean_dir = proj_tmp.join("sess-clean");
        fs::create_dir_all(clean_dir.join("scratchpad/app/node_modules/pkg")).unwrap();

        // Session with a single git worktree
        let wt_dir = proj_tmp.join("sess-wt");
        let wt_checkout = wt_dir.join("worktree-a");
        fs::create_dir_all(&wt_checkout).unwrap();
        fs::write(
            wt_checkout.join(".git"),
            "gitdir: /repo/.git/worktrees/worktree-a\n",
        )
        .unwrap();

        // Session with a git repo directory
        let repo_dir = proj_tmp.join("sess-repo");
        fs::create_dir_all(repo_dir.join("repo/.git")).unwrap();

        let mut env = test_env(future);
        env.claude_config_dir = Some(claude_config);
        env.claude_tmp_dir = Some(claude_tmp);

        let items = detect_temp(&env, &DevScanConfig::default());
        let find = |sid: &str| {
            items
                .iter()
                .find(|i| matches!(&i.kind, DevItemKind::ClaudeTempSession { session_id } if session_id == sid))
                .unwrap_or_else(|| panic!("missing session {sid} in {items:?}"))
        };

        let active = find("sess-active");
        assert_eq!(active.safety, DevSafety::InUse);
        assert_eq!(active.reclaimable, ReclaimableSize::NotApplicable);
        assert_eq!(active.subtitle, "Running now");

        let clean = find("sess-clean");
        assert_eq!(clean.title, "Claude session: demo");
        assert_eq!(clean.safety, DevSafety::Safe);
        assert_eq!(clean.reclaimable, ReclaimableSize::Measuring);
        assert!(clean.subtitle.contains("1 dependency copy"));
        assert!(!clean.explanation.contains("No matching transcript"));

        let wt = find("sess-wt");
        assert_eq!(wt.safety, DevSafety::Command);
        assert_eq!(wt.reclaimable, ReclaimableSize::NotApplicable);
        assert!(
            wt.command
                .as_deref()
                .unwrap()
                .starts_with("git worktree remove ")
        );
        assert!(wt.explanation.contains("No matching transcript"));

        let repo = find("sess-repo");
        assert_eq!(repo.safety, DevSafety::Review);
        assert_eq!(repo.reclaimable, ReclaimableSize::Measuring);
        assert!(repo.subtitle.contains("1 Git checkout"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn filters_temp_roots_and_classifies_caches() {
        let root = make_temp_root("roots");
        let tmp = root.join("tmp");
        let claude_tmp = tmp.join("claude-501");
        fs::create_dir_all(&claude_tmp).unwrap();

        // Skipped entries
        fs::create_dir_all(tmp.join("storage-saver-self")).unwrap();
        fs::write(tmp.join("storage-saver-self/a"), b"1").unwrap();
        fs::create_dir_all(tmp.join("com.apple.foo")).unwrap();
        fs::write(tmp.join("com.apple.foo/a"), b"1").unwrap();
        fs::write(tmp.join("agent.sock"), b"123456").unwrap();
        fs::write(tmp.join("tiny.tmp"), b"small").unwrap();
        fs::create_dir_all(tmp.join("empty-dir")).unwrap();

        // Included entries
        fs::create_dir_all(tmp.join("node-compile-cache")).unwrap();
        fs::write(tmp.join("node-compile-cache/entry"), b"cached").unwrap();
        fs::create_dir_all(tmp.join("mystery-dir")).unwrap();
        fs::write(tmp.join("mystery-dir/data"), b"hello").unwrap();
        fs::write(tmp.join("big.tmp"), vec![0u8; 16 * 1024]).unwrap();

        let mut env = test_env(10_000_000);
        env.temp_dir = Some(tmp.clone());
        env.shared_tmp = Some(tmp);
        env.claude_tmp_dir = Some(claude_tmp);

        let config = DevScanConfig {
            temp_min_bytes: 8192,
            ..DevScanConfig::default()
        };
        let items = detect_temp(&env, &config);
        let titles: HashSet<_> = items.iter().map(|i| i.title.as_str()).collect();

        assert!(!titles.contains("claude-501"));
        assert!(!titles.contains("storage-saver-self"));
        assert!(!titles.contains("com.apple.foo"));
        assert!(!titles.contains("agent.sock"));
        assert!(!titles.contains("tiny.tmp"));
        assert!(!titles.contains("empty-dir"));

        let cache = items
            .iter()
            .find(|i| i.title == "node-compile-cache")
            .unwrap();
        assert_eq!(cache.safety, DevSafety::Safe);
        assert_eq!(cache.explanation, "Rebuilt automatically when needed.");

        let mystery = items.iter().find(|i| i.title == "mystery-dir").unwrap();
        assert_eq!(mystery.safety, DevSafety::Review);
        assert!(mystery.subtitle.starts_with("Unknown owner"));

        let big = items.iter().find(|i| i.title == "big.tmp").unwrap();
        assert_eq!(big.safety, DevSafety::Review);

        let _ = fs::remove_dir_all(&root);
    }
}
