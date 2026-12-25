use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use super::caches::CacheOverrides;
use super::{
    DevEnv, DevGroup, DevItemKind, DevSafety, DevScanConfig, DevScanEvent, DevScanSnapshot,
    DevTrashRequest, LATEST_DEV_SCAN, ReclaimableSize, latest_dev_snapshot,
    prune_trashed_from_snapshot, scan_developer_with, trash,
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

    // Claude temp sessions: one active (our PID), one old clean session.
    let proj_tmp = claude_tmp.join("-Users-alice-projects-demo");
    let active_sess = proj_tmp.join("sess-active");
    let old_sess = proj_tmp.join("sess-old");
    write_sized(&active_sess.join("scratch.bin"), 64 * 1024);
    write_sized(&old_sess.join("scratch.bin"), 64 * 1024);
    fs::write(
        claude_config.join("sessions").join("active.json"),
        format!(
            r#"{{"sessionId":"sess-active","pid":{}}}"#,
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
    fs::write(
        worktree.join(".git"),
        "gitdir: /repo/.git/worktrees/demo-wt\n",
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
    fs::create_dir_all(&project_target).unwrap();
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

    let make_item = |id: &str, path: &Path, kind: DevItemKind, safety: DevSafety| super::DevItem {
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
        // Prune by path even when request id differs from snapshot item id.
        DevTrashRequest {
            id: "different-id".into(),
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

    *LATEST_DEV_SCAN.lock().unwrap_or_else(|e| e.into_inner()) = Some(DevScanSnapshot {
        items: snap_items,
        scanned_at: 1_700_000_000,
    });

    let env = DevEnv {
        claude_config_dir: Some(claude_config),
        ..empty_env(now_secs() + 3600)
    };

    let mut moved = Vec::new();
    let outcomes = trash::trash_dev_items_with(&requests, &env, |path| {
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
    assert!(by_id["different-id"].is_ok());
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
