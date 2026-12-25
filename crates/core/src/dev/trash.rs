//! Pre-trash validation and liveness checks for developer cleanup items.

use std::collections::HashSet;
use std::fs::{self, Metadata};
use std::path::{Component, Path};
use std::time::UNIX_EPOCH;

use super::projects::artifact_proof_holds;
use super::temp::{inspect_tree, is_safe_temp_cache};
use super::types::{DevEnv, DevItem, DevItemKind, DevSafety, DevTrashOutcome, DevTrashRequest};
use crate::scan::TrashOutcome;

const CLAUDE_RECENT_SECS: u64 = 86_400;
const TEMP_RECENT_SECS: u64 = 600;

/// Revalidate each requested item right before moving it to the Trash, continuing past errors.
pub fn trash_dev_items(requests: &[DevTrashRequest]) -> Vec<DevTrashOutcome> {
    let outcomes = trash_dev_items_with(
        requests,
        &DevEnv::current(),
        &super::discovered_item,
        |path| crate::scan::move_to_trash(&path.to_string_lossy()),
    );
    super::prune_trashed_from_snapshot(&outcomes);
    outcomes
}

/// `discovered` looks up, by id, what the scan found.
pub(crate) fn trash_dev_items_with(
    requests: &[DevTrashRequest],
    env: &DevEnv,
    discovered: &dyn Fn(&str) -> Option<DevItem>,
    mut move_fn: impl FnMut(&Path) -> Result<TrashOutcome, String>,
) -> Vec<DevTrashOutcome> {
    requests
        .iter()
        .map(|request| DevTrashOutcome {
            id: request.id.clone(),
            path: request.path.clone(),
            result: validate_and_move(request, env, discovered, &mut move_fn),
        })
        .collect()
}

fn validate_and_move(
    request: &DevTrashRequest,
    env: &DevEnv,
    discovered: &dyn Fn(&str) -> Option<DevItem>,
    move_fn: &mut impl FnMut(&Path) -> Result<TrashOutcome, String>,
) -> Result<TrashOutcome, String> {
    let path = Path::new(&request.path);
    if !path.is_absolute() {
        return Err("Path must be absolute.".into());
    }
    if path.components().any(|c| c == Component::ParentDir) {
        return Err("Path must not contain `..`.".into());
    }
    let meta = fs::symlink_metadata(path).map_err(|err| err.to_string())?;
    if meta.file_type().is_symlink() {
        return Err("Refusing to trash a symbolic link from Developer cleanup.".into());
    }
    if crate::scan::is_protected_path(path) {
        return Err("Refusing to move protected path.".into());
    }
    if let Ok(resolved) = dunce::canonicalize(path)
        && crate::scan::is_protected_path(&resolved)
    {
        return Err("Refusing to move protected path.".into());
    }
    if matches!(
        request.kind,
        DevItemKind::AiToolKeep | DevItemKind::GitWorktree
    ) {
        return Err("Storage Saver never moves this kind of item.".into());
    }
    let item = discovered(&request.id)
        .filter(|item| {
            item.safety.selectable()
                && item.kind == request.kind
                && item.path.as_deref() == Some(request.path.as_str())
        })
        .ok_or("This item is not a selectable result of the last scan. Scan again.")?;

    check_still_safe(&item, path, &meta, env)?;
    move_fn(path)
}

/// Re-run the safety check for the item's kind against what is on disk now.
fn check_still_safe(
    item: &DevItem,
    path: &Path,
    meta: &Metadata,
    env: &DevEnv,
) -> Result<(), String> {
    let age_under = |mtime: Option<u64>, window: u64| {
        mtime.is_none_or(|mtime| env.now_secs.saturating_sub(mtime) < window)
    };
    let newest_mtime = || {
        if meta.file_type().is_dir() {
            inspect_tree(path, false, &|| false).newest_mtime
        } else {
            modified_secs(meta)
        }
    };

    match &item.kind {
        DevItemKind::ClaudeTempSession { session_id } => {
            const IN_USE: &str = "This Claude session is currently active or changed recently.";
            let default_claude_dir = env.home.as_ref().map(|h| h.join(".claude"));
            let claude_config_dir = env
                .claude_config_dir
                .as_deref()
                .or(default_claude_dir.as_deref());
            if active_claude_sessions(claude_config_dir).contains(session_id) {
                return Err(IN_USE.into());
            }
            let inspection = inspect_tree(path, true, &|| false);
            if age_under(inspection.newest_mtime, CLAUDE_RECENT_SECS) {
                return Err(IN_USE.into());
            }
            if item.safety == DevSafety::Safe && !inspection.is_plain_scratch() {
                return Err(
                    "This session now holds Git data or cannot be fully inspected. Scan again."
                        .into(),
                );
            }
        }
        DevItemKind::TempEntry => {
            if age_under(newest_mtime(), TEMP_RECENT_SECS) {
                return Err("This temporary item changed just now and may still be in use.".into());
            }
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if item.safety == DevSafety::Safe && !is_safe_temp_cache(path, name) {
                return Err("This folder no longer looks like a cache. Scan again.".into());
            }
        }
        DevItemKind::ProjectArtifact => {
            if !artifact_proof_holds(path) {
                return Err(
                    "The project files that identified this as build output are gone.".into(),
                );
            }
        }
        DevItemKind::AiToolHistory => {
            let newest = newest_mtime();
            // A folder's scan-time date is its own, so only a file can be compared with it.
            let changed_since_scan = meta.file_type().is_file()
                && item
                    .modified
                    .is_some_and(|seen| newest.is_some_and(|now| now > seen));
            if changed_since_scan || age_under(newest, CLAUDE_RECENT_SECS) {
                return Err("This history changed recently and may still be in use.".into());
            }
        }
        DevItemKind::PackageCache | DevItemKind::AiToolCache => {}
        DevItemKind::AiToolKeep | DevItemKind::GitWorktree => {
            return Err("Storage Saver never moves this kind of item.".into());
        }
    }
    Ok(())
}

fn modified_secs(meta: &Metadata) -> Option<u64> {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
}

/// Session IDs currently recorded as active under `<claude_config_dir>/sessions/*.json`.
///
/// On Unix, entries whose `pid` is no longer alive (`ESRCH`) are skipped as stale.
pub(crate) fn active_claude_sessions(claude_config_dir: Option<&Path>) -> HashSet<String> {
    let mut active = HashSet::new();
    let Some(dir) = claude_config_dir else {
        return active;
    };
    let sessions_dir = dir.join("sessions");
    let Ok(entries) = fs::read_dir(sessions_dir) else {
        return active;
    };

    for entry in entries.flatten() {
        let path = entry.path();
        if !path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        {
            continue;
        }
        let stem = path.file_stem().and_then(|s| s.to_str()).map(str::to_owned);
        let Ok(contents) = fs::read_to_string(&path) else {
            continue;
        };
        let session_id = match serde_json::from_str::<serde_json::Value>(&contents) {
            Ok(serde_json::Value::Object(map)) => {
                if let Some(pid) = map.get("pid").and_then(|v| {
                    v.as_i64()
                        .or_else(|| v.as_u64().and_then(|u| i64::try_from(u).ok()))
                }) && !pid_is_alive(pid)
                {
                    continue;
                }
                map.get("sessionId")
                    .or_else(|| map.get("session_id"))
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .or(stem)
            }
            _ => stem,
        };
        if let Some(id) = session_id
            && !id.is_empty()
        {
            active.insert(id);
        }
    }
    active
}

#[cfg(unix)]
fn pid_is_alive(pid: i64) -> bool {
    let Ok(pid) = i32::try_from(pid) else {
        return false;
    };
    if pid <= 0 {
        return false;
    }
    // SAFETY: `kill(pid, 0)` performs only an existence/permission check for a positive PID.
    unsafe {
        libc::kill(pid, 0) == 0
            || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
}

#[cfg(not(unix))]
fn pid_is_alive(_pid: i64) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dev::{DevGroup, ReclaimableSize};
    use std::path::PathBuf;

    fn test_env(claude_config_dir: Option<PathBuf>, now_secs: u64) -> DevEnv {
        DevEnv {
            home: None,
            temp_dir: None,
            shared_tmp: None,
            claude_config_dir,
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

    fn fake_ok(path: &Path) -> Result<TrashOutcome, String> {
        Ok(TrashOutcome {
            original_path: path.to_string_lossy().into_owned(),
            trash_path: "/trash/item".into(),
            freed_bytes: 42,
            put_back: true,
        })
    }

    /// A registry that vouches for every request, so later checks are what get exercised.
    fn found(requests: &[DevTrashRequest]) -> impl Fn(&str) -> Option<DevItem> {
        let requests = requests.to_vec();
        move |id| {
            let request = requests.iter().find(|r| r.id == id)?;
            Some(DevItem {
                id: request.id.clone(),
                group: DevGroup::TempFiles,
                kind: request.kind.clone(),
                title: String::new(),
                subtitle: String::new(),
                explanation: String::new(),
                path: Some(request.path.clone()),
                safety: DevSafety::Review,
                command: None,
                allocated_bytes: None,
                reclaimable: ReclaimableSize::Measuring,
                modified: None,
            })
        }
    }

    #[test]
    fn refuses_relative_parent_missing_and_symlink() {
        let dir =
            std::env::temp_dir().join(format!("storage-saver-trash-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let real = dir.join("node_modules");
        fs::create_dir_all(&real).unwrap();
        fs::write(dir.join("package.json"), "{}").unwrap();

        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut reqs = vec![
            DevTrashRequest {
                id: "rel".into(),
                path: "relative/path".into(),
                kind: DevItemKind::ProjectArtifact,
            },
            DevTrashRequest {
                id: "dotdot".into(),
                path: dir
                    .join("node_modules")
                    .join("..")
                    .join("node_modules")
                    .to_string_lossy()
                    .into_owned(),
                kind: DevItemKind::ProjectArtifact,
            },
            DevTrashRequest {
                id: "missing".into(),
                path: dir.join("missing").to_string_lossy().into_owned(),
                kind: DevItemKind::ProjectArtifact,
            },
            DevTrashRequest {
                id: "ok".into(),
                path: real.to_string_lossy().into_owned(),
                kind: DevItemKind::ProjectArtifact,
            },
        ];

        #[cfg(unix)]
        {
            let link = dir.join("sym");
            std::os::unix::fs::symlink(&real, &link).unwrap();
            reqs.insert(
                3,
                DevTrashRequest {
                    id: "sym".into(),
                    path: link.to_string_lossy().into_owned(),
                    kind: DevItemKind::ProjectArtifact,
                },
            );
        }

        let outcomes =
            trash_dev_items_with(&reqs, &test_env(None, u64::MAX), &found(&reqs), fake_ok);
        for outcome in &outcomes {
            if outcome.id == "ok" {
                assert!(outcome.result.is_ok(), "expected ok item to succeed");
            } else {
                assert!(
                    outcome.result.is_err(),
                    "expected {} to fail, got {:?}",
                    outcome.id,
                    outcome.result
                );
            }
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn refuses_recent_temp_and_active_or_recent_claude_session() {
        let dir =
            std::env::temp_dir().join(format!("storage-saver-trash-live-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let config = dir.join("claude");
        let sessions = config.join("sessions");
        let session_dir = dir.join("sess-active");
        let temp_file = dir.join("recent.tmp");
        fs::create_dir_all(&sessions).unwrap();
        fs::create_dir_all(&session_dir).unwrap();
        fs::write(&temp_file, b"hello").unwrap();

        let now = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();

        // Active session with our own PID.
        let pid = std::process::id();
        fs::write(
            sessions.join("s1.json"),
            format!(r#"{{"sessionId":"sess-active","pid":{pid}}}"#),
        )
        .unwrap();

        // Stale session with dead PID (very high).
        #[cfg(unix)]
        fs::write(
            sessions.join("s2.json"),
            r#"{"sessionId":"sess-dead","pid":99999999}"#,
        )
        .unwrap();

        let active = active_claude_sessions(Some(&config));
        assert!(active.contains("sess-active"));
        #[cfg(unix)]
        assert!(!active.contains("sess-dead"));

        let reqs = vec![
            DevTrashRequest {
                id: "active-session".into(),
                path: session_dir.to_string_lossy().into_owned(),
                kind: DevItemKind::ClaudeTempSession {
                    session_id: "sess-active".into(),
                },
            },
            DevTrashRequest {
                id: "recent-temp".into(),
                path: temp_file.to_string_lossy().into_owned(),
                kind: DevItemKind::TempEntry,
            },
        ];

        let outcomes =
            trash_dev_items_with(&reqs, &test_env(Some(config), now), &found(&reqs), fake_ok);
        assert!(outcomes[0].result.is_err());
        assert!(outcomes[1].result.is_err());

        // Far-future clock lets the old non-active temp item pass.
        let stale_reqs = vec![DevTrashRequest {
            id: "stale-temp".into(),
            path: temp_file.to_string_lossy().into_owned(),
            kind: DevItemKind::TempEntry,
        }];
        let stale_outcomes = trash_dev_items_with(
            &stale_reqs,
            &test_env(None, now + 3600),
            &found(&stale_reqs),
            fake_ok,
        );
        assert!(stale_outcomes[0].result.is_ok());

        let _ = fs::remove_dir_all(&dir);
    }
}
