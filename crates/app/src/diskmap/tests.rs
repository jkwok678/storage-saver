use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AppContext as _, Entity, Modifiers, MouseButton, Pixels, Point, TestAppContext,
    VisualTestContext, point, px,
};
use storage_saver_core::scan::{ChildEntry, ScanEvent};

use super::geometry::{MAX_RINGS, VIEWBOX, hit_test, polar, ring};
use super::layout::{LayoutNode, Listings, SliceKind, layout_sunburst};
use super::scan::Backend;
use super::view::DiskMapView;
use crate::paths::Os;

fn entry(path: &str, is_dir: bool, bytes: Option<u64>) -> ChildEntry {
    ChildEntry {
        name: path.rsplit(['/', '\\']).next().unwrap_or(path).into(),
        path: path.into(),
        is_dir,
        bytes,
        modified: None,
        error: None,
    }
}

fn dir(path: &str, bytes: impl Into<Option<u64>>) -> ChildEntry {
    entry(path, true, bytes.into())
}

fn file(path: &str, bytes: u64) -> ChildEntry {
    entry(path, false, Some(bytes))
}

fn failed(path: &str) -> ChildEntry {
    ChildEntry {
        error: Some("Permission denied".into()),
        ..dir(path, 0)
    }
}

fn layout(root: &str, listings: &[(&str, Vec<ChildEntry>)]) -> Vec<LayoutNode> {
    layout_with_free(Os::Mac, root, listings, None)
}

fn layout_with_free(
    os: Os,
    root: &str,
    listings: &[(&str, Vec<ChildEntry>)],
    available: Option<u64>,
) -> Vec<LayoutNode> {
    let listings: Listings = listings
        .iter()
        .map(|(path, entries)| (path.to_string(), entries.clone()))
        .collect();
    layout_sunburst(os, root, &listings, available)
}

fn sweep(node: &LayoutNode) -> f32 {
    node.end - node.start
}

fn names(nodes: &[LayoutNode]) -> Vec<&str> {
    nodes.iter().map(|node| node.name.as_str()).collect()
}

mod layout_rules {
    use std::f32::consts::TAU;

    use super::*;

    #[test]
    fn nothing_is_drawn_without_entries() {
        assert!(layout("/r", &[]).is_empty());
        assert!(layout("/r", &[("/r", vec![])]).is_empty());
    }

    #[test]
    fn sweeps_follow_bytes_largest_first_and_fill_the_circle() {
        let nodes = layout("/r", &[("/r", vec![dir("/r/a", 1000), dir("/r/b", 3000)])]);
        assert_eq!(names(&nodes), ["b", "a"]);
        assert!((sweep(&nodes[0]) / sweep(&nodes[1]) - 3.0).abs() < 1e-3);
        assert!((nodes.iter().map(sweep).sum::<f32>() - TAU).abs() < 1e-3);
    }

    #[test]
    fn small_folders_are_drawn_together() {
        let mut entries = vec![dir("/r/a", 5_000_000), dir("/r/b", 5_000_000)];
        entries.extend((0..30).map(|i| dir(&format!("/r/tiny{i}"), 1)));
        let nodes = layout("/r", &[("/r", entries)]);
        assert_eq!(names(&nodes), ["a", "b", "Other"]);
        assert_eq!(nodes[2].bytes, Some(30));
        assert!(!nodes[2].clickable);
    }

    #[test]
    fn folders_being_measured_or_unreadable_keep_their_own_slice() {
        let entries = vec![
            dir("/r/big", 1_000_000_000),
            dir("/r/new", None),
            failed("/r/locked"),
        ];
        let nodes = layout("/r", &[("/r", entries)]);
        assert_eq!(names(&nodes), ["big", "new", "locked"]);
        assert!(nodes[1].pending && nodes[1].clickable);
        assert!(!nodes[2].pending && !nodes[2].clickable);
        // The placeholder weight of a pending folder is not counted as bytes.
        assert_eq!(nodes[0].parent_bytes, 1_000_000_000);
    }

    #[test]
    fn files_share_one_slice() {
        let nodes = layout(
            "/r",
            &[("/r", vec![file("/r/a.jpg", 1), file("/r/b.mp4", 9)])],
        );
        assert_eq!(nodes.len(), 1);
        assert_eq!(
            (nodes[0].kind, nodes[0].bytes),
            (SliceKind::Files, Some(10))
        );
        assert!(nodes[0].path.is_none() && !nodes[0].clickable);
    }

    #[test]
    fn empty_folders_get_equal_placeholders() {
        let nodes = layout("/r", &[("/r", vec![dir("/r/a", 0), dir("/r/b", 0)])]);
        assert!((sweep(&nodes[0]) - sweep(&nodes[1])).abs() < 1e-3);
        assert!(nodes.iter().all(|node| node.pending));
    }

    #[test]
    fn free_space_shows_only_for_a_whole_volume() {
        for (os, root, expected) in [
            (Os::Mac, "/", true),
            (Os::Mac, "/Volumes/T7", true),
            (Os::Mac, "/Users", false),
            (Os::Mac, "", false),
            (Os::Windows, "D:\\", true),
            (Os::Windows, "C:\\Users", false),
            (Os::Windows, "", false),
        ] {
            let listings = [(root, vec![dir("/a", 10_000)])];
            let has_free = |available| {
                layout_with_free(os, root, &listings, available)
                    .iter()
                    .any(|node| node.kind == SliceKind::Free)
            };
            assert_eq!(has_free(Some(80_000)), expected, "{os:?} {root:?}");
            assert!(!has_free(None));
        }
    }

    #[test]
    fn rings_nest_inside_their_folder_share_its_hue_and_stop_at_the_limit() {
        let paths = [
            "/r",
            "/r/a",
            "/r/a/b",
            "/r/a/b/c",
            "/r/a/b/c/d",
            "/r/a/b/c/d/e",
        ];
        let mut listings: Vec<_> = paths
            .windows(2)
            .map(|pair| (pair[0], vec![dir(pair[1], 100)]))
            .collect();
        listings[0].1.push(dir("/r/z", 100));
        let nodes = layout("/r", &listings);

        assert_eq!(nodes.iter().map(|n| n.depth).max(), Some(MAX_RINGS - 1));
        let parent = nodes.iter().find(|n| n.name == "a").unwrap();
        for node in nodes.iter().filter(|n| n.depth > 0) {
            assert_eq!(node.hue, parent.hue);
            assert!(node.start >= parent.start && node.end <= parent.end);
        }
    }

    #[test]
    fn labels_say_what_a_slice_holds() {
        let entries = vec![dir("/r/Downloads", 1024), dir("/r/new", None)];
        let nodes = layout("/r", &[("/r", entries)]);
        assert_eq!(nodes[0].label(), "Downloads, 1.00 KB, 100.0% of parent");
        assert_eq!(nodes[1].label(), "new, measuring");
    }

    #[test]
    fn points_find_the_slice_they_are_on() {
        let listings = [
            ("/r", vec![dir("/r/a", 300), dir("/r/b", 100)]),
            ("/r/a", vec![dir("/r/a/c", 300)]),
        ];
        let nodes = layout("/r", &listings);
        for node in &nodes {
            let (inner, outer) = ring(node.depth);
            let (x, y) = polar((inner + outer) / 2.0, (node.start + node.end) / 2.0);
            assert_eq!(hit_test(&nodes, x, y).map(|n| &n.id), Some(&node.id));
        }
        assert!(hit_test(&nodes, 50.0, 50.0).is_none(), "the hole");
        assert!(hit_test(&nodes, 1.0, 1.0).is_none(), "a corner");
    }
}

/// `path` as this system writes it, so that it splits into the same folders everywhere.
fn native(path: &str) -> String {
    match Os::current() {
        Os::Windows if !path.is_empty() => format!("C:{}", path.replace('/', "\\")),
        _ => path.into(),
    }
}

/// Answers from fixed listings and records what was asked.
#[derive(Default)]
struct FakeBackend {
    listings: HashMap<String, Vec<ChildEntry>>,
    scans: Mutex<Vec<(String, bool)>>,
}

impl FakeBackend {
    fn new(listings: Vec<(&str, Vec<ChildEntry>)>) -> Arc<Self> {
        Arc::new(Self {
            listings: listings
                .into_iter()
                .map(|(path, entries)| (native(path), entries))
                .collect(),
            scans: Mutex::default(),
        })
    }

    fn take_scans(&self) -> Vec<(String, bool)> {
        std::mem::take(&mut *self.scans.lock().unwrap())
    }
}

impl Backend for FakeBackend {
    fn scan(
        &self,
        path: &str,
        refresh: bool,
        on_event: &mut dyn FnMut(ScanEvent) -> bool,
    ) -> Result<(), String> {
        self.scans.lock().unwrap().push((path.into(), refresh));
        let entries = self.listings.get(path).ok_or("No such folder")?;
        // Folder sizes arrive after the listing, as they do from a real walk.
        let started = entries
            .iter()
            .cloned()
            .map(|mut entry| {
                entry.bytes = entry.bytes.filter(|_| !entry.is_dir);
                entry
            })
            .collect();
        on_event(ScanEvent::Started { entries: started });
        for entry in entries.iter().filter(|entry| entry.is_dir) {
            on_event(ScanEvent::Sized {
                path: entry.path.clone(),
                bytes: entry.bytes.unwrap_or(0),
                error: entry.error.clone(),
            });
        }
        on_event(ScanEvent::Done);
        Ok(())
    }

    fn available(&self, _: &str) -> Option<u64> {
        Some(1000)
    }
}

/// `/r` holds a (mostly `/r/a/c`), b, an unreadable folder and one too narrow for a ring.
fn sample() -> Arc<FakeBackend> {
    FakeBackend::new(vec![
        (
            "/r",
            vec![
                dir(&native("/r/a"), 6000),
                dir(&native("/r/b"), 3000),
                dir(&native("/r/slim"), 10),
                failed(&native("/r/locked")),
            ],
        ),
        (
            "/r/a",
            vec![
                dir(&native("/r/a/c"), 5000),
                file(&native("/r/a/f.txt"), 1000),
            ],
        ),
        ("/r/a/c", vec![file(&native("/r/a/c/g.txt"), 5000)]),
    ])
}

fn open<'a>(
    backend: &Arc<FakeBackend>,
    path: &str,
    cx: &'a mut TestAppContext,
) -> (Entity<DiskMapView>, &'a mut VisualTestContext) {
    cx.update(crate::init);
    let (backend, path) = (backend.clone(), native(path));
    let mut view = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let disk_map = cx.new(|cx| DiskMapView::new(backend, path, window, cx));
        view = Some(disk_map.clone());
        gpui_kit::base::Root::new(disk_map, window, cx)
    });
    cx.run_until_parked();
    (view.unwrap(), cx)
}

fn centre_of(name: &str, view: &Entity<DiskMapView>, cx: &mut VisualTestContext) -> Point<Pixels> {
    view.read_with(cx, |view, _| {
        let node = view.nodes.iter().find(|node| node.name == name).unwrap();
        let (inner, outer) = ring(node.depth);
        let (x, y) = polar((inner + outer) / 2.0, (node.start + node.end) / 2.0);
        let bounds = view.chart_bounds.get();
        let scale = bounds.size.width / VIEWBOX;
        bounds.origin + point(scale * x, scale * y)
    })
}

fn press(keys: &str, cx: &mut VisualTestContext) {
    for key in keys.split(' ') {
        cx.update(|window, cx| window.press(key, cx));
    }
    cx.run_until_parked();
}

fn path(view: &Entity<DiskMapView>, cx: &VisualTestContext) -> String {
    view.read_with(cx, |view, _| view.path.clone())
}

#[gpui_kit::test]
fn scans_the_root_then_each_folder_wide_enough_for_a_ring(cx: &mut TestAppContext) {
    let backend = sample();
    let (view, cx) = open(&backend, "/r", cx);

    // `/r/b` cannot be listed, which only costs it its ring.
    let expected = ["/r", "/r/a", "/r/b", "/r/a/c"].map(|path| (native(path), false));
    assert_eq!(backend.take_scans(), expected);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.status(cx), "4 items");
        assert_eq!(view.message(cx), None);
        assert!(view.nodes.iter().any(|node| node.depth == 2));
    });
}

#[gpui_kit::test]
fn the_top_level_lists_volumes_without_walking_into_them(cx: &mut TestAppContext) {
    let backend = FakeBackend::new(vec![(
        "",
        vec![file(&native("/ignored"), 1), dir(&native("/"), 5000)],
    )]);
    open(&backend, "", cx);
    assert_eq!(backend.take_scans(), [(String::new(), false)]);
}

#[gpui_kit::test]
fn refresh_walks_only_the_root_again(cx: &mut TestAppContext) {
    let backend = sample();
    let (_, cx) = open(&backend, "/r", cx);
    backend.take_scans();

    // Crumbs come first in tab order: This Mac, Boot Disk, then Refresh.
    press("tab tab tab enter", cx);
    let scans = backend.take_scans();
    assert_eq!(scans[0], (native("/r"), true));
    assert!(scans[1..].iter().all(|(_, refresh)| !refresh));
    assert_eq!(scans.len(), 4);
}

#[gpui_kit::test]
fn clicking_a_folder_opens_it(cx: &mut TestAppContext) {
    let (view, cx) = open(&sample(), "/r", cx);
    let position = centre_of("c", &view, cx);
    cx.simulate_click(position, Modifiers::default());
    cx.run_until_parked();
    assert_eq!(path(&view, cx), native("/r/a/c"));

    // Its only slice is its files, which do not open.
    let position = centre_of("Files", &view, cx);
    cx.simulate_click(position, Modifiers::default());
    assert_eq!(path(&view, cx), native("/r/a/c"));
}

#[gpui_kit::test]
fn slices_and_breadcrumbs_work_from_the_keyboard(cx: &mut TestAppContext) {
    let (view, cx) = open(&sample(), "/r", cx);
    // Past two crumbs and Refresh to the largest folder.
    press("tab tab tab tab space", cx);
    assert_eq!(path(&view, cx), native("/r/a"));

    // Focus starts over: This Mac, Boot Disk, r.
    press("tab tab tab enter", cx);
    assert_eq!(path(&view, cx), native("/r"));
}

#[gpui_kit::test]
fn the_tooltip_follows_the_pointer_and_leaves_with_it(cx: &mut TestAppContext) {
    let (view, cx) = open(&sample(), "/r", cx);
    assert!(cx.debug_bounds("tooltip").is_none());

    let position = centre_of("a", &view, cx);
    cx.simulate_mouse_move(position, None, Modifiers::default());
    assert!(cx.debug_bounds("tooltip").is_some());

    cx.simulate_mouse_move(point(px(1.0), px(1.0)), None, Modifiers::default());
    assert!(cx.debug_bounds("tooltip").is_none());
}

#[gpui_kit::test]
fn right_click_does_not_open_a_folder(cx: &mut TestAppContext) {
    let (view, cx) = open(&sample(), "/r", cx);
    let position = centre_of("Other", &view, cx);
    cx.simulate_mouse_down(position, MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(position, MouseButton::Right, Modifiers::default());
    assert_eq!(path(&view, cx), native("/r"));
}

#[gpui_kit::test]
fn a_new_scan_replaces_one_still_running(cx: &mut TestAppContext) {
    let (view, cx) = open(&sample(), "/r", cx);
    view.update_in(cx, |view, window, cx| {
        view.navigate(native("/r/a"), window, cx);
        view.navigate(native("/r/a/c"), window, cx);
    });
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert_eq!(names(&view.nodes), ["Files"]);
        assert!(!view.scan.read(cx).scanning);
        assert!(!view.scan.read(cx).listings.contains_key(&native("/r/a")));
    });
}

#[gpui_kit::test]
fn problems_are_shown_in_place_of_the_chart(cx: &mut TestAppContext) {
    let backend = FakeBackend::new(vec![("/empty", vec![])]);
    let (view, cx) = open(&backend, "/empty", cx);
    let message = |cx: &VisualTestContext| view.read_with(cx, |view, cx| view.message(cx));
    assert_eq!(message(cx).as_deref(), Some("This folder is empty."));

    view.update_in(cx, |view, window, cx| {
        view.navigate(native("/missing"), window, cx);
    });
    cx.run_until_parked();
    assert_eq!(message(cx).as_deref(), Some("No such folder"));
}
