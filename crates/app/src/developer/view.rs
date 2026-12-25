//! The Developer view: grouped cleanup recommendations with conservative sizing and Trash actions.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _};
use gpui_kit::{
    AnyElement, App, ClickEvent, ClipboardItem, Context, ElementId, Entity, FontWeight, Role,
    ScrollHandle, SharedString, Subscription, Task, TestSupportExt as _, Toggled, Window, div,
    prelude::*, px, rgb,
};
use storage_saver_core::dev::{
    DevGroup, DevItem, DevSafety, DevTrashOutcome, DevTrashRequest, ReclaimableSize,
};

use super::scan::DevScan;
use crate::ai::style::{RED, filled};
use crate::format::format_bytes;
use crate::icons::AppIcon;
use crate::paths::Os;
use crate::state::{AppEvent, AppState};
use crate::theme::{BLUE, GREY, palette};

type ShowFile = Rc<dyn Fn(&Path, &App)>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CleanupMode {
    Idle,
    Confirm,
    Moving,
    Done {
        moved: usize,
        failed: usize,
        freed_floor: u64,
    },
}

pub struct DeveloperView {
    pub(super) state: Entity<AppState>,
    pub(super) scan: Entity<DevScan>,
    pub(super) group: DevGroup,
    pub(super) selected: HashSet<String>,
    pub(super) expanded: Option<String>,
    pub(super) copied_id: Option<String>,
    pub(super) mode: CleanupMode,
    pub(super) reveal_error: Option<String>,
    /// Shows a file or folder in the file manager. Tests replace it.
    pub(super) show_file: ShowFile,
    reveal_task: Task<()>,
    trash_task: Task<()>,
    scroll: ScrollHandle,
    _subscriptions: [Subscription; 2],
}

impl DeveloperView {
    pub fn new(state: Entity<AppState>, _: &mut Window, cx: &mut Context<Self>) -> Self {
        let backend = state.read(cx).backend();
        let scan = cx.new(|_| DevScan::new(backend));
        let subscriptions = [
            cx.observe(&scan, |_, _, cx| cx.notify()),
            cx.subscribe(&state, |this, _, event, cx| {
                if let AppEvent::Trashed(path) = event {
                    this.scan.update(cx, |scan, cx| scan.forget(path, cx));
                    this.prune_selected(cx);
                }
            }),
        ];
        let mut this = Self {
            state,
            scan,
            group: DevGroup::TempFiles,
            selected: HashSet::new(),
            expanded: None,
            copied_id: None,
            mode: CleanupMode::Idle,
            reveal_error: None,
            show_file: Rc::new(|path, cx| cx.reveal_path(path)),
            reveal_task: Task::ready(()),
            trash_task: Task::ready(()),
            scroll: ScrollHandle::new(),
            _subscriptions: subscriptions,
        };
        this.start(cx);
        this
    }

    pub(super) fn start(&mut self, cx: &mut Context<Self>) {
        self.selected.clear();
        self.expanded = None;
        self.copied_id = None;
        self.reveal_error = None;
        self.mode = CleanupMode::Idle;
        self.scan.update(cx, |scan, cx| scan.start(cx));
    }

    fn stop_or_start(&mut self, cx: &mut Context<Self>) {
        if self.mode == CleanupMode::Moving {
            return;
        }
        if self.scan.read(cx).scanning() {
            self.scan.update(cx, |scan, cx| scan.stop(cx));
        } else {
            self.start(cx);
        }
    }

    fn prune_selected(&mut self, cx: &mut Context<Self>) {
        let changed = {
            let scan = self.scan.read(cx);
            let before = self.selected.len();
            self.selected.retain(|id| {
                scan.item_by_id(id)
                    .is_some_and(|item| item.safety.selectable() && !scan.is_moved(id))
            });
            self.selected.len() != before
        };
        if changed {
            if self.mode == CleanupMode::Confirm && self.selected_in_group(cx).is_empty() {
                self.mode = CleanupMode::Idle;
            }
            cx.notify();
        }
    }

    fn selected_in_group<'a>(&self, cx: &'a App) -> Vec<&'a DevItem> {
        let scan = self.scan.read(cx);
        scan.group_items(self.group)
            .into_iter()
            .filter(|item| {
                item.safety.selectable()
                    && !scan.is_moved(&item.id)
                    && self.selected.contains(&item.id)
            })
            .collect()
    }

    fn select_group(&mut self, group: DevGroup, cx: &mut Context<Self>) {
        if self.mode == CleanupMode::Moving || self.group == group {
            return;
        }
        self.group = group;
        self.expanded = None;
        self.copied_id = None;
        self.reveal_error = None;
        if matches!(self.mode, CleanupMode::Confirm | CleanupMode::Done { .. }) {
            self.mode = CleanupMode::Idle;
        }
        self.scroll.scroll_to_item(0);
        cx.notify();
    }

    fn toggle_select(&mut self, id: String, cx: &mut Context<Self>) {
        if matches!(self.mode, CleanupMode::Moving | CleanupMode::Confirm) {
            return;
        }
        let allowed = {
            let scan = self.scan.read(cx);
            scan.item_by_id(&id)
                .is_some_and(|item| item.safety.selectable() && !scan.is_moved(&id))
        };
        if !allowed {
            return;
        }
        if !self.selected.remove(&id) {
            self.selected.insert(id);
        }
        if matches!(self.mode, CleanupMode::Done { .. }) {
            self.mode = CleanupMode::Idle;
        }
        cx.notify();
    }

    fn select_safe(&mut self, cx: &mut Context<Self>) {
        if self.mode == CleanupMode::Moving {
            return;
        }
        let safe_ids: Vec<String> = {
            let scan = self.scan.read(cx);
            scan.group_items(self.group)
                .into_iter()
                .filter(|item| item.safety == DevSafety::Safe && !scan.is_moved(&item.id))
                .map(|item| item.id.clone())
                .collect()
        };
        for id in safe_ids {
            self.selected.insert(id);
        }
        self.mode = CleanupMode::Idle;
        cx.notify();
    }

    fn toggle_expand(&mut self, id: String, cx: &mut Context<Self>) {
        if self.expanded.as_deref() == Some(id.as_str()) {
            self.expanded = None;
        } else {
            self.expanded = Some(id);
        }
        self.copied_id = None;
        self.reveal_error = None;
        cx.notify();
    }

    fn copy_command(&mut self, id: String, command: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(command));
        self.copied_id = Some(id);
        cx.notify();
    }

    fn reveal(&mut self, path: String, cx: &mut Context<Self>) {
        // The file manager does not say when a path is gone, and a sleeping drive answers slowly.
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

    fn ask_trash(&mut self, cx: &mut Context<Self>) {
        if self.mode == CleanupMode::Moving || self.selected_in_group(cx).is_empty() {
            return;
        }
        self.mode = CleanupMode::Confirm;
        cx.notify();
    }

    fn cancel_trash(&mut self, cx: &mut Context<Self>) {
        if self.mode == CleanupMode::Confirm {
            self.mode = CleanupMode::Idle;
            cx.notify();
        }
    }

    fn confirm_trash(&mut self, cx: &mut Context<Self>) {
        if self.mode != CleanupMode::Confirm {
            return;
        }
        let targets: Vec<(DevTrashRequest, Option<u64>)> = {
            let scan = self.scan.read(cx);
            scan.group_items(self.group)
                .into_iter()
                .filter(|item| {
                    item.safety.selectable()
                        && !scan.is_moved(&item.id)
                        && self.selected.contains(&item.id)
                })
                .filter_map(|item| {
                    let path = item.path.clone()?;
                    Some((
                        DevTrashRequest {
                            id: item.id.clone(),
                            path,
                            kind: item.kind.clone(),
                        },
                        item.reclaimable.conservative_bytes(),
                    ))
                })
                .collect()
        };
        if targets.is_empty() {
            self.mode = CleanupMode::Idle;
            cx.notify();
            return;
        }
        let Some(moving) = self.state.read(cx).begin_move() else {
            self.reveal_error = Some("An update is being installed.".into());
            self.mode = CleanupMode::Idle;
            cx.notify();
            return;
        };
        let backend = self.state.read(cx).backend();
        let mut requests = Vec::with_capacity(targets.len());
        let mut freed_by_id = HashMap::with_capacity(targets.len());
        for (req, floor) in targets {
            freed_by_id.insert(req.id.clone(), floor);
            requests.push(req);
        }

        self.mode = CleanupMode::Moving;
        self.reveal_error = None;
        cx.notify();

        let job = cx.background_spawn(async move {
            let _moving = moving;
            backend.trash_dev_items(&requests)
        });
        self.trash_task = cx.spawn(async move |this, cx| {
            let outcomes = job.await;
            this.update(cx, |this, cx| {
                this.finish_trash(outcomes, freed_by_id, cx);
            })
            .ok();
        });
    }

    fn finish_trash(
        &mut self,
        outcomes: Vec<DevTrashOutcome>,
        freed_by_id: HashMap<String, Option<u64>>,
        cx: &mut Context<Self>,
    ) {
        self.scan
            .update(cx, |scan, cx| scan.record_trash_outcomes(&outcomes, cx));

        let mut moved = 0usize;
        let mut failed = 0usize;
        let mut freed_floor = 0u64;
        let mut trashed_paths = Vec::new();
        for outcome in outcomes {
            match outcome.result {
                Ok(info) => {
                    moved += 1;
                    self.selected.remove(&outcome.id);
                    let floor = freed_by_id
                        .get(&outcome.id)
                        .copied()
                        .flatten()
                        .unwrap_or(info.freed_bytes);
                    freed_floor = freed_floor.saturating_add(floor);
                    trashed_paths.push(outcome.path);
                }
                Err(_) => {
                    failed += 1;
                }
            }
        }
        for path in trashed_paths {
            self.state
                .update(cx, |state, cx| state.item_trashed(&path, cx));
        }
        self.expanded = None;
        self.copied_id = None;
        self.mode = CleanupMode::Done {
            moved,
            failed,
            freed_floor,
        };
        cx.notify();
    }

    fn heading(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (scanning, scanned, scan_error) = {
            let scan = self.scan.read(cx);
            (scan.scanning(), scan.scanned(), scan.error.clone())
        };
        let error = self.reveal_error.clone().or(scan_error);
        let moving = self.mode == CleanupMode::Moving;

        let (failed, status_text, show_spinner) = if let Some(err) = error {
            (true, err, false)
        } else if scanning || !scanned {
            (
                false,
                "Scanning your home and temp folders…".to_string(),
                true,
            )
        } else {
            (
                false,
                "Finished scanning your home and temp folders".to_string(),
                false,
            )
        };
        let status_label = SharedString::from(status_text);

        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .gap(px(16.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .min_w_0()
                    .gap(px(12.0))
                    .child(
                        div()
                            .id("heading")
                            .role(Role::Heading)
                            .aria_label("Developer files")
                            .flex_none()
                            .text_size(px(17.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Developer files"),
                    )
                    .child(
                        div()
                            .id("status")
                            .role(Role::Status)
                            .aria_label(status_label.clone())
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .min_w_0()
                            .text_size(px(12.5))
                            .text_color(if failed {
                                cx.theme().danger
                            } else {
                                cx.theme().muted_foreground
                            })
                            .when(show_spinner, |this| {
                                this.child(Spinner::new().small().color(cx.theme().link))
                            })
                            .child(div().min_w_0().truncate().child(status_label)),
                    ),
            )
            .child(
                div().flex_none().child(
                    Button::new("scan-action")
                        .link()
                        .compact()
                        .disabled(moving)
                        .label(if scanning { "Stop" } else { "Scan again" })
                        .on_click(cx.listener(|this, _, _, cx| this.stop_or_start(cx))),
                ),
            )
    }

    fn rail(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let group_totals: [(DevGroup, u64); 5] = {
            let scan = self.scan.read(cx);
            DevGroup::ALL.map(|group| (group, scan.group_total(group)))
        };
        let moving = self.mode == CleanupMode::Moving;
        let active_bg = rgb(palette(cx).toggle_on);
        let hover_bg = cx.theme().table_hover;

        let items = group_totals.into_iter().map(|(group, total)| {
            let active = self.group == group;
            let sub = if group == DevGroup::Docker {
                "Coming next".to_string()
            } else if total > 0 {
                format_bytes(total)
            } else {
                "–".to_string()
            };
            div()
                .id(group.id())
                .test_support()
                .role(Role::Tab)
                .aria_selected(active)
                .aria_label(format!("{}, {sub}", group.label()))
                .flex()
                .flex_col()
                .gap(px(1.0))
                .px(px(10.0))
                .py(px(7.0))
                .rounded(px(7.0))
                .when(!moving, |el| el.cursor_pointer())
                .when(active, |el| el.bg(active_bg))
                .when(!active && !moving, |el| {
                    el.hover(move |style| style.bg(hover_bg))
                })
                .when(!active && moving, |el| el.opacity(0.6))
                .on_click(cx.listener(move |this, _, _, cx| this.select_group(group, cx)))
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .truncate()
                        .child(group.label()),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(cx.theme().muted_foreground)
                        .truncate()
                        .child(sub),
                )
        });

        div()
            .id("groups")
            .role(Role::TabList)
            .aria_label("Developer file groups")
            .w(px(164.0))
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .children(items)
    }

    fn docker_panel(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(6.0))
            .px(px(28.0))
            .text_center()
            .child(
                div()
                    .text_size(px(15.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Docker inspection"),
            )
            .child(
                div()
                    .max_w(px(360.0))
                    .text_size(px(12.5))
                    .text_color(cx.theme().muted_foreground)
                    .child(
                        "Docker image, container, build cache, and volume cleanup is coming in \
                         the next update.",
                    ),
            )
    }

    fn group_panel(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (scanning, items, has_safe) = {
            let scan = self.scan.read(cx);
            let group_items = scan.group_items(self.group);
            let has_safe = group_items
                .iter()
                .any(|item| item.safety == DevSafety::Safe && !scan.is_moved(&item.id));
            let cloned: Vec<DevItem> = group_items.into_iter().cloned().collect();
            (scan.scanning(), cloned, has_safe)
        };
        let moving = self.mode == CleanupMode::Moving;

        let top_bar = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .px(px(12.0))
            .py(px(7.0))
            .bg(rgb(palette(cx).table_bar))
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .text_size(px(12.0))
                    .text_color(cx.theme().muted_foreground)
                    .when(scanning, |this| {
                        this.child(Spinner::new().small().color(cx.theme().link))
                    })
                    .child("Largest first"),
            )
            .child(
                Button::new("select-safe")
                    .link()
                    .compact()
                    .disabled(moving || !has_safe)
                    .label("Select safe items")
                    .on_click(cx.listener(|this, _, _, cx| this.select_safe(cx))),
            );

        let body: AnyElement = if items.is_empty() {
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .px(px(16.0))
                .py(px(28.0))
                .text_center()
                .text_size(px(12.5))
                .text_color(cx.theme().muted_foreground)
                .child(if scanning {
                    "Scanning…"
                } else {
                    "No items found in this group."
                })
                .into_any_element()
        } else {
            let rows: Vec<_> = items
                .iter()
                .enumerate()
                .map(|(idx, item)| self.row(idx, item, cx))
                .collect();
            div()
                .id("dev-items")
                .role(Role::List)
                .aria_label(self.group.label())
                .size_full()
                .overflow_y_scroll()
                .track_scroll(&self.scroll)
                .children(rows)
                .into_any_element()
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(top_bar)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .child(body)
                    .vertical_scrollbar(&self.scroll),
            )
            .child(self.footer(cx))
    }

    fn row(&self, idx: usize, item: &DevItem, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (moved, move_error) = {
            let scan = self.scan.read(cx);
            (
                scan.is_moved(&item.id),
                scan.move_error(&item.id).map(str::to_string),
            )
        };
        let selectable = item.safety.selectable() && !moved;
        let checked = selectable && self.selected.contains(&item.id);
        let checkbox_disabled =
            !selectable || matches!(self.mode, CleanupMode::Moving | CleanupMode::Confirm);
        let expanded = self.expanded.as_deref() == Some(item.id.as_str());
        let os = Os::current();

        let (pill_bg, pill_fg) = match item.safety {
            DevSafety::Safe => {
                let (bg, fg) = palette(cx).safe;
                (rgb(bg).into(), rgb(fg).into())
            }
            DevSafety::Review => {
                let (bg, fg) = palette(cx).review;
                (rgb(bg).into(), rgb(fg).into())
            }
            DevSafety::Command | DevSafety::InUse | DevSafety::Keep => {
                (cx.theme().muted, cx.theme().muted_foreground)
            }
        };

        let subtitle = if moved {
            div()
                .truncate()
                .text_size(px(11.5))
                .text_color(rgb(palette(cx).moved))
                .child(format!("✓ Moved to {}", os.trash_name()))
        } else if let Some(err) = move_error {
            div()
                .truncate()
                .text_size(px(11.5))
                .text_color(rgb(palette(cx).delete))
                .child(err)
        } else {
            div()
                .truncate()
                .text_size(px(11.5))
                .text_color(cx.theme().muted_foreground)
                .child(item.subtitle.clone())
        };

        let allocated = item
            .allocated_bytes
            .map(format_bytes)
            .unwrap_or_else(|| "–".into());
        let reclaimable_label = if selectable {
            match item.reclaimable {
                ReclaimableSize::AtLeast(n) => Some(format!("frees {}+", format_bytes(n))),
                ReclaimableSize::UpTo(n) => Some(format!("up to {}", format_bytes(n))),
                ReclaimableSize::Measuring => Some("measuring…".into()),
                ReclaimableSize::NotApplicable => None,
            }
        } else {
            None
        };

        let checkbox = {
            let id = item.id.clone();
            let outline = rgb(palette(cx).outline);
            div()
                .id(("select", idx))
                .test_support()
                .role(Role::CheckBox)
                .aria_label(format!("Select {}", item.title))
                .aria_toggled(if checked {
                    Toggled::True
                } else {
                    Toggled::False
                })
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .w(px(16.0))
                .h(px(16.0))
                .rounded(px(4.0))
                .border_1()
                .map(|el| {
                    if checked {
                        el.bg(rgb(BLUE)).border_color(rgb(BLUE)).child(
                            Icon::from(AppIcon::Check)
                                .size(px(11.0))
                                .text_color(gpui_kit::white()),
                        )
                    } else {
                        el.border_color(outline)
                    }
                })
                .when(checkbox_disabled, |el| el.opacity(0.4))
                .when(!checkbox_disabled, |el| {
                    el.cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.toggle_select(id.clone(), cx);
                        }))
                })
        };

        let expand_area = {
            let id = item.id.clone();
            div()
                .id(("expand", idx))
                .test_support()
                .role(Role::Button)
                .aria_expanded(expanded)
                .aria_label(item.title.clone())
                .flex_1()
                .min_w_0()
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.toggle_expand(id.clone(), cx);
                }))
                .child(
                    div()
                        .truncate()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .child(item.title.clone()),
                )
                .child(subtitle)
        };

        let drawer = expanded.then(|| self.drawer(idx, item, cx));

        div()
            .id(("dev-row", idx))
            .flex()
            .flex_col()
            .border_b_1()
            .border_color(cx.theme().table_row_border)
            .when(moved, |el| el.opacity(0.8))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .px(px(12.0))
                    .py(px(8.0))
                    .child(checkbox)
                    .child(expand_area)
                    .child(
                        div()
                            .flex_none()
                            .px(px(7.0))
                            .py(px(2.0))
                            .rounded_full()
                            .bg(pill_bg)
                            .text_color(pill_fg)
                            .text_size(px(10.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(item.safety.label()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .w(px(108.0))
                            .text_right()
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(allocated),
                            )
                            .children(reclaimable_label.map(|label| {
                                div()
                                    .text_size(px(10.5))
                                    .text_color(cx.theme().muted_foreground)
                                    .child(label)
                            })),
                    ),
            )
            .children(drawer)
    }

    fn drawer(
        &self,
        idx: usize,
        item: &DevItem,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let os = Os::current();
        let copied = self.copied_id.as_deref() == Some(item.id.as_str());
        let copy_button = item.command.clone().map(|cmd| {
            let id = item.id.clone();
            let label = if copied {
                "Copied".to_string()
            } else {
                format!("Copy “{cmd}”")
            };
            small(("copy-cmd", idx))
                .outline()
                .border_color(rgb(palette(cx).outline))
                .label(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.copy_command(id.clone(), cmd.clone(), cx);
                }))
        });
        let reveal_button = item.path.clone().map(|path| {
            small(("reveal", idx))
                .outline()
                .border_color(rgb(palette(cx).outline))
                .icon(Icon::from(AppIcon::Reveal))
                .label(format!("Show in {}", os.file_manager()))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.reveal(path.clone(), cx);
                }))
        });
        let has_actions = copy_button.is_some() || reveal_button.is_some();

        div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .pl(px(40.0))
            .pr(px(12.0))
            .pb(px(10.0))
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(rgb(palette(cx).reason))
                    .child(item.explanation.clone()),
            )
            .children(item.path.clone().map(|path| {
                div()
                    .text_size(px(11.0))
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_color(rgb(GREY))
                    .child(path)
            }))
            .when(has_actions, |el| {
                el.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(8.0))
                        .pt(px(2.0))
                        .children(copy_button)
                        .children(reveal_button),
                )
            })
    }

    fn footer(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let trash_name = Os::current().trash_name();
        let (selected_count, review_count, floor, has_known, has_measuring) = {
            let selected_items = self.selected_in_group(cx);
            let selected_count = selected_items.len();
            let review_count = selected_items
                .iter()
                .filter(|item| item.safety == DevSafety::Review)
                .count();
            let mut floor = 0u64;
            let mut has_known = false;
            let mut has_measuring = false;
            for item in &selected_items {
                match item.reclaimable.conservative_bytes() {
                    Some(n) => {
                        has_known = true;
                        floor = floor.saturating_add(n);
                    }
                    None => {
                        if item.reclaimable == ReclaimableSize::Measuring {
                            has_measuring = true;
                        }
                    }
                }
            }
            (
                selected_count,
                review_count,
                floor,
                has_known,
                has_measuring,
            )
        };

        let base = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .min_h(px(52.0))
            .px(px(12.0))
            .py(px(9.0))
            .border_t_1();

        match self.mode {
            CleanupMode::Confirm => {
                let (bg, border) = palette(cx).confirm;
                let detail = if review_count > 0 {
                    format!(
                        "{review_count} marked Review. You can put them back until you empty the \
                         {trash_name}."
                    )
                } else {
                    format!("You can put them back until you empty the {trash_name}.")
                };
                base.bg(rgb(bg))
                    .border_color(rgb(border))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(palette(cx).delete))
                                    .child(format!(
                                        "Move {} to the {trash_name}?",
                                        count_label(selected_count)
                                    )),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(cx.theme().muted_foreground)
                                    .child(detail),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                Button::new("cancel-trash")
                                    .small()
                                    .label("Cancel")
                                    .on_click(cx.listener(|this, _, _, cx| this.cancel_trash(cx))),
                            )
                            .child(
                                filled(Button::new("confirm-trash").small(), RED, 0xd70015, cx)
                                    .label(format!("Move to {trash_name}"))
                                    .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                                        if event.click_count() > 1 {
                                            return;
                                        }
                                        this.confirm_trash(cx);
                                    })),
                            ),
                    )
            }
            CleanupMode::Moving => base.border_color(cx.theme().border).child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .text_size(px(12.5))
                    .text_color(cx.theme().muted_foreground)
                    .child(Spinner::new().small().color(cx.theme().link))
                    .child(format!(
                        "Moving {} to the {trash_name}…",
                        count_label(selected_count)
                    )),
            ),
            CleanupMode::Done {
                moved,
                failed,
                freed_floor,
            } => {
                let (headline, color) = if moved > 0 {
                    let mut text = format!("✓ Moved {} to {trash_name}", count_label(moved));
                    if failed > 0 {
                        text.push_str(&format!(" · {failed} could not be moved"));
                    }
                    (text, rgb(palette(cx).moved))
                } else if failed > 0 {
                    (
                        format!("{failed} could not be moved to {trash_name}"),
                        rgb(palette(cx).delete),
                    )
                } else {
                    ("No items moved".to_string(), rgb(GREY))
                };
                let subtitle = if moved > 0 && freed_floor > 0 {
                    format!(
                        "Empty the {trash_name} to free at least {}.",
                        format_bytes(freed_floor)
                    )
                } else if moved > 0 {
                    format!("Empty the {trash_name} to reclaim space.")
                } else {
                    "See the error on each item above.".to_string()
                };
                base.border_color(cx.theme().border).child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(color)
                                .child(headline),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(cx.theme().muted_foreground)
                                .child(subtitle),
                        ),
                )
            }
            CleanupMode::Idle => {
                if selected_count == 0 {
                    base.border_color(cx.theme().border).child(
                        div()
                            .text_size(px(12.5))
                            .text_color(cx.theme().muted_foreground)
                            .child("Select items to clean up"),
                    )
                } else {
                    let summary = if has_known {
                        Some(format!("Frees at least {}", format_bytes(floor)))
                    } else if has_measuring {
                        Some("Reclaimable size measuring…".to_string())
                    } else {
                        None
                    };
                    base.border_color(cx.theme().border)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .child(format!("{} selected", count_label(selected_count))),
                                )
                                .children(summary.map(|text| {
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(cx.theme().muted_foreground)
                                        .child(text)
                                })),
                        )
                        .child(
                            filled(Button::new("ask-trash").small(), RED, 0xd70015, cx)
                                .label(format!("Move to {trash_name}…"))
                                .on_click(cx.listener(|this, _, _, cx| this.ask_trash(cx))),
                        )
                }
            }
        }
    }
}

fn small(id: impl Into<ElementId>) -> Button {
    Button::new(id).xsmall().h(px(24.0)).px(px(8.0))
}

fn count_label(count: usize) -> String {
    if count == 1 {
        "1 item".to_string()
    } else {
        format!("{count} items")
    }
}

impl Render for DeveloperView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let panel_content: AnyElement = if self.group == DevGroup::Docker {
            self.docker_panel(cx).into_any_element()
        } else {
            self.group_panel(cx).into_any_element()
        };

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
                    .gap(px(12.0))
                    .child(self.rail(cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .rounded(px(10.0))
                            .border_1()
                            .border_color(cx.theme().border)
                            .bg(cx.theme().group_box)
                            .flex()
                            .flex_col()
                            .overflow_hidden()
                            .child(panel_content),
                    ),
            )
    }
}
