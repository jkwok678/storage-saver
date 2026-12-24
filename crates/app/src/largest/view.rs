//! The Largest Files view: scan status and the ranked list.

use std::path::Path;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _};
use gpui_kit::{
    App, ClickEvent, Context, Entity, FocusHandle, FontWeight, KeyDownEvent, Role, ScrollHandle,
    SharedString, Subscription, Task, Window, div, prelude::*, px, relative,
};
use storage_saver_core::scan::LargestFile;

use super::scan::LargestScan;
use crate::format::format_bytes;
use crate::icons::AppIcon;
use crate::paths::Os;
use crate::state::{AppEvent, AppState};

type ShowFile = Rc<dyn Fn(&Path, &App)>;

pub struct LargestFilesView {
    pub(super) state: Entity<AppState>,
    pub(super) scan: Entity<LargestScan>,
    /// Path of the selected file, which keeps it selected as its rank changes.
    pub(super) selected: Option<String>,
    /// Why the last file could not be shown. Kept until the next scan.
    pub(super) reveal_error: Option<String>,
    /// Shows a file in the file manager. Tests replace it.
    pub(super) show_file: ShowFile,
    reveal_task: Task<()>,
    list_focus: FocusHandle,
    scroll: ScrollHandle,
    _subscriptions: [Subscription; 2],
}

impl LargestFilesView {
    pub fn new(state: Entity<AppState>, _: &mut Window, cx: &mut Context<Self>) -> Self {
        let backend = state.read(cx).backend();
        let scan = cx.new(|_| LargestScan::new(backend));
        let subscriptions = [
            cx.observe(&scan, |_, _, cx| cx.notify()),
            cx.subscribe(&state, |this, _, event, cx| match event {
                AppEvent::PathChanged => {
                    if this.root(cx) != this.scan.read(cx).root {
                        this.start(cx);
                    }
                }
                AppEvent::Trashed(path) => this.scan.update(cx, |scan, cx| scan.forget(path, cx)),
                AppEvent::FolderChanged => {}
            }),
        ];
        let mut this = Self {
            state,
            scan,
            selected: None,
            reveal_error: None,
            show_file: Rc::new(|path, cx| cx.reveal_path(path)),
            reveal_task: Task::ready(()),
            list_focus: cx.focus_handle().tab_stop(true),
            scroll: ScrollHandle::new(),
            _subscriptions: subscriptions,
        };
        this.start(cx);
        this
    }

    fn root(&self, cx: &App) -> String {
        Os::current().largest_root(self.state.read(cx).path())
    }

    pub(super) fn start(&mut self, cx: &mut Context<Self>) {
        self.selected = None;
        self.reveal_error = None;
        let root = self.root(cx);
        self.scan.update(cx, |scan, cx| scan.start(root, cx));
    }

    fn stop_or_start(&mut self, cx: &mut Context<Self>) {
        if self.scan.read(cx).scanning() {
            self.scan.update(cx, |scan, cx| scan.stop(cx));
        } else {
            self.start(cx);
        }
    }

    fn reveal(&mut self, path: String, cx: &mut Context<Self>) {
        // The file manager does not say when a file is gone, and a sleeping drive answers slowly.
        let found = cx.background_spawn({
            let path = path.clone();
            async move { std::fs::symlink_metadata(path) }
        });
        self.reveal_task = cx.spawn(async move |this, cx| {
            let found = found.await;
            this.update(cx, |this, cx| {
                match found {
                    Ok(_) => (this.show_file)(Path::new(&path), cx),
                    Err(error) => this.reveal_error = Some(error.to_string()),
                }
                cx.notify();
            })
            .ok();
        });
    }

    fn click(&mut self, path: &str, event: &ClickEvent, cx: &mut Context<Self>) {
        let was_selected = self.selected.as_deref() == Some(path);
        self.selected = Some(path.to_string());
        // A new batch can put another file under the pointer between the two clicks.
        if event.click_count() == 2 && was_selected {
            self.reveal(path.to_string(), cx);
        }
        cx.notify();
    }

    fn key_down(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let files = &self.scan.read(cx).files;
        if event.keystroke.modifiers.modified() || files.is_empty() {
            return;
        }
        let last = files.len() - 1;
        let selected = files
            .iter()
            .position(|file| Some(&file.path) == self.selected.as_ref());
        let row = match (event.keystroke.key.as_str(), selected) {
            ("enter", Some(row)) => {
                let path = files[row].path.clone();
                self.reveal(path, cx);
                row
            }
            ("down", Some(row)) => last.min(row + 1),
            ("up", Some(row)) => row.saturating_sub(1),
            ("down" | "up", None) | ("home", _) => 0,
            ("end", _) => last,
            _ => return,
        };
        cx.stop_propagation();
        self.selected = Some(self.scan.read(cx).files[row].path.clone());
        self.scroll.scroll_to_item(row);
        cx.notify();
    }

    /// Whether the status reports a problem, and what it says.
    pub(super) fn status(&self, cx: &App) -> (bool, String) {
        let scan = self.scan.read(cx);
        if let Some(error) = self.reveal_error.as_ref().or(scan.error.as_ref()) {
            return (true, error.clone());
        }
        let scanned = grouped(scan.scanned);
        let status = if scan.scanning() {
            let target = Os::current().scan_target(&scan.root);
            format!("Scanning {target} · {scanned} files read")
        } else {
            format!("Top {} of {scanned} files", scan.files.len())
        };
        (false, status)
    }

    /// Shown in place of the list when it is empty.
    pub(super) fn message(&self, cx: &App) -> Option<String> {
        let scan = self.scan.read(cx);
        if !scan.files.is_empty() {
            return None;
        }
        Some(if scan.scanning() {
            "Looking for the biggest files…".into()
        } else {
            scan.error
                .clone()
                .unwrap_or_else(|| "No files found.".into())
        })
    }

    pub(super) fn footer(&self, cx: &App) -> String {
        let scan = self.scan.read(cx);
        if scan.scanning() {
            "Largest files found so far".into()
        } else {
            format!("Largest {} files", scan.files.len())
        }
    }

    fn heading(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (failed, status) = self.status(cx);
        let status = SharedString::from(status);
        let scanning = self.scan.read(cx).scanning();
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(16.0))
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .min_w_0()
                    .gap(px(12.0))
                    .child(
                        div()
                            .id("heading")
                            .role(Role::Heading)
                            .aria_label("Largest files")
                            .flex_none()
                            .text_size(px(17.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Largest files"),
                    )
                    .child(
                        div()
                            .id("status")
                            .role(Role::Status)
                            .aria_label(status.clone())
                            .min_w_0()
                            .truncate()
                            .text_color(if failed {
                                cx.theme().danger
                            } else {
                                cx.theme().muted_foreground
                            })
                            .child(status),
                    ),
            )
            .child(
                div().flex_none().child(
                    Button::new("scan")
                        .link()
                        .compact()
                        .label(if scanning { "Stop" } else { "Scan again" })
                        .on_click(cx.listener(|this, _, _, cx| this.stop_or_start(cx))),
                ),
            )
    }

    fn list(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let files = &self.scan.read(cx).files;
        let largest = files.first().map_or(1, |file| file.bytes.max(1));
        let rows: Vec<_> = files
            .iter()
            .enumerate()
            .map(|(index, file)| self.row(index, file, files.len(), largest, cx))
            .collect();
        let ring = cx.theme().ring;
        div()
            .id("files")
            .role(Role::ListBox)
            .aria_label("Largest files")
            .track_focus(&self.list_focus)
            .on_key_down(cx.listener(|this, event, _, cx| this.key_down(event, cx)))
            .size_full()
            .border_1()
            .border_color(gpui_kit::transparent_black())
            .rounded(px(9.0))
            .focus_visible(|style| style.border_color(ring))
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .children(rows)
    }

    fn row(
        &self,
        index: usize,
        file: &LargestFile,
        count: usize,
        largest: u64,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let os = Os::current();
        let selected = self.selected.as_ref() == Some(&file.path);
        let (rank, size) = (index + 1, format_bytes(file.bytes));
        let folder = os.parent_path(&file.path);
        let share = (file.bytes as f64 / largest as f64).max(0.02) as f32;
        let hint = SharedString::from(format!(
            "{}\nDouble-click or press {} to show in {}",
            file.path,
            os.enter_key(),
            os.file_manager()
        ));
        let hover = theme.list_hover;
        div()
            .id(SharedString::from(file.path.clone()))
            .role(Role::ListBoxOption)
            .aria_label(format!("{rank}. {}, {size}, in {folder}", file.name))
            .aria_selected(selected)
            .aria_position_in_set(rank)
            .aria_size_of_set(count)
            // Focus stays on the list, so this is what a screen reader follows.
            .when(selected, |row| row.aria_active_descendant())
            .debug_selector(|| format!("row {rank}"))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(10.0))
            .px(px(12.0))
            .py(px(7.0))
            .when(rank < count, |row| {
                row.border_b_1().border_color(theme.muted)
            })
            .map(|row| {
                if selected {
                    row.bg(theme.list_active)
                } else {
                    row.hover(move |style| style.bg(hover))
                }
            })
            .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
            .on_click(cx.listener({
                let path = file.path.clone();
                move |this, event, _, cx| this.click(&path, event, cx)
            }))
            .child(
                div()
                    .flex_none()
                    .w(px(30.0))
                    .text_right()
                    .text_size(px(12.0))
                    .text_color(theme.muted_foreground)
                    .child(rank.to_string()),
            )
            .child(
                Icon::from(AppIcon::File)
                    .small()
                    .text_color(theme.muted_foreground),
            )
            .child(
                div()
                    .flex_grow(1.5)
                    .flex_basis(px(0.0))
                    .min_w_0()
                    .child(div().truncate().child(file.name.clone()))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(11.5))
                            .text_color(theme.muted_foreground)
                            .child(folder),
                    ),
            )
            .child(
                div()
                    .flex_grow(1.0)
                    .flex_basis(px(0.0))
                    .min_w(px(80.0))
                    .h(px(8.0))
                    .rounded_full()
                    .bg(theme.border)
                    .child(
                        div()
                            .h_full()
                            .w(relative(share))
                            .rounded_full()
                            .bg(theme.link),
                    ),
            )
            .child(div().flex_none().min_w(px(97.0)).text_right().child(size))
    }
}

impl Render for LargestFilesView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let failed = self.scan.read(cx).error.is_some();
        let content = match self.message(cx) {
            Some(message) => div()
                .px(px(12.0))
                .py(px(28.0))
                .text_center()
                .text_color(if failed {
                    cx.theme().danger
                } else {
                    cx.theme().muted_foreground
                })
                .child(message)
                .into_any_element(),
            None => self.list(cx).into_any_element(),
        };
        let hint = format!(
            "Double-click a file to show it in {}",
            Os::current().file_manager()
        );
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(self.heading(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .rounded(px(10.0))
                    .border_1()
                    .border_color(cx.theme().border)
                    .bg(cx.theme().group_box)
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .relative()
                            .child(content)
                            .vertical_scrollbar(&self.scroll),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .justify_between()
                            .gap(px(16.0))
                            .px(px(12.0))
                            .py(px(6.0))
                            .border_t_1()
                            .border_color(cx.theme().border)
                            .text_size(px(12.0))
                            .text_color(cx.theme().muted_foreground)
                            .child(div().flex_none().child(self.footer(cx)))
                            .child(div().min_w_0().truncate().child(hint)),
                    ),
            )
    }
}

/// `1500` as `1,500`.
pub(super) fn grouped(count: u64) -> String {
    let digits = count.to_string();
    let mut text = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}
