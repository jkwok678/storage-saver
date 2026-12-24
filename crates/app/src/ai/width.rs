//! The panel's width, changed by dragging its left edge or with the arrow keys.

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{
    App, Context, DispatchPhase, Entity, FocusHandle, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Orientation, Pixels, Render, Role, TestSupportExt as _, Window,
    canvas, div, prelude::*, px,
};

use super::prefs::Prefs;

const DEFAULT_WIDTH: f32 = 380.0;
const MIN_WIDTH: f32 = 320.0;
/// Page padding, the gap beside the panel, and enough room to keep the main view usable.
const RESERVED_WIDTH: f32 = 48.0 + 14.0 + 360.0;
const KEY_STEP: f32 = 20.0;

struct Drag {
    start_x: Pixels,
    start_width: f32,
    moved: bool,
}

/// The handle on the panel's left edge, and the width it sets.
pub struct PanelWidth {
    prefs: Entity<Prefs>,
    /// What the user chose, which a small window may not have room for.
    width: f32,
    drag: Option<Drag>,
    pub(super) focus: FocusHandle,
}

fn max_width(window: &Window) -> f32 {
    MIN_WIDTH.max(f32::from(window.viewport_size().width) - RESERVED_WIDTH)
}

fn clamp(width: f32, window: &Window) -> f32 {
    width.clamp(MIN_WIDTH, max_width(window)).round()
}

impl PanelWidth {
    pub fn new(prefs: Entity<Prefs>, cx: &mut Context<Self>) -> Self {
        let saved = prefs.read(cx).width().filter(|width| *width >= MIN_WIDTH);
        Self {
            prefs,
            width: saved.unwrap_or(DEFAULT_WIDTH),
            drag: None,
            focus: cx.focus_handle().tab_stop(true),
        }
    }

    /// The width the window has room for.
    pub fn shown(&self, window: &Window) -> f32 {
        clamp(self.width, window)
    }

    fn resize(&mut self, width: f32, window: &Window, cx: &mut Context<Self>) {
        self.width = clamp(width, window);
        cx.notify();
    }

    fn save(&self, cx: &mut Context<Self>) {
        let width = self.width;
        self.prefs.update(cx, |prefs, _| prefs.set_width(width));
    }

    fn start_drag(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // Neither focus the handle nor start selecting text.
        window.prevent_default();
        cx.stop_propagation();
        gpui_kit::base::GlobalState::suppress_text_selection(cx);
        if event.click_count == 2 {
            self.resize(DEFAULT_WIDTH, window, cx);
            self.save(cx);
            return;
        }
        self.drag = Some(Drag {
            start_x: event.position.x,
            start_width: self.shown(window),
            moved: false,
        });
        cx.notify();
    }

    fn drag_to(&mut self, x: Pixels, window: &Window, cx: &mut Context<Self>) {
        if let Some(drag) = &mut self.drag {
            drag.moved = true;
            let width = drag.start_width + f32::from(drag.start_x - x);
            self.resize(width, window, cx);
        }
    }

    fn end_drag(&mut self, cx: &mut Context<Self>) {
        if self.drag.take().is_some_and(|drag| drag.moved) {
            self.save(cx);
        }
        cx.notify();
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let step = match event.keystroke.key.as_str() {
            "left" => KEY_STEP,
            "right" => -KEY_STEP,
            _ => return,
        };
        cx.stop_propagation();
        self.resize(self.shown(window) + step, window, cx);
        self.save(cx);
    }
}

/// Follows the pointer wherever it goes until the button is released.
fn drag_listeners(this: Entity<PanelWidth>) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |_, _, window, _| {
            window.on_mouse_event({
                let this = this.clone();
                move |event: &MouseMoveEvent, phase, window, cx: &mut App| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    cx.stop_propagation();
                    this.update(cx, |this, cx| {
                        if event.pressed_button == Some(MouseButton::Left) {
                            this.drag_to(event.position.x, window, cx);
                        } else {
                            // Released where the window could not see it.
                            this.end_drag(cx);
                        }
                    });
                }
            });
            window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx: &mut App| {
                if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                    this.update(cx, |this, cx| this.end_drag(cx));
                }
            });
        },
    )
    .absolute()
    .size_0()
}

impl Render for PanelWidth {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let active = self.drag.is_some() || self.focus.is_focused(window);
        div()
            .id("resize")
            .test_support()
            .group("resize")
            .track_focus(&self.focus)
            .role(Role::Splitter)
            .aria_label("Resize AI Advisor")
            .aria_orientation(Orientation::Vertical)
            .aria_numeric_value(self.shown(window).into())
            .aria_min_numeric_value(MIN_WIDTH.into())
            .aria_max_numeric_value(max_width(window).into())
            .absolute()
            .left_0()
            .top_0()
            .h_full()
            .w(px(8.0))
            .cursor_col_resize()
            .occlude()
            .on_mouse_down(MouseButton::Left, cx.listener(Self::start_drag))
            .on_key_down(cx.listener(Self::on_key))
            .tooltip(|window, cx| {
                gpui_kit::component::tooltip::Tooltip::new("Drag to resize. Double-click to reset.")
                    .build(window, cx)
            })
            .child(
                div()
                    .h_full()
                    .w(px(3.0))
                    .when(active, |this| this.bg(cx.theme().link))
                    .group_hover("resize", |this| this.bg(cx.theme().link)),
            )
            .children(self.drag.is_some().then(|| drag_listeners(cx.entity())))
    }
}
