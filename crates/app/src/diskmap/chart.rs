//! Draws the sunburst and answers the pointer and keyboard.

use std::rc::Rc;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{
    AnyElement, App, Background, Bounds, ClickEvent, Context, FontWeight, Hsla, MouseButton,
    MouseDownEvent, MouseMoveEvent, PathBuilder, Pixels, Point, Role, SharedString, Size, Window,
    anchored, canvas, container_query, deferred, div, pattern_slash, point, prelude::*, px,
    relative, rgb,
};

use super::geometry::{CENTER, VIEWBOX, hit_test, polar, ring, trace_slice};
use super::layout::{LayoutNode, SliceKind, folder_color, total_bytes};
use super::view::DiskMapView;
use crate::format::{format_bytes, percent_of_parent};
use crate::paths::Os;
use crate::theme;

const MAX_SIDE: Pixels = px(560.0);
const PADDING: Pixels = px(16.0);
/// Size of the invisible element that gives a slice keyboard focus and a screen reader label.
const HANDLE: Pixels = px(8.0);

impl DiskMapView {
    pub(super) fn chart(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        container_query(move |size: Size<Pixels>, window, cx| {
            let side = (size.width.min(size.height).min(MAX_SIDE) - PADDING * 2.0).max(px(0.0));
            let chart = view.update(cx, |this, cx| this.chart_square(side, window, cx));
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(chart)
        })
    }

    fn node_at(&self, position: Point<Pixels>) -> Option<&LayoutNode> {
        let bounds = self.chart_bounds.get();
        let side = bounds.size.width;
        if side <= px(0.0) {
            return None;
        }
        let offset = position - bounds.origin;
        hit_test(
            &self.nodes,
            offset.x / side * VIEWBOX,
            offset.y / side * VIEWBOX,
        )
    }

    fn chart_square(
        &mut self,
        side: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let hovered = self.pointer.and_then(|pointer| self.node_at(pointer));
        let tooltip = self
            .pointer
            .zip(hovered)
            .map(|(pointer, node)| tooltip(node, pointer, cx));
        let zoomable = hovered.is_some_and(|node| node.clickable);

        let scan = self.scan.read(cx);
        let total = total_bytes(scan.entries(self.path(cx)));
        let size = if scan.root_scanning && total == 0 {
            "Measuring…".to_string()
        } else {
            format_bytes(total)
        };
        let name = Os::current()
            .breadcrumbs(self.path(cx))
            .pop()
            .map_or_else(|| self.path(cx).to_string(), |crumb| crumb.label);

        let slices = Slices {
            nodes: self.nodes.clone(),
            hovered: hovered
                .filter(|node| node.kind == SliceKind::Folder)
                .map(|node| node.id.clone()),
            focused: self
                .slice_focus
                .iter()
                .find(|(_, focus)| window.last_input_was_keyboard() && focus.is_focused(window))
                .map(|(id, _)| id.clone()),
            gap: cx.theme().group_box,
            focus: cx.theme().ring,
        };
        let chart_bounds = self.chart_bounds.clone();

        div()
            .id("sunburst")
            .debug_selector(|| "sunburst".into())
            .role(Role::Figure)
            .aria_label(format!("Disk map of {name}, {size}"))
            .relative()
            .size(side)
            .when(zoomable, |chart| chart.cursor_pointer())
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                this.pointer = Some(event.position);
                cx.notify();
            }))
            .on_hover(cx.listener(|this, inside: &bool, _, cx| {
                if !inside {
                    this.pointer = None;
                    cx.notify();
                }
            }))
            .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                let path = this
                    .node_at(event.position())
                    .filter(|node| node.clickable && !event.is_keyboard())
                    .and_then(|node| node.path.clone());
                if let Some(path) = path {
                    this.navigate(path, window, cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    let path = this
                        .node_at(event.position)
                        .and_then(|node| node.path.as_deref());
                    if let Some(path) = path {
                        cx.reveal_path(path.as_ref());
                    }
                }),
            )
            .child(
                canvas(
                    move |bounds, _, _| chart_bounds.set(bounds),
                    move |bounds, _, window, cx| slices.paint(bounds, window, cx),
                )
                .size_full(),
            )
            .children(self.slice_handles(cx))
            .child(centre_label(name, size, cx))
            .children(tooltip)
    }

    /// The slices are painted, not elements, so each gets a small invisible one on top of it.
    fn slice_handles(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        self.nodes
            .iter()
            .map(|node| {
                let (inner, outer) = ring(node.depth);
                let (x, y) = polar((inner + outer) / 2.0, (node.start + node.end) / 2.0);
                let handle = div()
                    .id(SharedString::from(node.id.clone()))
                    .absolute()
                    .left(relative(x / VIEWBOX))
                    .top(relative(y / VIEWBOX))
                    .ml(-HANDLE / 2.0)
                    .mt(-HANDLE / 2.0)
                    .size(HANDLE)
                    .aria_label(node.label());
                match (self.slice_focus.get(&node.id), node.path.clone()) {
                    (Some(focus), Some(path)) => handle
                        .role(Role::Button)
                        .track_focus(focus)
                        .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                            // The chart itself handles the mouse.
                            if event.is_keyboard() {
                                this.navigate(path.clone(), window, cx);
                            }
                        }))
                        .into_any_element(),
                    _ => handle.role(Role::Image).into_any_element(),
                }
            })
            .collect()
    }
}

struct Slices {
    nodes: Rc<[LayoutNode]>,
    hovered: Option<String>,
    focused: Option<String>,
    /// Drawn around every slice to set it apart from the next.
    gap: Hsla,
    focus: Hsla,
}

impl Slices {
    fn paint(&self, bounds: Bounds<Pixels>, window: &mut Window, cx: &App) {
        let scale = bounds.size.width / VIEWBOX;
        for node in self.nodes.iter() {
            let mut fill = PathBuilder::fill();
            if !trace_slice(&mut fill, node, bounds.origin, scale) {
                continue;
            }
            if let Ok(path) = fill.build() {
                window.paint_path(path, self.fill(node, scale, cx));
            }
            self.outline(node, bounds, 0.45, self.gap, window);
        }
        // Last, so the slices around it do not cover its edge.
        if let Some(node) = self
            .nodes
            .iter()
            .find(|node| self.focused.as_ref() == Some(&node.id))
        {
            self.outline(node, bounds, 0.8, self.focus, window);
        }
    }

    fn outline(
        &self,
        node: &LayoutNode,
        bounds: Bounds<Pixels>,
        width: f32,
        color: Hsla,
        window: &mut Window,
    ) {
        let scale = bounds.size.width / VIEWBOX;
        let mut stroke = PathBuilder::stroke(scale * width);
        if trace_slice(&mut stroke, node, bounds.origin, scale)
            && let Ok(path) = stroke.build()
        {
            window.paint_path(path, color);
        }
    }

    fn fill(&self, node: &LayoutNode, scale: Pixels, cx: &App) -> Background {
        if node.pending {
            let unit = f32::from(scale);
            return pattern_slash(rgb(theme::GREY).opacity(0.7), unit * 0.5, unit * 1.6);
        }
        let color = match (node.kind, node.hue) {
            (SliceKind::Folder, hue) => folder_color(hue.unwrap_or(0), node.depth),
            (SliceKind::Files, _) => rgb(theme::palette(cx).files).into(),
            (SliceKind::Other, _) => rgb(theme::palette(cx).other).into(),
            (SliceKind::Free, _) => rgb(theme::palette(cx).free).into(),
        };
        if self.hovered.as_ref() == Some(&node.id) {
            return theme::hovered(color, cx).into();
        }
        color.into()
    }
}

fn centre_label(name: String, size: String, cx: &App) -> impl IntoElement + use<> {
    let width = 0.24;
    div()
        .absolute()
        .inset_0()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .left(relative(CENTER / VIEWBOX - width / 2.0))
        .w(relative(width))
        .child(
            div()
                .max_w_full()
                .truncate()
                .text_size(px(13.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(cx.theme().foreground)
                .child(name),
        )
        .child(
            div()
                .max_w_full()
                .truncate()
                .text_size(px(11.0))
                .text_color(cx.theme().muted_foreground)
                .child(size),
        )
}

fn tooltip(node: &LayoutNode, pointer: Point<Pixels>, cx: &App) -> impl IntoElement + use<> {
    let details = match node.bytes.filter(|_| !node.pending) {
        None => vec!["Measuring…".to_string()],
        Some(bytes) => vec![
            format_bytes(bytes),
            percent_of_parent(bytes, node.parent_bytes),
        ],
    };
    deferred(
        anchored()
            .position(pointer + point(px(14.0), px(-8.0)))
            .snap_to_window_with_margin(px(8.0))
            .child(
                div()
                    .debug_selector(|| "tooltip".into())
                    .max_w(px(240.0))
                    .px(px(11.0))
                    .py(px(7.0))
                    .rounded(px(8.0))
                    .shadow_lg()
                    .bg(cx.theme().popover)
                    .border_1()
                    .border_color(cx.theme().border)
                    .text_color(cx.theme().popover_foreground)
                    .text_size(px(12.5))
                    .child(
                        div()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(node.name.clone()),
                    )
                    .children(details.into_iter().map(|line| {
                        div()
                            .text_size(px(11.5))
                            .text_color(cx.theme().muted_foreground)
                            .child(line)
                    })),
            ),
    )
}
