use std::sync::Arc;

use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{Entity, TestAppContext, VisualTestContext, px};
use storage_saver_core::scan::{ChildEntry, DiskSummary, ScanEvent};

use super::entries::{Sort, SortKey};
use super::scan::BATCH;
use super::view::BrowseView;
use crate::test_support::{FakeBackend, native, open_view};

fn entry(path: &str, is_dir: bool, bytes: u64) -> ChildEntry {
    ChildEntry {
        name: path.rsplit('/').next().unwrap_or(path).into(),
        path: native(path),
        is_dir,
        bytes: Some(bytes),
        modified: None,
        error: None,
    }
}

fn dir(path: &str, bytes: u64) -> ChildEntry {
    entry(path, true, bytes)
}

fn file(path: &str, bytes: u64) -> ChildEntry {
    entry(path, false, bytes)
}

fn sample() -> Arc<FakeBackend> {
    let locked = ChildEntry {
        error: Some("Permission denied".into()),
        ..dir("/Users/Locked", 0)
    };
    let mut backend = FakeBackend::with_listings(vec![
        ("/", vec![dir("/Users", 7000)]),
        (
            "/Users",
            vec![
                file("/Users/notes.txt", 2048),
                dir("/Users/Projects", 4096),
                locked,
            ],
        ),
        ("/Users/Projects", vec![file("/Users/Projects/a.rs", 4096)]),
        ("/Users/Empty", vec![]),
        (
            "/many",
            (0..10_000)
                .map(|i| file(&format!("/many/{i}"), i))
                .collect(),
        ),
    ]);
    backend.summary = Some(DiskSummary {
        total: 10 * 1024,
        available: 5 * 1024,
        used: 5 * 1024,
    });
    Arc::new(backend)
}

/// Lets a scan finish, which waits between batches of sizes.
fn settle(cx: &mut VisualTestContext) {
    for _ in 0..5 {
        cx.run_until_parked();
        cx.executor().advance_clock(BATCH);
    }
    cx.run_until_parked();
}

fn open<'a>(
    backend: &Arc<FakeBackend>,
    path: &str,
    cx: &'a mut TestAppContext,
) -> (Entity<BrowseView>, &'a mut VisualTestContext) {
    let (view, cx) = open_view(backend.clone(), &native(path), cx, BrowseView::new);
    settle(cx);
    (view, cx)
}

fn press(keys: &str, cx: &mut VisualTestContext) {
    for key in keys.split(' ') {
        cx.update(|window, cx| window.press(key, cx));
    }
    settle(cx);
}

fn click(row: usize, cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.click(("row", row), cx));
    settle(cx);
}

fn double_click(row: usize, cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.double_click(("row", row), cx));
    settle(cx);
}

fn names(view: &Entity<BrowseView>, cx: &VisualTestContext) -> Vec<String> {
    view.read_with(cx, |view, cx| {
        let rows = view.table.read(cx).delegate();
        (0..)
            .map_while(|row| rows.row(row))
            .map(|entry| entry.name.clone())
            .collect()
    })
}

fn path(view: &Entity<BrowseView>, cx: &VisualTestContext) -> String {
    view.read_with(cx, |view, cx| view.state.read(cx).path().to_string())
}

fn status(view: &Entity<BrowseView>, cx: &VisualTestContext) -> String {
    view.read_with(cx, |view, cx| view.status(cx))
}

fn summary(view: &Entity<BrowseView>, cx: &VisualTestContext) -> String {
    view.read_with(cx, |view, cx| view.summary(cx))
}

fn shows(label: &str, cx: &mut VisualTestContext) -> bool {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.try_find_by_label(label).is_some()
    })
}

#[gpui_kit::test]
fn lists_folders_first_with_their_sizes_and_errors(cx: &mut TestAppContext) {
    let (view, cx) = open(&sample(), "/Users", cx);
    assert_eq!(names(&view, cx), ["Locked", "Projects", "notes.txt"]);
    assert_eq!(status(&view, cx), "3 items");
    assert_eq!(summary(&view, cx), "3 items");
    assert!(shows("Locked, —, Permission denied, Folder", cx));
    assert!(shows("Projects, —, 4.00 KB, Folder", cx));
    assert!(shows("notes.txt, —, 2.00 KB, Text document", cx));
}

#[gpui_kit::test]
fn headings_sort_from_the_mouse_and_the_keyboard(cx: &mut TestAppContext) {
    let (view, cx) = open(&sample(), "/Users", cx);
    assert!(shows("Name, sorted ascending", cx));
    click(2, cx);

    cx.update(|window, cx| window.click(("sort", 0usize), cx));
    assert_eq!(names(&view, cx), ["Projects", "Locked", "notes.txt"]);
    assert!(shows("Name, sorted descending", cx));

    // The rows keep the focus. Tab goes on to Name, Date Modified and then Size.
    press("tab tab tab enter", cx);
    let sort = view.read_with(cx, |view, cx| view.table.read(cx).delegate().sort);
    let descending = Sort {
        key: SortKey::Size,
        descending: true,
    };
    assert_eq!(sort, descending);
    assert!(shows("Sort by Name", cx));
    // Enter on a heading does not open the selected row, which is still the same one.
    assert_eq!(path(&view, cx), native("/Users"));
    assert_eq!(summary(&view, cx), "3 items, notes.txt selected");
}

#[gpui_kit::test]
fn double_click_opens_only_readable_folders(cx: &mut TestAppContext) {
    let backend = sample();
    let (view, cx) = open(&backend, "/Users", cx);
    backend.take_scans();

    click(1, cx);
    assert_eq!(summary(&view, cx), "3 items, Projects selected");
    double_click(0, cx);
    double_click(2, cx);
    assert_eq!(path(&view, cx), native("/Users"));
    assert!(backend.take_scans().is_empty());

    double_click(1, cx);
    assert_eq!(path(&view, cx), native("/Users/Projects"));
    assert_eq!(backend.take_scans(), [(native("/Users/Projects"), false)]);
    assert_eq!(names(&view, cx), ["a.rs"]);
    assert_eq!(summary(&view, cx), "1 item");
}

#[gpui_kit::test]
fn rows_and_breadcrumbs_work_from_the_keyboard(cx: &mut TestAppContext) {
    let (view, cx) = open(&sample(), "/Users", cx);
    // Locked is first and does not open.
    click(0, cx);
    press("enter", cx);
    assert_eq!(path(&view, cx), native("/Users"));
    press("down enter", cx);
    assert_eq!(path(&view, cx), native("/Users/Projects"));

    // The table keeps the focus.
    press("down", cx);
    assert_eq!(summary(&view, cx), "1 item, a.rs selected");
    // Back past Refresh to the crumbs: This Mac, Boot Disk, Users.
    press("shift-tab shift-tab enter", cx);
    assert_eq!(path(&view, cx), native("/Users"));
    press("end", cx);
    assert_eq!(summary(&view, cx), "3 items, notes.txt selected");
}

#[gpui_kit::test]
fn refresh_walks_again_and_reads_the_capacity(cx: &mut TestAppContext) {
    let backend = sample();
    let (view, cx) = open(&backend, "/Users", cx);
    backend.take_scans();
    click(1, cx);
    cx.update(|window, cx| window.click("refresh", cx));
    settle(cx);
    assert_eq!(backend.take_scans(), [(native("/Users"), true)]);
    assert_eq!(summary(&view, cx), "3 items");
}

#[gpui_kit::test]
fn sizes_arrive_in_batches_while_the_old_rows_stay(cx: &mut TestAppContext) {
    let (view, cx) = open(&sample(), "/Users", cx);
    view.update(cx, |view, cx| {
        view.load(true, cx);
        assert_eq!(view.status(cx), "Reading this folder…");
        assert_eq!(view.table.read(cx).delegate().entries().len(), 3);

        let unmeasured = |path| ChildEntry {
            bytes: None,
            ..dir(path, 0)
        };
        let entries = vec![unmeasured("/Users/a"), unmeasured("/Users/b")];
        view.table
            .update(cx, |table, _| table.delegate_mut().sort.key = SortKey::Size);
        view.apply(vec![ScanEvent::Started { entries }], cx);
        assert_eq!(view.status(cx), "Measuring 0 of 2");
        view.apply(
            vec![ScanEvent::Sized {
                path: native("/Users/a"),
                bytes: 9,
                error: None,
            }],
            cx,
        );
        assert_eq!(view.status(cx), "Measuring 1 of 2");
        // Sizes decide the order here, so the measured one moves.
        let rows = view.table.read(cx).delegate();
        assert_eq!(rows.row(1).unwrap().name, "a");
    });
}

#[gpui_kit::test]
fn problems_are_shown_in_place_of_the_rows(cx: &mut TestAppContext) {
    let (view, cx) = open(&sample(), "/Users/Empty", cx);
    let message = |cx: &VisualTestContext| {
        view.read_with(cx, |view, cx| {
            view.table.read(cx).delegate().message.clone().unwrap()
        })
    };
    assert_eq!(message(cx), ("This folder is empty.".into(), false));

    let state = view.read_with(cx, |view, _| view.state.clone());
    state.update(cx, |state, cx| state.set_path(native("/missing"), cx));
    settle(cx);
    assert_eq!(message(cx), ("No such folder".into(), true));
    assert_eq!(status(&view, cx), "No such folder");
}

#[gpui_kit::test]
fn trashing_an_item_lists_again_and_keeps_the_selection(cx: &mut TestAppContext) {
    let backend = sample();
    let (view, cx) = open(&backend, "/Users", cx);
    click(1, cx);
    backend.take_scans();
    let state = view.read_with(cx, |view, _| view.state.clone());
    let mut trash = |item: &str| {
        state.update(cx, |state, cx| state.item_trashed(&native(item), cx));
        settle(cx);
        (backend.take_scans(), summary(&view, cx))
    };

    let (scans, shown) = trash("/Users/old.log");
    assert_eq!(scans, [(native("/Users"), false)]);
    assert_eq!(shown, "3 items, Projects selected");
    assert!(trash("/elsewhere").0.is_empty());
    // The open folder itself: go to the one above.
    assert_eq!(trash("/Users").0, [(native("/"), false)]);
    assert_eq!(names(&view, cx), ["Users"]);
}

#[gpui_kit::test]
fn only_rows_in_view_are_drawn(cx: &mut TestAppContext) {
    let (view, cx) = open(&sample(), "/many", cx);
    let drawn = |row: usize, cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            window.render_frame(cx);
            window.try_find(("row", row)).is_some()
        })
    };
    assert_eq!(status(&view, cx), "10000 items");
    assert!(drawn(0, cx) && !drawn(9_999, cx));
    click(0, cx);
    press("end", cx);
    assert!(drawn(9_999, cx) && !drawn(0, cx));
    assert_eq!(summary(&view, cx), "10000 items, 9999 selected");

    // Another folder starts from its top.
    let state = view.read_with(cx, |view, _| view.state.clone());
    state.update(cx, |state, cx| state.set_path(native("/Users"), cx));
    settle(cx);
    state.update(cx, |state, cx| state.set_path(native("/many"), cx));
    settle(cx);
    assert!(drawn(0, cx));
}

#[gpui_kit::test]
fn columns_fill_the_table(cx: &mut TestAppContext) {
    let (view, cx) = open(&sample(), "/Users", cx);
    let widths = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.render_frame(cx);
            let table = view.read(cx).table.read(cx);
            let columns = (0..4).map(|i| table.col_width(i).unwrap());
            let total = columns.fold(px(0.0), |total, width| total + width);
            (window.find("table").bounds().size.width, total)
        })
    };
    for width in [900.0, 520.0] {
        cx.simulate_resize(gpui_kit::size(px(width), px(600.0)));
        let (table, columns) = widths(cx);
        assert!(columns <= table && table - columns < px(4.0), "{width}");
    }
}
