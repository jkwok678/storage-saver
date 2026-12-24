//! The Disk Map view: breadcrumbs, scan status and the chart.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Disableable as _};
use gpui_kit::{
    App, Bounds, Context, Entity, FocusHandle, Focusable, Pixels, Point, Role, Subscription, Task,
    Window, div, prelude::*, px,
};

use super::layout::{LayoutNode, layout_sunburst};
use super::scan::{Backend, SunburstScan};
use crate::format::scan_status;
use crate::paths::Os;

pub struct DiskMapView {
    backend: Arc<dyn Backend>,
    pub(super) path: String,
    pub(super) scan: Entity<SunburstScan>,
    /// Free bytes on the volume being viewed.
    available: Option<u64>,
    available_task: Task<()>,
    pub(super) nodes: Rc<[LayoutNode]>,
    /// One per slice that can be opened, by slice id.
    pub(super) slice_focus: HashMap<String, FocusHandle>,
    /// Where the pointer is while it is over the chart.
    pub(super) pointer: Option<Point<Pixels>>,
    /// Where the chart was last drawn.
    pub(super) chart_bounds: Rc<Cell<Bounds<Pixels>>>,
    focus: FocusHandle,
    _subscription: Subscription,
}

impl DiskMapView {
    pub fn new(
        backend: Arc<dyn Backend>,
        path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let scan = cx.new(|_| SunburstScan::new(backend.clone()));
        let subscription = cx.observe(&scan, |this, _, cx| this.relayout(cx));
        let mut this = Self {
            backend,
            path,
            scan,
            available: None,
            available_task: Task::ready(()),
            nodes: Rc::new([]),
            slice_focus: HashMap::new(),
            pointer: None,
            chart_bounds: Rc::default(),
            focus: cx.focus_handle(),
            _subscription: subscription,
        };
        this.focus.focus(window, cx);
        this.load(false, cx);
        this
    }

    pub(super) fn navigate(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let os = Os::current();
        if os.volume_of(&path) != os.volume_of(&self.path) {
            self.available = None;
        }
        self.path = path;
        // The slice that was focused is about to go away.
        self.focus.focus(window, cx);
        self.load(false, cx);
    }

    fn load(&mut self, refresh: bool, cx: &mut Context<Self>) {
        let path = self.path.clone();
        self.scan
            .update(cx, |scan, cx| scan.start(path, refresh, cx));

        let volume = Os::current().volume_of(&self.path);
        let backend = self.backend.clone();
        let available = cx.background_spawn(async move { backend.available(&volume) });
        self.available_task = cx.spawn(async move |this, cx| {
            let available = available.await;
            this.update(cx, |this, cx| {
                this.available = available;
                this.relayout(cx);
            })
            .ok();
        });
    }

    fn relayout(&mut self, cx: &mut Context<Self>) {
        let listings = &self.scan.read(cx).listings;
        self.nodes = layout_sunburst(Os::current(), &self.path, listings, self.available).into();
        let mut old = std::mem::take(&mut self.slice_focus);
        self.slice_focus = self
            .nodes
            .iter()
            .filter(|node| node.clickable)
            .map(|node| {
                let focus = old
                    .remove(&node.id)
                    .unwrap_or_else(|| cx.focus_handle().tab_stop(true));
                (node.id.clone(), focus)
            })
            .collect();
        cx.notify();
    }

    pub(super) fn status(&self, cx: &App) -> String {
        let scan = self.scan.read(cx);
        if let Some(error) = &scan.error {
            return error.clone();
        }
        if scan.scanning && !scan.root_scanning {
            return "Reading nested folders…".into();
        }
        scan_status(scan.entries(&self.path), scan.root_scanning)
    }

    /// Shown in place of the chart when there is nothing to draw.
    pub(super) fn message(&self, cx: &App) -> Option<String> {
        let scan = self.scan.read(cx);
        if scan.error.is_some() {
            return scan.error.clone();
        }
        (!scan.scanning && scan.entries(&self.path).is_empty())
            .then(|| "This folder is empty.".into())
    }

    fn breadcrumbs(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let crumbs = Os::current().breadcrumbs(&self.path);
        let last = crumbs.len() - 1;
        div()
            .id("crumbs")
            .role(Role::Navigation)
            .aria_label("Folder")
            .flex()
            .flex_wrap()
            .gap(px(4.0))
            .min_w_0()
            .children(crumbs.into_iter().enumerate().map(|(index, crumb)| {
                let separator =
                    (index > 0).then(|| div().text_color(cx.theme().muted_foreground).child("/"));
                let item = if index == last {
                    div().child(crumb.label).into_any_element()
                } else {
                    Button::new(("crumb", index))
                        .link()
                        .compact()
                        .label(crumb.label)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.navigate(crumb.path.clone(), window, cx);
                        }))
                        .into_any_element()
                };
                div().flex().gap(px(4.0)).children(separator).child(item)
            }))
    }
}

impl Focusable for DiskMapView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for DiskMapView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let scan = self.scan.read(cx);
        let failed = scan.error.is_some();
        let refresh = Button::new("refresh")
            .link()
            .compact()
            .label("Refresh")
            .disabled(scan.scanning)
            .on_click(cx.listener(|this, _, _, cx| this.load(true, cx)));
        let content = match self.message(cx) {
            Some(message) => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_color(if failed {
                    cx.theme().danger
                } else {
                    cx.theme().muted_foreground
                })
                .child(message)
                .into_any_element(),
            None => self.chart(cx).into_any_element(),
        };

        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .px(px(24.0))
            .pt(px(22.0))
            .pb(px(16.0))
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .text_size(px(15.0))
            .child(
                div()
                    .flex()
                    .items_start()
                    .justify_between()
                    .gap(px(16.0))
                    .child(self.breadcrumbs(cx))
                    .child(
                        div()
                            .flex()
                            .items_start()
                            .flex_shrink_0()
                            .gap(px(12.0))
                            .child(
                                div()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(self.status(cx)),
                            )
                            .child(refresh),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .rounded(px(10.0))
                    .border_1()
                    .border_color(cx.theme().border)
                    .bg(cx.theme().group_box)
                    .child(content),
            )
    }
}
