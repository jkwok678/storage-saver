//! Storage Saver's colours, light or dark as the system is.

use gpui_kit::component::{ActiveTheme as _, Theme, ThemeMode};
use gpui_kit::{App, Hsla, Rgba, Window, WindowAppearance, rgb, rgba};

/// Colours the kit's theme has no name for, as `0xrrggbb`.
pub struct Palette {
    /// Slices that do not take their colour from a folder's name.
    pub files: u32,
    pub other: u32,
    pub free: u32,
    /// How much brighter a slice gets while the pointer is over it.
    slice_hover: f32,
    pub file_icon: u32,
    /// The bars above and below a table.
    pub table_bar: u32,
    /// Behind a toggle in the header that is on.
    pub toggle_on: u32,
    /// The bars above and below the conversation, and the lines beside them.
    pub bar: u32,
    pub bar_border: u32,
    pub account_bar: u32,
    /// Behind the row of providers.
    pub tab_track: u32,
    pub purple: u32,
    /// From one corner to the other, behind the icon of an empty conversation.
    pub icon_fill: (u32, u32),
    pub starter: u32,
    /// Each of these is a background and what goes on or around it.
    pub reply: (u32, u32),
    pub progress: (u32, u32),
    pub error: (u32, u32),
    pub card: (u32, u32),
    pub moved_card: (u32, u32),
    pub safe: (u32, u32),
    pub review: (u32, u32),
    pub confirm: (u32, u32),
    pub reason: u32,
    pub moved: u32,
    pub outline: u32,
    /// The text of a button that deletes, and behind it under the pointer.
    pub delete: u32,
    pub delete_hover: u32,
    /// With an alpha channel, laid over a reply.
    pub code: u32,
    pub table_head: u32,
}

const LIGHT: Palette = Palette {
    files: 0xb0b0ba,
    other: 0xc8c8d0,
    free: 0xe4e4ea,
    slice_hover: 1.08,
    file_icon: 0x9a9aa0,
    table_bar: 0xf7f7f8,
    toggle_on: 0xe0e0e6,
    bar: 0xfbfbfd,
    bar_border: 0xededf0,
    account_bar: 0xfafafc,
    tab_track: 0xe8e8ed,
    purple: 0x7928ca,
    icon_fill: (0xf0e6ff, 0xe0eeff),
    starter: 0xfbfbfd,
    reply: (0xf4f4f7, 0xe8e8ed),
    progress: (0xf0f4fb, 0x0a84ff),
    error: (0xfff2ee, 0xc45c26),
    card: (0xffffff, 0xdcdce2),
    moved_card: (0xf7faf7, 0xbce3c5),
    safe: (0xe8f8ec, 0x248a3d),
    review: (0xfff4e5, 0xc45c26),
    confirm: (0xfff4f4, 0xffd4d4),
    reason: 0x48484a,
    moved: 0x248a3d,
    outline: 0xd0d0d8,
    delete: 0xd70015,
    delete_hover: 0xfff2f3,
    code: 0x0000000f,
    table_head: 0x0000000a,
};

const DARK: Palette = Palette {
    files: 0x6e6e78,
    other: 0x5a5a62,
    free: 0x3f3f46,
    slice_hover: 1.18,
    file_icon: 0x98989d,
    table_bar: 0x2c2c2e,
    toggle_on: 0x48484a,
    bar: 0x28282b,
    bar_border: 0x323236,
    account_bar: 0x262629,
    tab_track: 0x1c1c1e,
    purple: 0xb794f4,
    icon_fill: (0x3a2254, 0x203554),
    starter: 0x28282c,
    reply: (0x2a2a2e, 0x36363a),
    progress: (0x1c2b42, 0x64b5f6),
    error: (0x3b2816, 0xffaa44),
    card: (0x2c2c30, 0x3c3c42),
    moved_card: (0x1f2a22, 0x2b5434),
    safe: (0x1b3824, 0x4cd964),
    review: (0x3b2816, 0xffaa44),
    confirm: (0x3a1e22, 0x6e2730),
    reason: 0xc7c7cc,
    moved: 0x4cd964,
    outline: 0x48484e,
    delete: 0xff6b78,
    delete_hover: 0x48262b,
    code: 0xffffff1a,
    table_head: 0xffffff14,
};

/// The same in both.
pub const BLUE: u32 = 0x0a84ff;
pub const FOLDER_ICON: u32 = 0x4c9df2;
pub const GREY: u32 = 0x8e8e93;

pub fn palette(cx: &App) -> &'static Palette {
    if cx.theme().is_dark() { &DARK } else { &LIGHT }
}

pub fn init(cx: &mut App) {
    apply(cx.window_appearance(), cx);
}

/// Follows the system from `window`, now and whenever its setting changes.
pub fn follow_system(window: &mut Window, cx: &mut App) {
    apply(window.appearance(), cx);
    window
        .observe_window_appearance(|window, cx| apply(window.appearance(), cx))
        .detach();
}

fn apply(appearance: WindowAppearance, cx: &mut App) {
    let mode = ThemeMode::from(appearance);
    Theme::change(mode, None, cx);
    let dark = mode.is_dark();
    Theme::update(cx, |theme| {
        let color = |light, on_dark| Hsla::from(rgb(if dark { on_dark } else { light }));
        theme.background = color(0xf4f4f5, 0x1c1c1e);
        theme.foreground = color(0x1c1c1e, 0xf5f5f7);
        theme.muted_foreground = color(0x636366, 0xaeaeb2);
        theme.border = color(0xd8d8dd, 0x3a3a3c);
        theme.group_box = color(0xffffff, 0x232326);
        theme.muted = color(0xe8e8ed, 0x2c2c2e);
        // A tab that is on.
        theme.secondary_active = color(0xffffff, 0x48484a);
        theme.button_active = theme.secondary_active;
        theme.danger = rgb(0xc45c26).into();
        theme.link = rgb(BLUE).into();
        theme.link_hover = theme.link;
        theme.link_active = theme.link;
        theme.ring = theme.link;
        // The panel around a table paints these, as a table does not follow its round corners.
        theme.table = gpui_kit::transparent_black();
        theme.table_head = gpui_kit::transparent_black();
        theme.table_head_foreground = color(0x58585c, 0xb8b8bd);
        theme.table_even = color(0xfafafb, 0x262629);
        theme.table_hover = color(0xf0f4fb, 0x2f333d);
        theme.table_active = theme.link;
        theme.table_row_border = color(0xededf0, 0x303033);
    });
}

/// `color` from a palette, with its alpha channel.
pub fn overlay(color: u32) -> Hsla {
    rgba(color).into()
}

/// A slice's colour while the pointer is over it.
pub fn hovered(color: Hsla, cx: &App) -> Hsla {
    let color = Rgba::from(color);
    let amount = palette(cx).slice_hover;
    let brighten = |channel: f32| (channel * amount).min(1.0);
    Hsla::from(Rgba {
        r: brighten(color.r),
        g: brighten(color.g),
        b: brighten(color.b),
        a: color.a,
    })
    .opacity(0.88)
}

#[cfg(test)]
mod tests {
    use gpui_kit::TestAppContext;

    use super::*;

    #[gpui_kit::test]
    fn colours_follow_the_appearance_both_ways(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::init(cx);
            for (appearance, background, bar) in [
                (WindowAppearance::Dark, 0x1c1c1e, DARK.bar),
                (WindowAppearance::Light, 0xf4f4f5, LIGHT.bar),
                (WindowAppearance::VibrantDark, 0x1c1c1e, DARK.bar),
            ] {
                apply(appearance, cx);
                assert_eq!(cx.theme().background, Hsla::from(rgb(background)));
                assert_eq!(palette(cx).bar, bar);
            }
        });
    }
}
