//! The Disk Map view: breadcrumbs, scan status and the chart.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Disableable as _};
use gpui_kit::{
    App, Bounds, Context, Entity, FocusHandle, Focusable, Pixels, Point, Subscription, Window, div,
    prelude::*, px,
};

use super::layout::{LayoutNode, layout_sunburst};
use super::scan::SunburstScan;
use crate::crumbs::{breadcrumbs, location_bar};
use crate::format::scan_status;
use crate::paths::Os;
use crate::state::{AppEvent, AppState};

pub struct DiskMapView {
    pub(super) state: Entity<AppState>,
    pub(super) scan: Entity<SunburstScan>,
    pub(super) nodes: Rc<[LayoutNode]>,
    /// One per slice that can be opened, by slice id.
    pub(super) slice_focus: HashMap<String, FocusHandle>,
    /// Where the pointer is while it is over the chart.
    pub(super) pointer: Option<Point<Pixels>>,
    /// Where the chart was last drawn.
    pub(super) chart_bounds: Rc<Cell<Bounds<Pixels>>>,
    focus: FocusHandle,
    _subscriptions: [Subscription; 3],
}

impl DiskMapView {
    pub fn new(state: Entity<AppState>, _: &mut Window, cx: &mut Context<Self>) -> Self {
        let backend = state.read(cx).backend();
        let scan = cx.new(|_| SunburstScan::new(backend));
        let subscriptions = [
            cx.observe(&scan, |this, _, cx| this.relayout(cx)),
            // Free space has its own ring.
            cx.observe(&state, |this, _, cx| this.relayout(cx)),
            cx.subscribe(&state, |this, _, event, cx| match event {
                AppEvent::PathChanged | AppEvent::FolderChanged => this.load(false, cx),
                AppEvent::Trashed(_) => {}
            }),
        ];
        let mut this = Self {
            state,
            scan,
            nodes: Rc::new([]),
            slice_focus: HashMap::new(),
            pointer: None,
            chart_bounds: Rc::default(),
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        };
        this.load(false, cx);
        this
    }

    pub(super) fn path<'a>(&self, cx: &'a App) -> &'a str {
        self.state.read(cx).path()
    }

    pub(super) fn navigate(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        // The slice that was focused is about to go away.
        self.focus.focus(window, cx);
        self.state.update(cx, |state, cx| state.set_path(path, cx));
    }

    fn load(&mut self, refresh: bool, cx: &mut Context<Self>) {
        let path = self.path(cx).to_string();
        self.scan
            .update(cx, |scan, cx| scan.start(path, refresh, cx));
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.load(true, cx);
        self.state.update(cx, |state, cx| state.refresh_summary(cx));
    }

    fn relayout(&mut self, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let listings = &self.scan.read(cx).listings;
        let (path, available) = (state.path(), state.available());
        self.nodes = layout_sunburst(Os::current(), path, listings, available).into();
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
        scan_status(scan.entries(self.path(cx)), scan.root_scanning)
    }

    /// Shown in place of the chart when there is nothing to draw.
    pub(super) fn message(&self, cx: &App) -> Option<String> {
        let scan = self.scan.read(cx);
        if scan.error.is_some() {
            return scan.error.clone();
        }
        (!scan.scanning && scan.entries(self.path(cx)).is_empty())
            .then(|| "This folder is empty.".into())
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
            .on_click(cx.listener(|this, _, _, cx| this.refresh(cx)));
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

        let view = cx.entity();
        let crumbs = breadcrumbs(self.path(cx), cx, move |path, window, cx| {
            view.update(cx, |this, cx| this.navigate(path, window, cx));
        });

        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(location_bar(crumbs, self.status(cx), refresh, cx))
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
