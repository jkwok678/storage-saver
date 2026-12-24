//! Storage Saver's colours. The app is always dark, whatever the system setting.

use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::{App, Hsla, Rgba, WindowAppearance, rgb};

/// Colours of the slices that do not take theirs from a folder's name.
pub const FILES: u32 = 0x6e6e78;
pub const OTHER: u32 = 0x5a5a62;
pub const FREE: u32 = 0x3f3f46;
pub const PENDING: u32 = 0x8e8e93;

pub fn init(cx: &mut App) {
    // Darkens what the system draws, such as the title bar.
    cx.set_window_appearance(Some(WindowAppearance::Dark));
    Theme::change(ThemeMode::Dark, None, cx);
    Theme::update(cx, |theme| {
        let color = |hex| Hsla::from(rgb(hex));
        theme.background = color(0x1c1c1e);
        theme.foreground = color(0xf5f5f7);
        theme.muted_foreground = color(0xaeaeb2);
        theme.border = color(0x3a3a3c);
        theme.group_box = color(0x232326);
        theme.muted = color(0x2c2c2e);
        // A tab or toggle that is on.
        theme.secondary_active = color(0x48484a);
        theme.button_active = theme.secondary_active;
        theme.danger = color(0xc45c26);
        theme.link = color(0x0a84ff);
        theme.link_hover = theme.link;
        theme.link_active = theme.link;
        theme.ring = theme.link;
        // The panel around a table paints these, as a table does not follow its round corners.
        theme.table = gpui_kit::transparent_black();
        theme.table_head = gpui_kit::transparent_black();
        theme.table_head_foreground = color(0xb8b8bd);
        theme.table_even = color(0x262629);
        theme.table_hover = color(0x2f333d);
        theme.table_active = theme.link;
        theme.table_row_border = color(0x303033);
    });
}

/// A slice's colour while the pointer is over it.
pub fn hovered(color: Hsla) -> Hsla {
    let color = Rgba::from(color);
    let brighten = |channel: f32| (channel * 1.18).min(1.0);
    Hsla::from(Rgba {
        r: brighten(color.r),
        g: brighten(color.g),
        b: brighten(color.b),
        a: color.a,
    })
    .opacity(0.88)
}
