use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use super::caches::CacheOverrides;
use super::{
    DevEnv, DevGroup, DevItem, DevItemKind, DevSafety, DevScanConfig, DevScanEvent,
    DevScanSnapshot, DevTrashRequest, LATEST_DEV_SCAN, ReclaimableSize, discovered_item,
    latest_dev_snapshot, prune_trashed_from_snapshot, scan_developer_with, temp, trash,
};
use crate::scan::TrashOutcome;

static SNAPSHOT_TEST_LOCK: Mutex<()> = Mutex::new(());
static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

fn make_temp_root(label: &str) -> PathBuf {
    let seq = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!(
        "storage-saver-dev-int-{label}-{}-{seq}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    root
}

fn empty_env(now_secs: u64) -> DevEnv {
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

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn write_sized(path: &Path, bytes: usize) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, vec![0xABu8; bytes]).unwrap();
}

#[test]
fn full_scan_streams_events_measures_honestly_and_enforces_safety_belt() {
    let _lock = SNAPSHOT_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let root = make_temp_root("full-scan");
    let home = root.join("home");
    let temp_dir = root.join("tmp");
    let claude_config = home.join(".claude");
    let claude_tmp = root.join("claude-tmp");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&temp_dir).unwrap();
    fs::create_dir_all(claude_config.join("sessions")).unwrap();

    // Temp entries: one large regenerable cache, one tiny dir below temp_min_bytes, one protected file.
    let temp_cache = temp_dir.join("v8-compile-cache-demo");
    write_sized(&temp_cache.join("blob.bin"), 128 * 1024);

    let tiny_temp_dir = temp_dir.join("tiny-unknown-dir");
    write_sized(&tiny_temp_dir.join("small.txt"), 64);

    let docker_raw = temp_dir.join("docker.raw");
    write_sized(&docker_raw, 128 * 1024);

    // Claude temp sessions: one active (our PID), one old clean (rebuildable-only), one with loose original file.
    let proj_tmp = claude_tmp.join("-Users-alice-projects-demo");
    let active_sess = proj_tmp.join("11111111-1111-1111-1111-11111111111a");
    let old_sess = proj_tmp.join("11111111-1111-1111-1111-11111111111b");
    let loose_sess = proj_tmp.join("11111111-1111-1111-1111-11111111111c");
    write_sized(&active_sess.join("scratch.bin"), 64 * 1024);
    write_sized(
        &old_sess.join("node_modules").join("pkg").join("a.bin"),
        64 * 1024,
    );
    write_sized(&loose_sess.join("scratchpad").join("notes.md"), 64 * 1024);
    fs::write(
        claude_config.join("sessions").join("active.json"),
        format!(
            r#"{{"sessionId":"11111111-1111-1111-1111-11111111111a","pid":{}}}"#,
            std::process::id()
        ),
    )
    .unwrap();

    // Marker-verified Rust project artifact.
    let rust_proj = home.join("code").join("demo-rust");
    fs::create_dir_all(rust_proj.join("target").join("debug")).unwrap();
    fs::write(rust_proj.join("Cargo.toml"), "[package]\nname = \"demo\"\n").unwrap();
    write_sized(
        &rust_proj.join("target").join("debug").join("app.bin"),
        64 * 1024,
    );

    // Linked Git worktree.
    let worktree = home.join("code").join("demo-wt");
    fs::create_dir_all(&worktree).unwrap();
    let admin = root
        .join("main-repo")
        .join(".git")
        .join("worktrees")
        .join("demo-wt");
    fs::create_dir_all(&admin).unwrap();
    fs::write(
        worktree.join(".git"),
        format!("gitdir: {}\n", admin.display()),
    )
    .unwrap();
    write_sized(&worktree.join("file.bin"), 32 * 1024);

    // Package cache.
    let npm_cache = root.join("npm-cache");
    let npm_cacache = npm_cache.join("_cacache");
    write_sized(&npm_cacache.join("entry.bin"), 64 * 1024);

    // AI tool cache + protected state.
    write_sized(&claude_config.join("cache").join("data.bin"), 32 * 1024);
    fs::write(claude_config.join("settings.json"), "{}").unwrap();

    let future_now = now_secs() + 5 * 86_400;
    let env = DevEnv {
        home: Some(home),
        temp_dir: Some(temp_dir),
        shared_tmp: None,
        claude_config_dir: Some(claude_config),
        claude_tmp_dir: Some(claude_tmp),
        codex_home: None,
        pi_dir: None,
        xdg_cache_home: None,
        xdg_data_home: None,
        local_app_data: None,
        uid: None,
        now_secs: future_now,
    };
    let config = DevScanConfig {
        extra_project_roots: Vec::new(),
        old_session_days: 30,
        temp_min_bytes: 64 * 1024,
    };
    let overrides = CacheOverrides {
        npm_config_cache: Some(npm_cache),
        ..CacheOverrides::default()
    };

    let events = Mutex::new(Vec::new());
    scan_developer_with(&env, &config, &overrides, &|| false, true, |event| {
        events.lock().unwrap().push(event);
        true
    })
    .unwrap();

    let events = events.into_inner().unwrap();
    assert!(matches!(events.last(), Some(DevScanEvent::Done)));

    let mut discovered = HashMap::new();
    let mut discovered_batches = 0usize;
    let mut sized = HashMap::new();
    for event in &events {
        match event {
            DevScanEvent::Discovered { items } => {
                discovered_batches += 1;
                for item in items {
                    discovered.insert(item.id.clone(), item.clone());
                }
            }
            DevScanEvent::Sized {
                id,
                allocated_bytes,
                reclaimable,
            } => {
                sized.insert(id.clone(), (*allocated_bytes, *reclaimable));
            }
            DevScanEvent::Done => {}
        }
    }

    assert!(discovered_batches >= 4, "expected all 4 detector batches");

    let active_id = active_sess.to_string_lossy().into_owned();
    assert_eq!(discovered[&active_id].safety, DevSafety::InUse);
    assert_eq!(sized[&active_id].1, ReclaimableSize::NotApplicable);
    assert!(sized[&active_id].0 > 0);

    let old_id = old_sess.to_string_lossy().into_owned();
    assert_eq!(discovered[&old_id].safety, DevSafety::Safe);
    assert!(sized[&old_id].1.conservative_bytes().unwrap_or(0) > 0);

    let loose_id = loose_sess.to_string_lossy().into_owned();
    assert_eq!(discovered[&loose_id].safety, DevSafety::Review);
    assert_eq!(
        discovered[&loose_id]
            .evidence
            .as_ref()
            .map(|e| e.original_file_count),
        Some(1)
    );

    let target_id = rust_proj.join("target").to_string_lossy().into_owned();
    assert_eq!(discovered[&target_id].group, DevGroup::Projects);
    assert_eq!(discovered[&target_id].safety, DevSafety::Safe);
    assert!(sized[&target_id].1.conservative_bytes().unwrap_or(0) > 0);

    let wt_id = worktree.to_string_lossy().into_owned();
    assert_eq!(discovered[&wt_id].safety, DevSafety::Command);
    assert_eq!(sized[&wt_id].1, ReclaimableSize::NotApplicable);

    let npm_id = npm_cacache.to_string_lossy().into_owned();
    assert_eq!(discovered[&npm_id].group, DevGroup::PackageCaches);
    assert_eq!(discovered[&npm_id].safety, DevSafety::Safe);
    assert!(sized[&npm_id].1.conservative_bytes().unwrap_or(0) > 0);

    assert_eq!(
        discovered["ai-tools:protected-credentials"].safety,
        DevSafety::Keep
    );
    assert_eq!(
        discovered["ai-tools:protected-credentials"].reclaimable,
        ReclaimableSize::NotApplicable
    );

    // Safety belt must downgrade protected docker.raw even though temp detector marked it Review.
    let docker_id = docker_raw.to_string_lossy().into_owned();
    assert_eq!(discovered[&docker_id].safety, DevSafety::Keep);
    assert_eq!(
        discovered[&docker_id].reclaimable,
        ReclaimableSize::NotApplicable
    );
    assert_eq!(sized[&docker_id].1, ReclaimableSize::NotApplicable);
    assert!(sized[&docker_id].0 >= 128 * 1024);

    // Tiny temp directory gets a real Sized event, then is filtered out of the stored snapshot.
    let tiny_id = tiny_temp_dir.to_string_lossy().into_owned();
    assert!(sized.contains_key(&tiny_id));
    assert!(sized[&tiny_id].0 < config.temp_min_bytes);

    let snapshot = latest_dev_snapshot().expect("snapshot should be stored");
    assert_eq!(snapshot.scanned_at, future_now);
    assert!(snapshot.items.iter().all(|item| item.id != tiny_id));
    assert!(snapshot.items.iter().any(|item| item.id == target_id));
    assert!(
        snapshot
            .items
            .iter()
            .find(|item| item.id == docker_id)
            .is_some_and(|item| item.safety == DevSafety::Keep
                && item.reclaimable == ReclaimableSize::NotApplicable)
    );

    let _ = fs::remove_dir_all(&root);
}

#[cfg(target_os = "macos")]
#[test]
fn apfs_clone_reports_allocated_and_zero_reclaimable() {
    let root = make_temp_root("apfs-clone");
    let orig = root.join("orig.bin");
    let clone = root.join("clone.bin");
    write_sized(&orig, 256 * 1024);

    let status = std::process::Command::new("cp")
        .args(["-c"])
        .arg(&orig)
        .arg(&clone)
        .status();
    let Ok(status) = status else {
        let _ = fs::remove_dir_all(&root);
        return;
    };
    if !status.success() {
        let _ = fs::remove_dir_all(&root);
        return;
    }

    let (allocated, reclaimable) = super::sizing::measure_reclaimable(&clone, &|| false).unwrap();
    assert!(
        allocated >= 256 * 1024,
        "expected allocated >= 256 KiB, got {allocated}"
    );
    assert_eq!(reclaimable, ReclaimableSize::AtLeast(0));

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn cancellation_stops_scan_without_emitting_done() {
    let root = make_temp_root("cancel");
    let temp_dir = root.join("tmp");
    write_sized(&temp_dir.join("v8-compile-cache-x").join("a.bin"), 4096);

    let env = DevEnv {
        temp_dir: Some(temp_dir),
        ..empty_env(now_secs())
    };
    let config = DevScanConfig::default();
    let overrides = CacheOverrides::default();

    // Cancelled via `is_cancelled`.
    let events = Mutex::new(Vec::new());
    scan_developer_with(&env, &config, &overrides, &|| true, false, |event| {
        events.lock().unwrap().push(event);
        true
    })
    .unwrap();
    assert!(events.into_inner().unwrap().is_empty());

    // Cancelled via listener returning false on first Discovered event.
    let events = Mutex::new(Vec::new());
    scan_developer_with(&env, &config, &overrides, &|| false, false, |event| {
        events.lock().unwrap().push(event);
        false
    })
    .unwrap();
    let recorded = events.into_inner().unwrap();
    assert_eq!(recorded.len(), 1);
    assert!(matches!(recorded[0], DevScanEvent::Discovered { .. }));

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn trash_dev_items_validates_partial_batch_and_prunes_snapshot() {
    let _lock = SNAPSHOT_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let root = make_temp_root("trash-prune");
    let claude_config = root.join("claude");
    let active_sess = root.join("sess-active");
    let project_target = root.join("proj").join("target");
    let old_temp = root.join("old.tmp");
    let docker_raw = root.join("docker.raw");

    fs::create_dir_all(claude_config.join("sessions")).unwrap();
    fs::create_dir_all(&active_sess).unwrap();
    fs::create_dir_all(project_target.join("debug")).unwrap();
    fs::write(root.join("proj").join("Cargo.toml"), "[package]\n").unwrap();
    fs::write(&old_temp, b"temp").unwrap();
    fs::write(&docker_raw, b"disk").unwrap();
    fs::write(
        claude_config.join("sessions").join("live.json"),
        format!(
            r#"{{"sessionId":"sess-active","pid":{}}}"#,
            std::process::id()
        ),
    )
    .unwrap();

    #[cfg(unix)]
    let symlink_path = {
        let link = root.join("sym-target");
        std::os::unix::fs::symlink(&project_target, &link).unwrap();
        link
    };

    let make_item = |id: &str, path: &Path, kind: DevItemKind, safety: DevSafety| DevItem {
        id: id.into(),
        group: DevGroup::Projects,
        kind,
        title: id.into(),
        subtitle: String::new(),
        explanation: String::new(),
        path: Some(path.to_string_lossy().into_owned()),
        safety,
        command: None,
        allocated_bytes: Some(1),
        reclaimable: ReclaimableSize::AtLeast(1),
        modified: None,
        evidence: None,
    };

    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut snap_items = vec![
        make_item(
            "active-id",
            &active_sess,
            DevItemKind::ClaudeTempSession {
                session_id: "sess-active".into(),
            },
            DevSafety::InUse,
        ),
        make_item(
            "target-id",
            &project_target,
            DevItemKind::ProjectArtifact,
            DevSafety::Safe,
        ),
        make_item(
            "old-temp-id",
            &old_temp,
            DevItemKind::TempEntry,
            DevSafety::Review,
        ),
        make_item(
            "docker-id",
            &docker_raw,
            DevItemKind::TempEntry,
            DevSafety::Keep,
        ),
    ];

    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut requests = vec![
        DevTrashRequest {
            id: "active-id".into(),
            path: active_sess.to_string_lossy().into_owned(),
            kind: DevItemKind::ClaudeTempSession {
                session_id: "sess-active".into(),
            },
        },
        DevTrashRequest {
            id: "docker-id".into(),
            path: docker_raw.to_string_lossy().into_owned(),
            kind: DevItemKind::TempEntry,
        },
        DevTrashRequest {
            id: "target-id".into(),
            path: project_target.to_string_lossy().into_owned(),
            kind: DevItemKind::ProjectArtifact,
        },
        DevTrashRequest {
            id: "old-temp-id".into(),
            path: old_temp.to_string_lossy().into_owned(),
            kind: DevItemKind::TempEntry,
        },
    ];

    #[cfg(unix)]
    {
        snap_items.push(make_item(
            "sym-id",
            &symlink_path,
            DevItemKind::ProjectArtifact,
            DevSafety::Safe,
        ));
        requests.push(DevTrashRequest {
            id: "sym-id".into(),
            path: symlink_path.to_string_lossy().into_owned(),
            kind: DevItemKind::ProjectArtifact,
        });
    }

    let registry = snap_items.clone();
    *LATEST_DEV_SCAN.lock().unwrap_or_else(|e| e.into_inner()) = Some(DevScanSnapshot {
        items: snap_items,
        scanned_at: 1_700_000_000,
    });

    let env = DevEnv {
        claude_config_dir: Some(claude_config),
        ..empty_env(now_secs() + 3600)
    };

    let mut moved = Vec::new();
    let lookup = |id: &str| registry.iter().find(|item| item.id == id).cloned();
    let outcomes = trash::trash_dev_items_with(&requests, &env, &lookup, |path| {
        moved.push(path.to_path_buf());
        Ok(TrashOutcome {
            original_path: path.to_string_lossy().into_owned(),
            trash_path: "/trash/mock".into(),
            freed_bytes: 1,
            put_back: true,
        })
    });
    prune_trashed_from_snapshot(&outcomes);

    let by_id: HashMap<&str, &Result<TrashOutcome, String>> = outcomes
        .iter()
        .map(|o| (o.id.as_str(), &o.result))
        .collect();

    assert!(by_id["active-id"].is_err());
    assert!(by_id["docker-id"].is_err());
    assert!(by_id["target-id"].is_ok());
    assert!(by_id["old-temp-id"].is_ok());
    #[cfg(unix)]
    assert!(by_id["sym-id"].is_err());

    assert_eq!(moved, vec![project_target.clone(), old_temp.clone()]);

    let remaining_ids: Vec<String> = latest_dev_snapshot()
        .unwrap()
        .items
        .into_iter()
        .map(|i| i.id)
        .collect();
    assert!(remaining_ids.contains(&"active-id".to_string()));
    assert!(remaining_ids.contains(&"docker-id".to_string()));
    #[cfg(unix)]
    assert!(remaining_ids.contains(&"sym-id".to_string()));
    assert!(!remaining_ids.contains(&"target-id".to_string()));
    assert!(!remaining_ids.contains(&"old-temp-id".to_string()));

    let _ = fs::remove_dir_all(&root);
}

const SESSION_A: &str = "aaaaaaaa-0000-4000-8000-000000000001";
const SESSION_B: &str = "aaaaaaaa-0000-4000-8000-000000000002";

/// A clock far enough ahead that files written by the test count as old.
fn later() -> u64 {
    now_secs() + 5 * 86_400
}

fn detect(env: &DevEnv) -> Vec<DevItem> {
    temp::detect_temp(env, &DevScanConfig::default(), &|| false)
}

/// An environment whose `CLAUDE_CODE_TMPDIR` is `<root>/claude-tmp`, with one project folder.
fn session_env(root: &Path) -> (DevEnv, PathBuf) {
    let claude_tmp = root.join("claude-tmp");
    let project = claude_tmp.join("-Users-alice-demo");
    fs::create_dir_all(&project).unwrap();
    let env = DevEnv {
        claude_tmp_dir: Some(claude_tmp),
        claude_config_dir: Some(root.join("claude-config")),
        ..empty_env(later())
    };
    (env, project)
}

fn session_named<'a>(items: &'a [DevItem], id: &str) -> &'a DevItem {
    items
        .iter()
        .find(|item| matches!(&item.kind, DevItemKind::ClaudeTempSession { session_id } if session_id == id))
        .unwrap_or_else(|| panic!("missing session {id} in {items:?}"))
}

fn set_mtime(path: &Path, secs: u64) {
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(UNIX_EPOCH + std::time::Duration::from_secs(secs))
        .unwrap();
}

fn try_trash(item: &DevItem, env: &DevEnv) -> Result<TrashOutcome, String> {
    let request = DevTrashRequest {
        id: item.id.clone(),
        path: item.path.clone().unwrap(),
        kind: item.kind.clone(),
    };
    let lookup = |id: &str| (id == item.id).then(|| item.clone());
    trash::trash_dev_items_with(&[request], env, &lookup, |path| {
        Ok(TrashOutcome {
            original_path: path.to_string_lossy().into_owned(),
            trash_path: "/trash/mock".into(),
            freed_bytes: 1,
            put_back: true,
        })
    })
    .remove(0)
    .result
}

fn plain_item(path: &Path, kind: DevItemKind, safety: DevSafety) -> DevItem {
    let path = path.to_string_lossy().into_owned();
    DevItem {
        id: path.clone(),
        group: DevGroup::TempFiles,
        kind,
        title: String::new(),
        subtitle: String::new(),
        explanation: String::new(),
        path: Some(path),
        safety,
        command: None,
        allocated_bytes: None,
        reclaimable: ReclaimableSize::Measuring,
        modified: None,
        evidence: None,
    }
}

#[test]
fn finds_sessions_in_shared_tmp_without_the_override_and_skips_the_root() {
    let root = make_temp_root("shared-tmp");
    let shared = root.join("shared");
    // Ownership is checked against the uid, so use the real one.
    let uid = owner_uid(&root);
    let claude_root = shared.join(match uid {
        Some(uid) => format!("claude-{uid}"),
        None => "claude".into(),
    });
    let project = claude_root.join("-Users-alice-demo");
    write_sized(&project.join(SESSION_A).join("scratchpad").join("f"), 10);
    // Neither non-UUID folders nor their contents are sessions.
    write_sized(
        &claude_root
            .join("bash-edit-diff")
            .join("abc123")
            .join("HEAD"),
        10,
    );
    write_sized(&project.join("not-a-session").join("f"), 10);
    // Empty sessions are dropped.
    fs::create_dir_all(project.join(SESSION_B).join("scratchpad")).unwrap();

    let env = DevEnv {
        temp_dir: Some(shared.clone()),
        shared_tmp: Some(shared),
        uid,
        ..empty_env(later())
    };

    let items = detect(&env);
    assert_eq!(items.len(), 1, "{items:?}");
    session_named(&items, SESSION_A);

    let _ = fs::remove_dir_all(&root);
}

fn owner_uid(_path: &Path) -> Option<u32> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some(fs::metadata(_path).unwrap().uid())
    }
    #[cfg(not(unix))]
    {
        None
    }
}

#[test]
fn override_dir_prefers_the_per_user_child() {
    let root = make_temp_root("override");
    let claude_tmp = root.join("override");
    let child = claude_tmp.join(if cfg!(windows) { "claude" } else { "claude-7" });
    fs::create_dir_all(&child).unwrap();
    let env = DevEnv {
        claude_tmp_dir: Some(claude_tmp.clone()),
        uid: Some(7),
        ..empty_env(now_secs())
    };
    assert_eq!(temp::claude_temp_roots(&env), vec![child.clone()]);
    fs::remove_dir(&child).unwrap();
    assert_eq!(temp::claude_temp_roots(&env), vec![claude_tmp]);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn any_git_data_or_incomplete_inspection_is_never_safe() {
    let root = make_temp_root("git-shapes");
    let (env, project) = session_env(&root);
    let session = |n: usize| {
        project
            .join(format!("bbbbbbbb-0000-4000-8000-00000000000{n}"))
            .join("scratchpad")
    };

    // Submodule file, unparsable file, bare repository, and a tree deeper than the limit.
    write_sized(&session(1).join("r").join(".git"), 0);
    fs::write(
        session(1).join("r").join(".git"),
        "gitdir: ../.git/modules/r",
    )
    .unwrap();
    write_sized(&session(2).join("r").join(".git"), 5);
    let bare = session(3).join("bare.git");
    write_sized(&bare.join("HEAD"), 5);
    fs::create_dir_all(bare.join("objects")).unwrap();
    fs::create_dir_all(bare.join("refs")).unwrap();
    let mut deep = session(4);
    for _ in 0..70 {
        deep = deep.join("d");
    }
    write_sized(&deep.join("f"), 1);

    let items = detect(&env);
    assert_eq!(items.len(), 4, "{items:?}");
    for item in &items {
        assert_eq!(item.safety, DevSafety::Review, "{item:?}");
        assert!(!item.explanation.contains("No uncommitted"), "{item:?}");
    }
    assert!(
        items
            .iter()
            .any(|item| item.explanation.contains("could not look through all"))
    );

    let _ = fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn unreadable_folders_and_git_symlinks_are_never_safe() {
    use std::os::unix::fs::PermissionsExt;

    let root = make_temp_root("unreadable");
    let (env, project) = session_env(&root);
    let locked = project.join(SESSION_A).join("locked");
    write_sized(&locked.join("f"), 1);
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let linked = project.join(SESSION_B).join("r");
    fs::create_dir_all(&linked).unwrap();
    std::os::unix::fs::symlink(&root, linked.join(".git")).unwrap();

    let readable_anyway = fs::read_dir(&locked).is_ok();
    let items = detect(&env);
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();

    if !readable_anyway {
        assert_eq!(session_named(&items, SESSION_A).safety, DevSafety::Review);
    }
    assert_eq!(session_named(&items, SESSION_B).safety, DevSafety::Review);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn deep_recent_files_block_detection_and_trashing() {
    let root = make_temp_root("deep-recent");
    let (env, project) = session_env(&root);
    let session = project.join(SESSION_A);
    let deep = session
        .join("tasks")
        .join("a")
        .join("b")
        .join("c")
        .join("f");
    write_sized(&deep, 10);

    let items = detect(&env);
    let item = session_named(&items, SESSION_A);
    assert_eq!(item.safety, DevSafety::Safe);
    assert!(try_trash(item, &env).is_ok());

    // Editing a deep file changes no directory's modification time.
    set_mtime(&deep, env.now_secs - 60);
    assert!(try_trash(item, &env).is_err());
    assert_eq!(
        session_named(&detect(&env), SESSION_A).safety,
        DevSafety::InUse
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn trash_rechecks_git_and_active_sessions() {
    let root = make_temp_root("recheck");
    let (env, project) = session_env(&root);
    let session = project.join(SESSION_A);
    write_sized(&session.join("tasks").join("f"), 10);
    let item = session_named(&detect(&env), SESSION_A).clone();
    assert_eq!(item.safety, DevSafety::Safe);

    let dot_git = session.join("scratchpad").join(".git");
    fs::create_dir_all(&dot_git).unwrap();
    assert!(try_trash(&item, &env).is_err());
    fs::remove_dir(&dot_git).unwrap();
    assert!(try_trash(&item, &env).is_ok());

    // Appearing loose original file also blocks trashing an item that was scanned as Safe.
    let loose = session.join("scratchpad").join("notes.md");
    fs::write(&loose, b"keep me").unwrap();
    assert!(try_trash(&item, &env).is_err());
    fs::remove_file(&loose).unwrap();
    assert!(try_trash(&item, &env).is_ok());

    let sessions = root.join("claude-config").join("sessions");
    fs::create_dir_all(&sessions).unwrap();
    fs::write(
        sessions.join("s.json"),
        format!(
            r#"{{"sessionId":"{SESSION_A}","pid":{}}}"#,
            std::process::id()
        ),
    )
    .unwrap();
    assert!(try_trash(&item, &env).is_err());

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn trash_refuses_unknown_unselectable_and_stale_requests() {
    let root = make_temp_root("untrusted");
    let env = empty_env(later());
    let target = root.join("proj").join("target");
    fs::create_dir_all(target.join("debug")).unwrap();
    let manifest = root.join("proj").join("Cargo.toml");
    fs::write(&manifest, "[package]\n").unwrap();

    let item = plain_item(&target, DevItemKind::ProjectArtifact, DevSafety::Safe);
    assert!(try_trash(&item, &env).is_ok());

    for kind in [DevItemKind::AiToolKeep, DevItemKind::GitWorktree] {
        let item = plain_item(&target, kind, DevSafety::Safe);
        assert!(try_trash(&item, &env).is_err());
    }
    let kept = plain_item(&target, DevItemKind::ProjectArtifact, DevSafety::Keep);
    assert!(try_trash(&kept, &env).is_err());

    // Not discovered at all, or discovered as something else.
    let request = DevTrashRequest {
        id: item.id.clone(),
        path: item.path.clone().unwrap(),
        kind: DevItemKind::PackageCache,
    };
    for found in [None, Some(item.clone())] {
        let outcomes = trash::trash_dev_items_with(
            std::slice::from_ref(&request),
            &env,
            &|_| found.clone(),
            |_| panic!("must not move"),
        );
        assert!(outcomes[0].result.is_err());
    }

    fs::remove_file(&manifest).unwrap();
    assert!(try_trash(&item, &env).is_err());

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn trash_refuses_recently_changed_history_and_temp_trees() {
    let root = make_temp_root("history");
    let dir = root.join("history");
    let deep = dir.join("a").join("b").join("log");
    write_sized(&deep, 10);
    let history = plain_item(&dir, DevItemKind::AiToolHistory, DevSafety::Review);
    let temp = plain_item(&dir, DevItemKind::TempEntry, DevSafety::Review);

    let env = empty_env(later());
    assert!(try_trash(&history, &env).is_ok());
    assert!(try_trash(&temp, &env).is_ok());

    set_mtime(&deep, env.now_secs - 60);
    assert!(try_trash(&history, &env).is_err());
    assert!(try_trash(&temp, &env).is_err());

    // A file that changed after the scan, even if not within the last day.
    let mut file = plain_item(&deep, DevItemKind::AiToolHistory, DevSafety::Review);
    file.modified = Some(env.now_secs - 10 * 86_400);
    set_mtime(&deep, env.now_secs - 2 * 86_400);
    assert!(try_trash(&file, &env).is_err());

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn only_exact_cache_names_without_projects_are_safe() {
    let root = make_temp_root("cache-names");
    let tmp = root.join("tmp");
    for name in [
        "node-compile-cache",
        "v8-compile-cache-501",
        "tsx-501",
        "pytest-of-alice",
        "metro-cache",
        "turbo-myproject",
        "esbuild-x",
        "tsx-myproject",
        "metro-cache-copy",
    ] {
        write_sized(&tmp.join(name).join("f"), 1);
    }
    write_sized(&tmp.join("tsx-7").join("package.json"), 1);
    write_sized(&tmp.join("pytest-of-bob").join(".git").join("HEAD"), 1);

    let env = DevEnv {
        temp_dir: Some(tmp),
        ..empty_env(later())
    };
    let mut safe: Vec<String> = detect(&env)
        .into_iter()
        .filter(|item| item.safety == DevSafety::Safe)
        .map(|item| item.title)
        .collect();
    safe.sort();
    assert_eq!(
        safe,
        [
            "metro-cache",
            "node-compile-cache",
            "pytest-of-alice",
            "tsx-501",
            "v8-compile-cache-501"
        ]
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn session_explanation_reports_unpushed_commits_and_stashes() {
    let root = make_temp_root("git-work");
    let (env, project) = session_env(&root);
    let repo = project.join(SESSION_A).join("repo");
    fs::create_dir_all(&repo).unwrap();
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(["-c", "commit.gpgsign=false", "-C"])
            .arg(&repo)
            .args(args)
            .output()
            .is_ok_and(|out| out.status.success())
    };
    if !git(&["init", "-q"]) {
        return;
    }
    fs::write(repo.join("f"), "one").unwrap();
    assert!(git(&["add", "f"]));
    assert!(git(&["commit", "-qm", "one"]));
    fs::write(repo.join("f"), "two").unwrap();
    assert!(git(&["stash", "-q"]));

    let items = detect(&env);
    let item = session_named(&items, SESSION_A);
    assert_eq!(item.safety, DevSafety::Review);
    assert!(
        item.explanation
            .contains("commits that are not on any remote, stashes"),
        "{}",
        item.explanation
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn cancelled_temp_detection_finds_nothing() {
    let root = make_temp_root("cancel-temp");
    let (env, project) = session_env(&root);
    write_sized(&project.join(SESSION_A).join("f"), 1);
    let env = DevEnv {
        temp_dir: Some(root.clone()),
        ..env
    };
    assert!(temp::detect_temp(&env, &DevScanConfig::default(), &|| true).is_empty());

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn small_sessions_stay_out_of_the_snapshot_but_registry_allows_trash_after_stop() {
    let _lock = SNAPSHOT_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let root = make_temp_root("small-session");
    let (env, project) = session_env(&root);
    write_sized(&project.join(SESSION_A).join("f"), 16);
    let config = DevScanConfig::default();
    let id = project.join(SESSION_A).to_string_lossy().into_owned();

    // Registered as soon as discovered, even when the listener then stops the scan.
    scan_developer_with(
        &env,
        &config,
        &CacheOverrides::default(),
        &|| false,
        true,
        |_| false,
    )
    .unwrap();
    assert!(discovered_item(&id).is_some());

    scan_developer_with(
        &env,
        &config,
        &CacheOverrides::default(),
        &|| false,
        true,
        |_| true,
    )
    .unwrap();
    let snapshot = latest_dev_snapshot().unwrap();
    assert!(snapshot.items.iter().all(|item| item.id != id));

    let _ = fs::remove_dir_all(&root);
}
