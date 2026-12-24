//! The Browse view: breadcrumbs, scan status, the table and its footer.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::live_region::LiveRegion;
use gpui_kit::component::table::{DataTable, TableEvent, TableState};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, ElementExt as _, Sizable as _, Size,
};
use gpui_kit::{
    App, Context, Entity, Focusable as _, KeyDownEvent, Pixels, Subscription, Window, div,
    prelude::*, px, rgb,
};

use super::entries::openable;
use super::scan::Progress;
use super::table::EntryTable;
use crate::crumbs::{breadcrumbs, location_bar};
use crate::format::{format_bytes, scan_status};
use crate::state::{AppEvent, AppState};
use crate::theme::palette;

pub(super) const ROW_HEIGHT: Pixels = px(28.0);

pub struct BrowseView {
    pub(super) state: Entity<AppState>,
    pub(super) table: Entity<TableState<EntryTable>>,
    pub(super) scan: Progress,
    _subscriptions: [Subscription; 4],
}

impl BrowseView {
    pub fn new(state: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        // A first guess: the real width is known once the table has been laid out.
        let width = window.viewport_size().width;
        let table = cx.new(|cx| {
            TableState::new(EntryTable::new(width), window, cx)
                .col_movable(false)
                .col_resizable(false)
                .col_selectable(false)
                .loop_selection(false)
        });
        let subscriptions = [
            // The footer shows the capacity and the selection.
            cx.observe(&state, |_, _, cx| cx.notify()),
            cx.observe(&table, |_, _, cx| cx.notify()),
            cx.subscribe(&table, |this, _, event, cx| {
                if let TableEvent::DoubleClickedRow(row) = event {
                    this.open_row(*row, cx);
                }
            }),
            cx.subscribe(&state, |this, _, event, cx| match event {
                AppEvent::PathChanged => {
                    this.clear(cx);
                    this.load(false, cx);
                }
                AppEvent::FolderChanged => this.load(false, cx),
                AppEvent::Trashed(_) => {}
            }),
        ];
        let mut this = Self {
            state,
            table,
            scan: Progress::idle(),
            _subscriptions: subscriptions,
        };
        this.load(false, cx);
        this
    }

    fn navigate(&mut self, path: String, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| state.set_path(path, cx));
    }

    fn open_row(&mut self, row: usize, cx: &mut Context<Self>) {
        let entry = self.table.read(cx).delegate().row(row);
        if let Some(entry) = entry.filter(|entry| openable(entry)) {
            let path = entry.path.clone();
            self.navigate(path, cx);
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.table.update(cx, |table, cx| table.clear_selection(cx));
        self.load(true, cx);
        self.state.update(cx, |state, cx| state.refresh_summary(cx));
    }

    /// Another folder starts empty, unselected and at the top.
    fn clear(&mut self, cx: &mut Context<Self>) {
        self.table.update(cx, |table, cx| {
            table.delegate_mut().list(Vec::new());
            table.clear_selection(cx);
            table.scroll_to_row(0, cx);
        });
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let table = self.table.read(cx);
        let key = &event.keystroke;
        // The headings take Enter themselves.
        if key.key != "enter"
            || key.modifiers.modified()
            || event.is_held
            || !table.focus_handle(cx).is_focused(window)
        {
            return;
        }
        if let Some(row) = table.selected_row() {
            cx.stop_propagation();
            self.open_row(row, cx);
        }
    }

    /// Tells the table what to say when it has no rows.
    pub(super) fn show_message(&mut self, cx: &mut Context<Self>) {
        let message = match &self.scan.error {
            Some(error) => Some((error.clone().into(), true)),
            None if self.scan.running => None,
            None => Some(("This folder is empty.".into(), false)),
        };
        self.table.update(cx, |table, cx| {
            table.delegate_mut().message = message;
            cx.notify();
        });
        cx.notify();
    }

    pub(super) fn status(&self, cx: &App) -> String {
        if let Some(error) = &self.scan.error {
            return error.clone();
        }
        let entries = self.table.read(cx).delegate().entries();
        // Rows left from the scan before say nothing about this one.
        let entries = if self.scan.running && !self.scan.listed {
            &[]
        } else {
            entries
        };
        scan_status(entries, self.scan.running)
    }

    /// Read out as it changes, leaving out the count that ticks up while measuring.
    fn announcement(&self, cx: &App) -> String {
        if self.scan.running {
            scan_status(&[], true)
        } else {
            self.status(cx)
        }
    }

    /// How many items there are, and which one is selected.
    pub(super) fn summary(&self, cx: &App) -> String {
        let table = self.table.read(cx);
        let count = scan_status(table.delegate().entries(), false);
        match table
            .selected_row()
            .and_then(|row| table.delegate().row(row))
        {
            Some(entry) => format!("{count}, {} selected", entry.name),
            None => count,
        }
    }

    fn fit_columns(&mut self, width: Pixels, cx: &mut Context<Self>) {
        self.table.update(cx, |table, cx| {
            if table.delegate().width != width {
                table.delegate_mut().width = width;
                table.refresh(cx);
                cx.notify();
            }
        });
    }
}

impl Render for BrowseView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // This view is drawn before the table, and whenever the table changes.
        self.table.update(cx, |table, _| {
            table.delegate_mut().selected = table.selected_row();
        });
        let refresh = Button::new("refresh")
            .link()
            .compact()
            .label("Refresh")
            .disabled(self.scan.running)
            .on_click(cx.listener(|this, _, _, cx| this.refresh(cx)));

        let state = self.state.read(cx);
        let view = cx.entity();
        let crumbs = breadcrumbs(state.path(), cx, {
            let view = view.clone();
            move |path, window, cx| {
                view.update(cx, |this, cx| {
                    // The crumb that was focused is about to go away.
                    let table = this.table.focus_handle(cx);
                    table.focus(window, cx);
                    this.navigate(path, cx);
                });
            }
        });
        let available = state
            .available()
            .map(|bytes| format!("{} available", format_bytes(bytes)));

        let theme = cx.theme();
        let footer = div()
            .flex()
            .flex_none()
            .justify_between()
            .gap(px(16.0))
            .px(px(10.0))
            .py(px(6.0))
            .border_t_1()
            .border_color(theme.border)
            .rounded_b(px(9.0))
            .bg(rgb(palette(cx).table_bar))
            .text_color(theme.muted_foreground)
            .text_size(px(12.0))
            .child(div().min_w_0().truncate().child(self.summary(cx)))
            .children(available.map(|text| div().flex_none().child(text)));

        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(location_bar(crumbs, self.status(cx), refresh, cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .rounded(px(10.0))
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.group_box)
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_h_0()
                            .text_size(px(13.5))
                            .on_key_down(cx.listener(Self::key_down))
                            .on_prepaint(move |bounds, _, cx| {
                                let (view, width) = (view.clone(), bounds.size.width);
                                // Too late for this frame, so the next one has the new widths.
                                if view.read(cx).table.read(cx).delegate().width != width {
                                    cx.defer(move |cx| {
                                        view.update(cx, |this, cx| this.fit_columns(width, cx));
                                    });
                                }
                            })
                            // Behind the headings.
                            .child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .w_full()
                                    .h(ROW_HEIGHT)
                                    .rounded_t(px(9.0))
                                    .bg(rgb(palette(cx).table_bar)),
                            )
                            .child(
                                DataTable::new(&self.table)
                                    .accessibility_label("Folder contents")
                                    .bordered(false)
                                    .stripe(true)
                                    .scrollbar_visible(true, false)
                                    .with_size(Size::Size(ROW_HEIGHT)),
                            ),
                    )
                    .child(footer),
            )
            .child(
                LiveRegion::new("status", self.announcement(cx))
                    .absolute()
                    .size_0()
                    .overflow_hidden(),
            )
    }
}
