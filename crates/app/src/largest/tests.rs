use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    Entity, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, TestAppContext, VisualTestContext,
};
use storage_saver_core::scan::{LargestEvent, LargestFile};

use super::scan::walk;
use super::view::{LargestFilesView, grouped};
use crate::paths::Os;
use crate::test_support::{FakeBackend, open_view};

fn file(path: &str, bytes: u64) -> LargestFile {
    LargestFile {
        name: path.rsplit('/').next().unwrap_or(path).into(),
        path: path.into(),
        bytes,
    }
}

fn batch(files: &[(&str, u64)], scanned: u64) -> LargestEvent {
    LargestEvent::Batch {
        files: files
            .iter()
            .map(|(path, bytes)| file(path, *bytes))
            .collect(),
        scanned,
    }
}

const FILES: [(&str, u64); 3] = [
    ("/Users/me/movie.mov", 4096),
    ("/Users/me/sub/b.iso", 2048),
    ("/disk.dmg", 1024),
];

fn sample() -> Arc<FakeBackend> {
    Arc::new(FakeBackend {
        largest: vec![batch(&FILES, 1500), LargestEvent::Done { scanned: 1500 }],
        ..Default::default()
    })
}

type View = Entity<LargestFilesView>;

fn open<'a>(
    backend: &Arc<FakeBackend>,
    cx: &'a mut TestAppContext,
) -> (View, &'a mut VisualTestContext) {
    open_view(backend.clone(), "/Users/me", cx, LargestFilesView::new)
}

/// Starts a scan that has not sent anything yet.
fn start(view: &View, cx: &mut VisualTestContext) {
    view.update(cx, |view, cx| view.start(cx));
}

fn send(view: &View, event: LargestEvent, cx: &mut VisualTestContext) {
    let scan = view.read_with(cx, |view, _| view.scan.clone());
    scan.update(cx, |scan, _| scan.apply(event));
}

fn trash(view: &View, path: &str, cx: &mut VisualTestContext) {
    let state = view.read_with(cx, |view, _| view.state.clone());
    state.update(cx, |state, cx| state.item_trashed(path, cx));
}

fn press(keys: &str, cx: &mut VisualTestContext) {
    for key in keys.split(' ') {
        cx.update(|window, cx| window.press(key, cx));
    }
    cx.run_until_parked();
}

/// The `click_count`th click in a row.
fn click(row: usize, click_count: usize, cx: &mut VisualTestContext) {
    let name = ["row 1", "row 2", "row 3"][row - 1];
    let position = cx.debug_bounds(name).unwrap().center();
    let (button, modifiers) = (MouseButton::Left, Modifiers::default());
    cx.simulate_event(MouseDownEvent {
        button,
        position,
        modifiers,
        click_count,
        first_mouse: false,
    });
    cx.simulate_event(MouseUpEvent {
        button,
        position,
        modifiers,
        click_count,
    });
}

fn status(view: &View, cx: &VisualTestContext) -> String {
    view.read_with(cx, |view, cx| view.status(cx).1)
}

fn message(view: &View, cx: &VisualTestContext) -> Option<String> {
    view.read_with(cx, |view, cx| view.message(cx))
}

fn footer(view: &View, cx: &VisualTestContext) -> String {
    view.read_with(cx, |view, cx| view.footer(cx))
}

fn names(view: &View, cx: &VisualTestContext) -> Vec<String> {
    view.read_with(cx, |view, cx| {
        let files = &view.scan.read(cx).files;
        files.iter().map(|file| file.name.clone()).collect()
    })
}

fn selected(view: &View, cx: &VisualTestContext) -> Option<String> {
    view.read_with(cx, |view, _| view.selected.clone())
}

/// Collects the files that would be shown in the file manager.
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

#[gpui_kit::test]
fn scans_when_opened_and_reports_the_result(cx: &mut TestAppContext) {
    let backend = sample();
    let (view, cx) = open(&backend, cx);
    let root = Os::current().largest_root("/Users/me");
    assert_eq!(*backend.largest_scans.lock().unwrap(), [root]);
    assert_eq!(status(&view, cx), "Top 3 of 1,500 files");
    assert_eq!(footer(&view, cx), "Largest 3 files");
    assert_eq!(names(&view, cx), ["movie.mov", "b.iso", "disk.dmg"]);
    assert_eq!(message(&view, cx), None);
}

#[gpui_kit::test]
fn shows_files_while_scanning_and_keeps_them_when_stopped(cx: &mut TestAppContext) {
    let backend = sample();
    let (view, cx) = open(&backend, cx);
    start(&view, cx);
    let target = Os::current().scan_target("/");
    assert_eq!(
        status(&view, cx),
        format!("Scanning {target} · 0 files read")
    );
    assert_eq!(
        message(&view, cx).as_deref(),
        Some("Looking for the biggest files…")
    );

    send(&view, batch(&FILES[..2], 1200), cx);
    assert_eq!(
        status(&view, cx),
        format!("Scanning {target} · 1,200 files read")
    );
    assert_eq!(footer(&view, cx), "Largest files found so far");

    let scan = view.read_with(cx, |view, _| view.scan.clone());
    scan.update(cx, |scan, cx| scan.stop(cx));
    cx.run_until_parked();
    assert_eq!(status(&view, cx), "Top 2 of 1,200 files");
    assert_eq!(names(&view, cx), ["movie.mov", "b.iso"]);
    // It was stopped before its walk began, so the disk was not read a second time.
    assert_eq!(backend.largest_scans.lock().unwrap().len(), 1);
}

#[gpui_kit::test]
fn scan_again_works_from_the_keyboard(cx: &mut TestAppContext) {
    let backend = sample();
    let (_, cx) = open(&backend, cx);
    press("tab enter", cx);
    assert_eq!(backend.largest_scans.lock().unwrap().len(), 2);
}

#[gpui_kit::test]
fn a_rescan_straight_after_stopping_finishes(cx: &mut TestAppContext) {
    let backend = sample();
    let (view, cx) = open(&backend, cx);
    start(&view, cx);
    let scan = view.read_with(cx, |view, _| view.scan.clone());
    scan.update(cx, |scan, cx| scan.stop(cx));
    start(&view, cx);
    assert!(names(&view, cx).is_empty());
    cx.run_until_parked();
    assert_eq!(status(&view, cx), "Top 3 of 1,500 files");
    assert_eq!(backend.largest_scans.lock().unwrap().len(), 2);
}

#[test]
fn a_walk_nobody_waits_for_does_not_begin() {
    let backend = sample();
    let (events, received) = async_channel::unbounded();
    drop(received);
    walk(&*backend, "/", events).unwrap();
    assert!(backend.largest_scans.lock().unwrap().is_empty());
}

#[test]
fn a_walk_whose_events_are_refused_is_stopped() {
    let backend = sample();
    // Only the first event fits, so the second is refused as it would be once the view is gone.
    let (events, _received) = async_channel::bounded(1);
    walk(&*backend, "/", events).unwrap();
    assert_eq!(backend.largest_stops.load(Ordering::Relaxed), 1);
}

#[gpui_kit::test]
fn another_volume_is_scanned_when_the_path_moves_there(cx: &mut TestAppContext) {
    let backend = sample();
    let (view, cx) = open(&backend, cx);
    let state = view.read_with(cx, |view, _| view.state.clone());
    let mut go = |path: &str| {
        state.update(cx, |state, cx| state.set_path(path.into(), cx));
        cx.run_until_parked();
        backend.largest_scans.lock().unwrap().len()
    };
    assert_eq!(go("/Users"), 1);
    // Windows scans the whole PC whatever is in view.
    let expected = if Os::current() == Os::Windows { 1 } else { 2 };
    assert_eq!(go("/Volumes/T7/a"), expected);
}

#[gpui_kit::test]
fn trashed_files_leave_and_stay_away_for_the_rest_of_the_scan(cx: &mut TestAppContext) {
    let (view, cx) = open(&sample(), cx);
    trash(&view, "/disk.dmg", cx);
    assert_eq!(names(&view, cx), ["movie.mov", "b.iso"]);

    start(&view, cx);
    send(&view, batch(&FILES[..1], 10), cx);
    trash(&view, "/Users/me/sub", cx);
    assert_eq!(names(&view, cx), ["movie.mov"]);
    send(&view, batch(&FILES, 20), cx);
    assert_eq!(names(&view, cx), ["movie.mov", "disk.dmg"]);
}

#[gpui_kit::test]
fn arrow_keys_move_the_selection(cx: &mut TestAppContext) {
    let (view, cx) = open(&sample(), cx);
    // Past Scan again to the list.
    press("tab tab enter", cx);
    assert_eq!(selected(&view, cx), None);
    for (key, row) in [
        ("down", 0),
        ("down", 1),
        ("end", 2),
        ("down", 2),
        ("up", 1),
        ("home", 0),
        ("up", 0),
    ] {
        press(key, cx);
        assert_eq!(selected(&view, cx).as_deref(), Some(FILES[row].0), "{key}");
    }
}

#[gpui_kit::test]
fn enter_and_double_click_show_the_file(cx: &mut TestAppContext) {
    // Files have to exist to be shown.
    let existing = [
        concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"),
        concat!(env!("CARGO_MANIFEST_DIR"), "/src/main.rs"),
    ];
    let backend = Arc::new(FakeBackend {
        largest: vec![batch(&existing.map(|path| (path, 10)), 2)],
        ..Default::default()
    });
    let (view, cx) = open(&backend, cx);
    let shown = record_reveals(&view, cx);

    press("tab tab down a enter", cx);
    assert_eq!(*shown.borrow(), existing[..1]);

    // The file moved under the pointer between two clicks: the second one only selects.
    click(2, 2, cx);
    assert_eq!(selected(&view, cx).as_deref(), Some(existing[1]));
    assert_eq!(shown.borrow().len(), 1, "it was not the file clicked first");

    click(2, 1, cx);
    assert_eq!(shown.borrow().len(), 1, "one click only selects");
    click(2, 2, cx);
    cx.run_until_parked();
    assert_eq!(*shown.borrow(), existing);
}

#[gpui_kit::test]
fn a_missing_file_is_reported_until_the_next_scan(cx: &mut TestAppContext) {
    let backend = Arc::new(FakeBackend {
        largest: vec![batch(&[("/no/such/file", 1)], 1)],
        ..Default::default()
    });
    let (view, cx) = open(&backend, cx);
    let shown = record_reveals(&view, cx);
    press("tab tab down enter", cx);
    assert!(shown.borrow().is_empty());
    let expected = std::fs::symlink_metadata("/no/such/file").unwrap_err();
    assert_eq!(
        view.read_with(cx, |view, cx| view.status(cx)),
        (true, expected.to_string())
    );

    start(&view, cx);
    cx.run_until_parked();
    assert_eq!(status(&view, cx), "Top 1 of 1 files");
}

#[gpui_kit::test]
fn an_empty_result_and_a_failed_scan_are_explained(cx: &mut TestAppContext) {
    let (view, cx) = open(&Arc::default(), cx);
    assert_eq!(message(&view, cx).as_deref(), Some("No files found."));
    assert_eq!(status(&view, cx), "Top 0 of 0 files");

    let scan = view.read_with(cx, |view, _| view.scan.clone());
    scan.update(cx, |scan, _| {
        scan.error = Some("path must be a folder".into())
    });
    assert_eq!(message(&view, cx).as_deref(), Some("path must be a folder"));
    assert_eq!(status(&view, cx), "path must be a folder");
}

#[test]
fn counts_are_grouped_by_thousands() {
    for (count, text) in [
        (0, "0"),
        (999, "999"),
        (1500, "1,500"),
        (1234567, "1,234,567"),
    ] {
        assert_eq!(grouped(count), text);
    }
}
