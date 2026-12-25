use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{ElementId, Entity, TestAppContext, VisualTestContext};
use storage_saver_core::dev::{
    DevGroup, DevItem, DevItemKind, DevSafety, DevScanConfig, DevScanEvent, DevTrashOutcome,
    DevTrashRequest, DockerItem, DockerItemKind, DockerRemoveBatchResult, DockerRemoveOutcome,
    DockerRemoveRequest, DockerSection, DockerSnapshot, DockerState, ReclaimableSize,
};
use storage_saver_core::scan::TrashOutcome;

use super::scan::walk;
use super::view::{CleanupMode, DeveloperView};
use crate::test_support::{FakeBackend, open_view};

const MB: u64 = 1024 * 1024;
const EXISTING_FILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml");
const MISSING_FILE: &str = "/no/such/dev-cleanup-path";

type View = Entity<DeveloperView>;

fn item(
    id: &str,
    group: DevGroup,
    kind: DevItemKind,
    safety: DevSafety,
    path: Option<&str>,
) -> DevItem {
    DevItem {
        id: id.into(),
        group,
        kind,
        title: id.into(),
        subtitle: format!("subtitle for {id}"),
        explanation: format!("explanation for {id}"),
        path: path.map(Into::into),
        safety,
        command: None,
        allocated_bytes: None,
        reclaimable: ReclaimableSize::NotApplicable,
        modified: None,
    }
}

fn sized(mut dev: DevItem, bytes: u64, reclaimable: ReclaimableSize) -> DevItem {
    dev.allocated_bytes = Some(bytes);
    dev.reclaimable = reclaimable;
    dev
}

fn with_command(mut dev: DevItem, command: &str) -> DevItem {
    dev.command = Some(command.into());
    dev
}

fn measuring(mut dev: DevItem) -> DevItem {
    dev.reclaimable = ReclaimableSize::Measuring;
    dev
}

fn open<'a>(
    backend: &Arc<FakeBackend>,
    cx: &'a mut TestAppContext,
) -> (View, &'a mut VisualTestContext) {
    open_view(backend.clone(), "/Users/me", cx, DeveloperView::new)
}

fn click(id: impl Into<ElementId>, cx: &mut VisualTestContext) {
    let id = id.into();
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.click(id, cx);
    });
    cx.run_until_parked();
}

fn click_group(group: DevGroup, cx: &mut VisualTestContext) {
    click(group.id(), cx);
}

fn record_reveals(view: &View, cx: &mut VisualTestContext) -> Rc<RefCell<Vec<String>>> {
    let shown = Rc::new(RefCell::new(Vec::new()));
    let record = shown.clone();
    view.update(cx, |view, _| {
        view.show_file = Rc::new(move |path: &Path, _| {
            record.borrow_mut().push(path.display().to_string());
        });
    });
    shown
}

fn group_ids(view: &View, group: DevGroup, cx: &VisualTestContext) -> Vec<String> {
    view.read_with(cx, |view, cx| {
        view.scan
            .read(cx)
            .group_items(group)
            .into_iter()
            .map(|item| item.id.clone())
            .collect()
    })
}

fn group_total(view: &View, group: DevGroup, cx: &VisualTestContext) -> u64 {
    view.read_with(cx, |view, cx| view.scan.read(cx).group_total(group))
}

fn selected_ids(view: &View, cx: &VisualTestContext) -> Vec<String> {
    view.read_with(cx, |view, _| {
        let mut ids: Vec<String> = view.selected.iter().cloned().collect();
        ids.sort();
        ids
    })
}

fn mode(view: &View, cx: &VisualTestContext) -> CleanupMode {
    view.read_with(cx, |view, _| view.mode)
}

#[gpui_kit::test]
fn auto_scans_streams_sorts_totals_and_filters_small_temp_entries(cx: &mut TestAppContext) {
    let synthetic_keep = item(
        "keep-synthetic",
        DevGroup::TempFiles,
        DevItemKind::AiToolKeep,
        DevSafety::Keep,
        None,
    );
    let small_temp = measuring(item(
        "temp-small",
        DevGroup::TempFiles,
        DevItemKind::TempEntry,
        DevSafety::Safe,
        Some("/tmp/tiny.tmp"),
    ));
    let medium_temp = measuring(item(
        "temp-med",
        DevGroup::TempFiles,
        DevItemKind::TempEntry,
        DevSafety::Safe,
        Some("/tmp/medium.tmp"),
    ));
    let large_claude = measuring(item(
        "claude-large",
        DevGroup::TempFiles,
        DevItemKind::ClaudeTempSession {
            session_id: "abc".into(),
        },
        DevSafety::Review,
        Some("/tmp/claude/abc"),
    ));
    let backend = Arc::new(FakeBackend {
        dev_events: vec![
            DevScanEvent::Discovered {
                items: vec![
                    synthetic_keep,
                    small_temp.clone(),
                    medium_temp.clone(),
                    large_claude,
                ],
            },
            DevScanEvent::Sized {
                id: "temp-small".into(),
                allocated_bytes: 512,
                reclaimable: ReclaimableSize::AtLeast(512),
            },
            DevScanEvent::Sized {
                id: "temp-med".into(),
                allocated_bytes: 3 * MB,
                reclaimable: ReclaimableSize::AtLeast(3 * MB),
            },
            DevScanEvent::Sized {
                id: "claude-large".into(),
                allocated_bytes: 10 * MB,
                reclaimable: ReclaimableSize::AtLeast(10 * MB),
            },
            DevScanEvent::Sized {
                id: "keep-synthetic".into(),
                allocated_bytes: 99 * MB,
                reclaimable: ReclaimableSize::NotApplicable,
            },
            DevScanEvent::Done,
        ],
        ..Default::default()
    });

    let (view, cx) = open(&backend, cx);
    assert_eq!(backend.dev_scans.load(Ordering::Relaxed), 1);
    assert_eq!(
        group_ids(&view, DevGroup::TempFiles, cx),
        ["claude-large", "temp-med", "keep-synthetic"],
        "largest allocated first, small TempEntry filtered out, synthetic Keep last"
    );
    assert_eq!(
        group_total(&view, DevGroup::TempFiles, cx),
        10 * MB + 3 * MB + 99 * MB
    );
    assert!(view.read_with(cx, |view, cx| view.scan.read(cx).scanned()));

    // Verify incremental streaming via apply after start.
    view.update(cx, |view, cx| {
        let scan = view.scan.clone();
        scan.update(cx, |scan, _| {
            scan.items.clear();
            scan.apply(DevScanEvent::Discovered {
                items: vec![small_temp, medium_temp],
            });
            scan.apply(DevScanEvent::Sized {
                id: "temp-small".into(),
                allocated_bytes: DevScanConfig::default().temp_min_bytes - 1,
                reclaimable: ReclaimableSize::AtLeast(100),
            });
            scan.apply(DevScanEvent::Sized {
                id: "temp-med".into(),
                allocated_bytes: 2 * MB,
                reclaimable: ReclaimableSize::AtLeast(2 * MB),
            });
        });
    });
    assert_eq!(group_ids(&view, DevGroup::TempFiles, cx), ["temp-med"]);
    assert_eq!(group_total(&view, DevGroup::TempFiles, cx), 2 * MB);
}

#[gpui_kit::test]
fn switching_groups_clears_transient_state_and_resets_confirm_and_done(cx: &mut TestAppContext) {
    let backend = Arc::new(FakeBackend {
        dev_events: vec![
            DevScanEvent::Discovered {
                items: vec![
                    sized(
                        item(
                            "temp-1",
                            DevGroup::TempFiles,
                            DevItemKind::TempEntry,
                            DevSafety::Safe,
                            Some("/tmp/temp-1"),
                        ),
                        4 * MB,
                        ReclaimableSize::AtLeast(4 * MB),
                    ),
                    with_command(
                        sized(
                            item(
                                "cache-1",
                                DevGroup::PackageCaches,
                                DevItemKind::PackageCache,
                                DevSafety::Command,
                                Some("/Users/me/.pnpm"),
                            ),
                            8 * MB,
                            ReclaimableSize::NotApplicable,
                        ),
                        "pnpm store prune",
                    ),
                ],
            },
            DevScanEvent::Done,
        ],
        ..Default::default()
    });

    let (view, cx) = open(&backend, cx);
    click(("expand", 0usize), cx);
    view.update(cx, |view, cx| {
        view.copied_id = Some("temp-1".into());
        view.reveal_error = Some("missing".into());
        view.mode = CleanupMode::Confirm;
        cx.notify();
    });

    click_group(DevGroup::PackageCaches, cx);
    view.read_with(cx, |view, _| {
        assert_eq!(view.group, DevGroup::PackageCaches);
        assert_eq!(view.expanded, None);
        assert_eq!(view.copied_id, None);
        assert_eq!(view.reveal_error, None);
        assert_eq!(view.mode, CleanupMode::Idle);
    });

    click(("expand", 0usize), cx);
    click(("copy-cmd", 0usize), cx);
    view.update(cx, |view, cx| {
        view.mode = CleanupMode::Done {
            moved: 1,
            failed: 0,
            freed_floor: 4 * MB,
        };
        cx.notify();
    });

    click_group(DevGroup::TempFiles, cx);
    view.read_with(cx, |view, _| {
        assert_eq!(view.group, DevGroup::TempFiles);
        assert_eq!(view.expanded, None);
        assert_eq!(view.copied_id, None);
        assert_eq!(view.mode, CleanupMode::Idle);
    });
}

#[gpui_kit::test]
fn drawer_reveal_and_copy_command_actions(cx: &mut TestAppContext) {
    let backend = Arc::new(FakeBackend {
        dev_events: vec![
            DevScanEvent::Discovered {
                items: vec![
                    sized(
                        item(
                            "temp-exists",
                            DevGroup::TempFiles,
                            DevItemKind::TempEntry,
                            DevSafety::Safe,
                            Some(EXISTING_FILE),
                        ),
                        5 * MB,
                        ReclaimableSize::AtLeast(5 * MB),
                    ),
                    sized(
                        item(
                            "temp-missing",
                            DevGroup::TempFiles,
                            DevItemKind::TempEntry,
                            DevSafety::Safe,
                            Some(MISSING_FILE),
                        ),
                        2 * MB,
                        ReclaimableSize::AtLeast(2 * MB),
                    ),
                    with_command(
                        sized(
                            item(
                                "pnpm-cache",
                                DevGroup::PackageCaches,
                                DevItemKind::PackageCache,
                                DevSafety::Command,
                                Some("/Users/me/.pnpm-store"),
                            ),
                            20 * MB,
                            ReclaimableSize::NotApplicable,
                        ),
                        "pnpm store prune",
                    ),
                ],
            },
            DevScanEvent::Done,
        ],
        ..Default::default()
    });

    let (view, cx) = open(&backend, cx);
    let shown = record_reveals(&view, cx);

    // Existing file calls show_file spy without setting reveal_error.
    click(("expand", 0usize), cx);
    click(("reveal", 0usize), cx);
    assert_eq!(*shown.borrow(), [EXISTING_FILE]);
    assert_eq!(
        view.read_with(cx, |view, _| view.reveal_error.clone()),
        None
    );

    // Missing file sets reveal_error and does not call show_file.
    click(("expand", 1usize), cx);
    click(("reveal", 1usize), cx);
    assert_eq!(*shown.borrow(), [EXISTING_FILE]);
    assert!(
        view.read_with(cx, |view, _| view.reveal_error.is_some()),
        "expected reveal_error for missing path"
    );

    // Command item copies command to clipboard and sets copied_id.
    click_group(DevGroup::PackageCaches, cx);
    click(("expand", 0usize), cx);
    click(("copy-cmd", 0usize), cx);
    assert_eq!(
        view.read_with(cx, |view, _| view.copied_id.as_deref().map(str::to_string)),
        Some("pnpm-cache".to_string())
    );
    let clipboard = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(clipboard.as_deref(), Some("pnpm store prune"));
}

#[gpui_kit::test]
fn select_safe_only_selects_unmoved_safe_items_in_current_group(cx: &mut TestAppContext) {
    let backend = Arc::new(FakeBackend {
        dev_events: vec![
            DevScanEvent::Discovered {
                items: vec![
                    sized(
                        item(
                            "safe-unmoved",
                            DevGroup::TempFiles,
                            DevItemKind::TempEntry,
                            DevSafety::Safe,
                            Some("/tmp/safe-1"),
                        ),
                        10 * MB,
                        ReclaimableSize::AtLeast(10 * MB),
                    ),
                    sized(
                        item(
                            "safe-moved",
                            DevGroup::TempFiles,
                            DevItemKind::TempEntry,
                            DevSafety::Safe,
                            Some("/tmp/safe-2"),
                        ),
                        9 * MB,
                        ReclaimableSize::AtLeast(9 * MB),
                    ),
                    sized(
                        item(
                            "review",
                            DevGroup::TempFiles,
                            DevItemKind::TempEntry,
                            DevSafety::Review,
                            Some("/tmp/review"),
                        ),
                        8 * MB,
                        ReclaimableSize::UpTo(8 * MB),
                    ),
                    with_command(
                        sized(
                            item(
                                "command",
                                DevGroup::TempFiles,
                                DevItemKind::PackageCache,
                                DevSafety::Command,
                                Some("/tmp/cmd"),
                            ),
                            7 * MB,
                            ReclaimableSize::NotApplicable,
                        ),
                        "tool prune",
                    ),
                    sized(
                        item(
                            "in-use",
                            DevGroup::TempFiles,
                            DevItemKind::ClaudeTempSession {
                                session_id: "live".into(),
                            },
                            DevSafety::InUse,
                            Some("/tmp/in-use"),
                        ),
                        6 * MB,
                        ReclaimableSize::NotApplicable,
                    ),
                    item(
                        "keep",
                        DevGroup::TempFiles,
                        DevItemKind::AiToolKeep,
                        DevSafety::Keep,
                        None,
                    ),
                    sized(
                        item(
                            "other-group-safe",
                            DevGroup::Projects,
                            DevItemKind::ProjectArtifact,
                            DevSafety::Safe,
                            Some("/Users/me/proj/target"),
                        ),
                        50 * MB,
                        ReclaimableSize::AtLeast(50 * MB),
                    ),
                ],
            },
            DevScanEvent::Done,
        ],
        ..Default::default()
    });

    let (view, cx) = open(&backend, cx);
    // Mark "safe-moved" as already moved.
    view.update(cx, |view, cx| {
        let scan = view.scan.clone();
        scan.update(cx, |scan, cx| {
            scan.record_trash_outcomes(
                &[DevTrashOutcome {
                    id: "safe-moved".into(),
                    path: "/tmp/safe-2".into(),
                    result: Ok(TrashOutcome {
                        original_path: "/tmp/safe-2".into(),
                        trash_path: "/.Trash/safe-2".into(),
                        freed_bytes: 9 * MB,
                        put_back: true,
                    }),
                }],
                cx,
            );
        });
    });

    click("select-safe", cx);
    assert_eq!(selected_ids(&view, cx), ["safe-unmoved"]);
}

#[gpui_kit::test]
fn multi_select_trash_cancel_confirm_and_partial_failure(cx: &mut TestAppContext) {
    let backend = Arc::new(FakeBackend {
        dev_events: vec![
            DevScanEvent::Discovered {
                items: vec![
                    sized(
                        item(
                            "safe-item",
                            DevGroup::TempFiles,
                            DevItemKind::TempEntry,
                            DevSafety::Safe,
                            Some("/tmp/safe-item"),
                        ),
                        6 * MB,
                        ReclaimableSize::AtLeast(4 * MB),
                    ),
                    sized(
                        item(
                            "review-item",
                            DevGroup::TempFiles,
                            DevItemKind::ClaudeTempSession {
                                session_id: "old".into(),
                            },
                            DevSafety::Review,
                            Some("/tmp/review-item"),
                        ),
                        5 * MB,
                        ReclaimableSize::UpTo(3 * MB),
                    ),
                ],
            },
            DevScanEvent::Done,
        ],
        ..Default::default()
    });

    let (view, cx) = open(&backend, cx);
    assert_eq!(group_total(&view, DevGroup::TempFiles, cx), 11 * MB);

    // Select both Safe (row 0, 6 MB) and Review (row 1, 5 MB).
    click(("select", 0usize), cx);
    click(("select", 1usize), cx);
    assert_eq!(selected_ids(&view, cx), ["review-item", "safe-item"]);

    // Ask -> Cancel returns to Idle without calling trash_dev_items.
    click("ask-trash", cx);
    assert_eq!(mode(&view, cx), CleanupMode::Confirm);
    click("cancel-trash", cx);
    assert_eq!(mode(&view, cx), CleanupMode::Idle);
    assert!(backend.dev_trash_requests.lock().unwrap().is_empty());

    // Configure partial failure: safe-item succeeds, review-item fails.
    *backend.dev_trash_outcomes.lock().unwrap() = Some(vec![
        DevTrashOutcome {
            id: "safe-item".into(),
            path: "/tmp/safe-item".into(),
            result: Ok(TrashOutcome {
                original_path: "/tmp/safe-item".into(),
                trash_path: "/.Trash/safe-item".into(),
                freed_bytes: 99 * MB, // conservative floor should be used, not this
                put_back: true,
            }),
        },
        DevTrashOutcome {
            id: "review-item".into(),
            path: "/tmp/review-item".into(),
            result: Err("Permission denied".into()),
        },
    ]);

    click("ask-trash", cx);
    assert_eq!(mode(&view, cx), CleanupMode::Confirm);
    click("confirm-trash", cx);

    // Exact requests sent to backend.
    let requests = backend.dev_trash_requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0],
        vec![
            DevTrashRequest {
                id: "safe-item".into(),
                path: "/tmp/safe-item".into(),
                kind: DevItemKind::TempEntry,
            },
            DevTrashRequest {
                id: "review-item".into(),
                path: "/tmp/review-item".into(),
                kind: DevItemKind::ClaudeTempSession {
                    session_id: "old".into(),
                },
            },
        ]
    );
    drop(requests);

    // Partial success recorded accurately.
    assert_eq!(
        mode(&view, cx),
        CleanupMode::Done {
            moved: 1,
            failed: 1,
            freed_floor: 4 * MB,
        }
    );
    assert_eq!(selected_ids(&view, cx), ["review-item"]);
    assert_eq!(group_total(&view, DevGroup::TempFiles, cx), 5 * MB);
    view.read_with(cx, |view, cx| {
        let scan = view.scan.read(cx);
        assert!(scan.is_moved("safe-item"));
        assert!(!scan.is_moved("review-item"));
        assert_eq!(scan.move_error("review-item"), Some("Permission denied"));
    });
}

#[test]
fn walk_stops_backend_when_event_receiver_is_dropped() {
    let backend = Arc::new(FakeBackend {
        dev_events: vec![
            DevScanEvent::Discovered {
                items: vec![sized(
                    item(
                        "a",
                        DevGroup::TempFiles,
                        DevItemKind::TempEntry,
                        DevSafety::Safe,
                        Some("/tmp/a"),
                    ),
                    2 * MB,
                    ReclaimableSize::AtLeast(2 * MB),
                )],
            },
            DevScanEvent::Done,
        ],
        ..Default::default()
    });

    // Bounded(1): first event succeeds, second fails and triggers stop_developer_scan.
    let (events, _received) = async_channel::bounded(1);
    walk(&*backend, &DevScanConfig::default(), events).unwrap();
    assert!(backend.dev_stops.load(Ordering::Relaxed) >= 1);

    // Already-closed channel does not start a scan at all.
    let backend = Arc::new(FakeBackend::default());
    let (events, received) = async_channel::unbounded();
    drop(received);
    walk(&*backend, &DevScanConfig::default(), events).unwrap();
    assert_eq!(backend.dev_scans.load(Ordering::Relaxed), 0);
}

#[gpui_kit::test]
fn docker_stopped_shows_disk_size_and_opens_docker(cx: &mut TestAppContext) {
    let backend = Arc::new(FakeBackend {
        docker_snapshot: Some(DockerSnapshot {
            state: DockerState::Stopped {
                disk_image_bytes: Some(12 * MB),
                disk_image_path: Some("/mock/Docker.raw".into()),
            },
            scanned_at: 100,
        }),
        ..Default::default()
    });

    let (view, cx) = open(&backend, cx);
    assert_eq!(backend.docker_inspections.load(Ordering::Relaxed), 1);

    click_group(DevGroup::Docker, cx);
    assert_eq!(
        view.read_with(cx, |view, cx| view.scan.read(cx).docker_disk_bytes()),
        Some(12 * MB)
    );

    click("open-docker", cx);
    assert_eq!(backend.docker_opens.load(Ordering::Relaxed), 1);
    assert_eq!(
        view.read_with(cx, |view, _| view.open_docker_error.clone()),
        None
    );
}

#[gpui_kit::test]
fn docker_remote_context_disables_cleanup(cx: &mut TestAppContext) {
    let backend = Arc::new(FakeBackend {
        docker_snapshot: Some(DockerSnapshot {
            state: DockerState::RemoteContext {
                context: "prod-ssh".into(),
                host: "ssh://deploy@example.com".into(),
                disk_image_bytes: None,
                disk_image_path: None,
            },
            scanned_at: 100,
        }),
        ..Default::default()
    });

    let (view, cx) = open(&backend, cx);
    click_group(DevGroup::Docker, cx);

    view.read_with(cx, |view, cx| {
        assert!(view.scan.read(cx).docker_items().is_empty());
        assert!(view.docker_selected.is_empty());
    });
    cx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("open-docker").is_none());
        assert!(window.try_find("select-safe").is_none());
        assert!(window.try_find("refresh-docker").is_some());
    });
}

#[gpui_kit::test]
fn docker_running_select_safe_and_permanent_remove_flow(cx: &mut TestAppContext) {
    let items = vec![
        DockerItem {
            id: "docker:image:in-use".into(),
            section: DockerSection::Images,
            kind: DockerItemKind::Image {
                id: "in-use".into(),
            },
            title: "postgres:16".into(),
            subtitle: "Used by 1 container".into(),
            explanation: "In use.".into(),
            reference: Some("postgres:16".into()),
            safety: DevSafety::InUse,
            allocated_bytes: Some(400 * MB),
            reclaimable_bytes: Some(0),
        },
        DockerItem {
            id: "docker:image:unused".into(),
            section: DockerSection::Images,
            kind: DockerItemKind::Image {
                id: "unused".into(),
            },
            title: "node:20".into(),
            subtitle: "Not used".into(),
            explanation: "Unused image.".into(),
            reference: Some("node:20".into()),
            safety: DevSafety::Safe,
            allocated_bytes: Some(250 * MB),
            reclaimable_bytes: Some(200 * MB),
        },
        DockerItem {
            id: "docker:untagged-images".into(),
            section: DockerSection::Images,
            kind: DockerItemKind::UntaggedImages {
                ids: vec!["d1".into(), "d2".into()],
            },
            title: "2 untagged images".into(),
            subtitle: "Dangling layers".into(),
            explanation: "Untagged layers.".into(),
            reference: Some("<none>:<none>".into()),
            safety: DevSafety::Safe,
            allocated_bytes: Some(150 * MB),
            reclaimable_bytes: Some(150 * MB),
        },
        DockerItem {
            id: "docker:build-cache".into(),
            section: DockerSection::BuildCache,
            kind: DockerItemKind::BuildCache,
            title: "Unused build cache".into(),
            subtitle: "5 unused cache entries".into(),
            explanation: "Cached layers.".into(),
            reference: None,
            safety: DevSafety::Safe,
            allocated_bytes: Some(100 * MB),
            reclaimable_bytes: Some(100 * MB),
        },
        DockerItem {
            id: "docker:container:stopped".into(),
            section: DockerSection::Containers,
            kind: DockerItemKind::Container {
                id: "stopped".into(),
            },
            title: "old-worker".into(),
            subtitle: "Exited".into(),
            explanation: "Stopped container.".into(),
            reference: Some("stopped".into()),
            safety: DevSafety::Review,
            allocated_bytes: Some(20 * MB),
            reclaimable_bytes: Some(20 * MB),
        },
        DockerItem {
            id: "docker:volume:pgdata".into(),
            section: DockerSection::Volumes,
            kind: DockerItemKind::Volume {
                name: "pgdata".into(),
            },
            title: "pgdata".into(),
            subtitle: "Persistent volume".into(),
            explanation: "Contains data.".into(),
            reference: Some("pgdata".into()),
            safety: DevSafety::Keep,
            allocated_bytes: Some(500 * MB),
            reclaimable_bytes: None,
        },
    ];

    let backend = Arc::new(FakeBackend {
        docker_snapshot: Some(DockerSnapshot {
            state: DockerState::Running {
                disk_image_bytes: Some(1500 * MB),
                disk_image_path: Some("/mock/Docker.raw".into()),
                items,
            },
            scanned_at: 100,
        }),
        ..Default::default()
    });

    let (view, cx) = open(&backend, cx);
    click_group(DevGroup::Docker, cx);

    // "Select safe items" picks only Safe items (never Review, InUse, or Keep).
    click("select-safe", cx);
    let mut selected: Vec<String> =
        view.read_with(cx, |view, _| view.docker_selected.iter().cloned().collect());
    selected.sort();
    assert_eq!(
        selected,
        [
            "docker:build-cache",
            "docker:image:unused",
            "docker:untagged-images",
        ]
    );
    // Filesystem selection remains untouched.
    assert!(selected_ids(&view, cx).is_empty());

    // Clicking checkboxes on InUse (0) and Keep (5) does not select them.
    click(("docker-select", 0usize), cx);
    click(("docker-select", 5usize), cx);
    let mut selected: Vec<String> =
        view.read_with(cx, |view, _| view.docker_selected.iter().cloned().collect());
    selected.sort();
    assert_eq!(
        selected,
        [
            "docker:build-cache",
            "docker:image:unused",
            "docker:untagged-images",
        ]
    );

    // Configure partial failure with disk-image delta.
    *backend.docker_remove_result.lock().unwrap() = Some(DockerRemoveBatchResult {
        outcomes: vec![
            DockerRemoveOutcome {
                id: "docker:image:unused".into(),
                result: Ok(()),
            },
            DockerRemoveOutcome {
                id: "docker:untagged-images".into(),
                result: Err("Image is referenced".into()),
            },
            DockerRemoveOutcome {
                id: "docker:build-cache".into(),
                result: Ok(()),
            },
        ],
        disk_image_before: Some(1500 * MB),
        disk_image_after: Some(1150 * MB),
    });

    click("ask-trash", cx);
    assert_eq!(mode(&view, cx), CleanupMode::Confirm);
    click("confirm-trash", cx);

    let requests = backend.docker_remove_requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0],
        vec![
            DockerRemoveRequest {
                id: "docker:image:unused".into(),
                kind: DockerItemKind::Image {
                    id: "unused".into()
                },
            },
            DockerRemoveRequest {
                id: "docker:untagged-images".into(),
                kind: DockerItemKind::UntaggedImages {
                    ids: vec!["d1".into(), "d2".into()],
                },
            },
            DockerRemoveRequest {
                id: "docker:build-cache".into(),
                kind: DockerItemKind::BuildCache,
            },
        ]
    );
    drop(requests);

    assert_eq!(
        mode(&view, cx),
        CleanupMode::DockerDone {
            removed: 2,
            failed: 1,
            disk_before: Some(1500 * MB),
            disk_after: Some(1150 * MB),
        }
    );
    view.read_with(cx, |view, cx| {
        let scan = view.scan.read(cx);
        assert!(scan.docker_is_removed("docker:image:unused"));
        assert!(scan.docker_is_removed("docker:build-cache"));
        assert!(!scan.docker_is_removed("docker:untagged-images"));
        assert_eq!(
            scan.docker_remove_error("docker:untagged-images"),
            Some("Image is referenced")
        );
        assert_eq!(scan.docker_disk_bytes(), Some(1150 * MB));
    });
}
