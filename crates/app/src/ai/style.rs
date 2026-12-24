//! Colours of the panel and Settings that the theme has no name for.

use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui_kit::{App, Hsla, prelude::*, rgb};

pub const PURPLE: u32 = 0xb794f4;
pub const RED: u32 = 0xff3b30;
pub const GREEN: u32 = 0x4cd964;
/// The bars above and below the conversation, and the lines beside them.
pub const BAR: u32 = 0x28282b;
pub const BAR_BORDER: u32 = 0x323236;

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
    filled(button, 0x0a84ff, 0x0071e3, cx)
}
