//! Buttons of the panel and Settings that the theme has no variant for.

use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui_kit::{App, Hsla, prelude::*, rgb};

use crate::theme::BLUE;

pub const RED: u32 = 0xff3b30;

/// `button` filled with `color`, with white text.
pub fn filled(button: Button, color: u32, hover: u32, cx: &App) -> Button {
    let hover = Hsla::from(rgb(hover));
    let white = gpui_kit::white();
    button
        .custom(
            ButtonCustomVariant::new(cx)
                .color(rgb(color).into())
                .foreground(white)
                .hover(hover)
                .active(hover),
        )
        .bg(rgb(color))
        .text_color(white)
}

/// The main action, in blue.
pub fn primary(button: Button, cx: &App) -> Button {
    filled(button, BLUE, 0x0071e3, cx)
}
