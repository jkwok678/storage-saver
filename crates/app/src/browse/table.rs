//! The rows and columns of the table. Only the rows in view are drawn.

use std::collections::HashMap;

use gpui_kit::base::SelectionKey;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::table::{Column, TableDelegate, TableState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, Size};
use gpui_kit::{
    App, Context, Div, FontWeight, Pixels, SharedString, Stateful, Window, div, prelude::*, px,
    rgb, white,
};
use jiff::tz::TimeZone;
use storage_saver_core::scan::ChildEntry;

use super::entries::{RowInfo, Sort, SortKey, compare, format_date, openable, size_text};
use super::view::ROW_HEIGHT;
use crate::icons::AppIcon;
use crate::paths::Os;

/// Room for "1023 bytes", the longest size.
const SIZE_WIDTH: Pixels = px(96.0);
/// Room for a day, and for a day with its time.
const DAY_WIDTH: Pixels = px(116.0);
const TIME_WIDTH: Pixels = px(174.0);
const FOLDER_ICON: u32 = 0x4c9df2;
const FILE_ICON: u32 = 0x98989d;

pub struct EntryTable {
    /// As the scan listed them, with `info` alongside.
    entries: Vec<ChildEntry>,
    info: Vec<RowInfo>,
    /// Indices into `entries`, in the order they are shown.
    order: Vec<usize>,
    by_path: HashMap<SharedString, usize>,
    pub sort: Sort,
    pub width: Pixels,
    /// The table's selected row, which it cannot be asked for while it draws one.
    pub selected: Option<usize>,
    /// Shown in place of the rows when there are none.
    pub message: Option<(SharedString, bool)>,
}

impl EntryTable {
    pub fn new(width: Pixels) -> Self {
        Self {
            entries: Vec::new(),
            info: Vec::new(),
            order: Vec::new(),
            by_path: HashMap::new(),
            sort: Sort::default(),
            width,
            selected: None,
            message: None,
        }
    }

    pub fn entries(&self) -> &[ChildEntry] {
        &self.entries
    }

    pub fn row(&self, row: usize) -> Option<&ChildEntry> {
        self.entries.get(*self.order.get(row)?)
    }

    fn info(&self, row: usize) -> &RowInfo {
        &self.info[self.order[row]]
    }

    /// Call `sort_rows` after this, and once a batch of `measured` is in.
    pub fn list(&mut self, entries: Vec<ChildEntry>) {
        let os = Os::current();
        self.info = entries
            .iter()
            .map(|entry| RowInfo::new(os, entry))
            .collect();
        self.by_path = self
            .info
            .iter()
            .enumerate()
            .map(|(index, info)| (info.path.clone(), index))
            .collect();
        self.order = (0..entries.len()).collect();
        self.entries = entries;
    }

    pub fn measured(&mut self, path: &str, bytes: u64, error: Option<String>) {
        if let Some(&index) = self.by_path.get(path) {
            let entry = &mut self.entries[index];
            entry.bytes = Some(bytes);
            entry.error = error;
        }
    }

    pub fn sort_rows(&mut self) {
        let (sort, entries, info) = (self.sort, &self.entries, &self.info);
        self.order
            .sort_by(|&a, &b| compare(sort, (&entries[a], &info[a]), (&entries[b], &info[b])));
    }

    fn text(&self, row: usize, column: SortKey) -> SharedString {
        let Some(entry) = self.row(row) else {
            return SharedString::default();
        };
        match column {
            SortKey::Name => entry.name.clone().into(),
            SortKey::Modified => {
                let with_time = column_width(column, self.width) >= TIME_WIDTH;
                format_date(entry.modified, with_time, TimeZone::system()).into()
            }
            SortKey::Size => size_text(entry).into(),
            SortKey::Kind => self.info(row).kind.clone(),
        }
    }
}

/// A share of the table's width `total`. Sizes and dates never get too narrow to read: the other
/// columns give way.
pub fn column_width(key: SortKey, total: Pixels) -> Pixels {
    let size = (total * 0.15).max(SIZE_WIDTH);
    let modified = (total * 0.21).max(DAY_WIDTH);
    let rest = (total - size - modified).max(px(0.0));
    match key {
        SortKey::Name => rest * 0.66,
        SortKey::Modified => modified,
        SortKey::Size => size,
        SortKey::Kind => rest * 0.34,
    }
}

impl TableDelegate for EntryTable {
    fn columns_count(&self, _: &App) -> usize {
        SortKey::ALL.len()
    }

    fn rows_count(&self, _: &App) -> usize {
        self.order.len()
    }

    fn column(&self, index: usize, _: &App) -> Column {
        let key = SortKey::ALL[index];
        let column = Column::new(key.label(), key.label())
            .width(column_width(key, self.width).floor())
            .p_0();
        if key == SortKey::Size {
            column.text_right()
        } else {
            column
        }
    }

    /// Sorts from the whole heading. GPUI Kit's own control is an icon the keyboard cannot reach.
    fn render_th(
        &mut self,
        index: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let key = SortKey::ALL[index];
        let sorted = self.sort.key == key;
        let (arrow, direction) = if self.sort.descending {
            (IconName::ChevronDown, "descending")
        } else {
            (IconName::ChevronUp, "ascending")
        };
        let label = if sorted {
            format!("{}, sorted {direction}", key.label())
        } else {
            format!("Sort by {}", key.label())
        };
        let theme = cx.theme();
        let content = div()
            .flex()
            .w_full()
            .items_center()
            .gap(px(6.0))
            .map(|this| match key {
                SortKey::Size => this.justify_end(),
                _ => this.justify_between(),
            })
            .child(
                div()
                    .truncate()
                    .text_color(if sorted {
                        theme.foreground
                    } else {
                        theme.table_head_foreground
                    })
                    .when(sorted, |this| this.font_weight(FontWeight::SEMIBOLD))
                    .child(key.label()),
            )
            .children(sorted.then(|| {
                Icon::new(arrow)
                    .size(px(12.0))
                    .text_color(theme.muted_foreground)
            }));
        // The table keeps this much room for its own control.
        let reserved = Size::Size(ROW_HEIGHT).table_cell_padding().right;
        let button = Button::new(("sort", index))
            .ghost()
            .small()
            .w_full()
            .px(px(10.0))
            .accessibility_label(label)
            .child(content)
            .on_click(cx.listener(move |table, _, _, cx| {
                let rows = table.delegate_mut();
                rows.sort = rows.sort.next(key);
                rows.sort_rows();
                table.refresh(cx);
                cx.notify();
            }));
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .items_center()
            .mr(-reserved)
            .when(index > 0, |this| {
                this.border_l_1().border_color(cx.theme().table_row_border)
            })
            .child(button)
    }

    fn render_tr(
        &mut self,
        row: usize,
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) -> Stateful<Div> {
        // A narrow column cuts the error short.
        let path = &self.info(row).path;
        let tip = match self.row(row).and_then(|entry| entry.error.as_ref()) {
            Some(error) => format!("{path}: {error}").into(),
            None => path.clone(),
        };
        div()
            .id(("row", row))
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
    }

    fn render_td(
        &mut self,
        row: usize,
        index: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let key = SortKey::ALL[index];
        let selected = self.selected == Some(row);
        let text = self.text(row, key);
        let entry = self.row(row);
        let theme = cx.theme();
        let secondary = if selected {
            white().opacity(0.9)
        } else {
            theme.muted_foreground
        };
        let cell = div()
            .size_full()
            .flex()
            .items_center()
            .px(px(10.0))
            .when(index > 0, |this| {
                this.border_l_1().border_color(theme.table_row_border)
            })
            .text_color(secondary);
        match key {
            SortKey::Name => {
                let (icon, color) = if entry.is_some_and(|entry| entry.is_dir) {
                    (AppIcon::Folder, FOLDER_ICON)
                } else {
                    (AppIcon::File, FILE_ICON)
                };
                let color = if selected { white() } else { rgb(color).into() };
                cell.gap(px(7.0))
                    .child(Icon::from(icon).size(px(16.0)).text_color(color))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(if selected { white() } else { theme.foreground })
                            .child(text),
                    )
                    .children(
                        entry
                            .is_some_and(openable)
                            .then(|| div().flex_none().child("›")),
                    )
            }
            SortKey::Size => cell
                .justify_end()
                .when(
                    !selected && entry.is_some_and(|entry| entry.error.is_some()),
                    |this| this.text_color(theme.danger),
                )
                .child(div().min_w_0().truncate().child(text)),
            SortKey::Modified | SortKey::Kind => cell.child(div().min_w_0().truncate().child(text)),
        }
    }

    fn render_last_empty_col(
        &mut self,
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        // The columns already fill the width.
        div()
    }

    fn render_empty(
        &mut self,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .children(self.message.clone().map(|(message, failed)| {
                div()
                    .text_color(if failed {
                        cx.theme().danger
                    } else {
                        cx.theme().muted_foreground
                    })
                    .child(message)
            }))
    }

    fn cell_label(&self, row: usize, index: usize, _: &App) -> Option<SharedString> {
        Some(self.text(row, SortKey::ALL[index]))
    }

    /// Keeps the selection on its entry when the rows move.
    fn row_key(&self, row: usize, _: &App) -> Option<SelectionKey> {
        Some(self.info(row).path.clone().into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_fill_the_table_and_keep_sizes_readable() {
        for total in [px(400.0), px(520.0), px(1200.0)] {
            let widths = SortKey::ALL.map(|key| column_width(key, total));
            let sum = widths.iter().fold(px(0.0), |sum, width| sum + *width);
            assert!((sum - total).abs() < px(0.1), "{widths:?}");
            assert!(column_width(SortKey::Size, total) >= SIZE_WIDTH);
        }
    }
}
