// Prevents an extra console window on Windows in release.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod diskmap;
mod format;
mod paths;
mod theme;

use std::sync::Arc;

use gpui_kit::{
    App, Bounds, KeyBinding, Menu, MenuItem, TitlebarOptions, WindowBounds, WindowOptions, actions,
    prelude::*, px, size,
};

use diskmap::{CoreBackend, DiskMapView};

actions!(storage_saver, [Quit]);

const TITLE: &str = "Storage Saver";
const QUIT_KEY: &str = if cfg!(target_os = "macos") {
    "cmd-q"
} else {
    "ctrl-q"
};

fn main() {
    // A folder to open can be given as the first argument.
    let path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| paths::Os::current().start_path().into());

    gpui_kit::application().run(move |cx: &mut App| {
        init(cx);
        let bounds = Bounds::centered(None, size(px(960.0), px(720.0)), cx);
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some(TITLE.into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            cx,
            |window, cx| cx.new(|cx| DiskMapView::new(Arc::new(CoreBackend), path, window, cx)),
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}

/// Everything the app sets up before its window opens.
fn init(cx: &mut App) {
    gpui_kit::init(cx);
    theme::init(cx);
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.bind_keys([KeyBinding::new(QUIT_KEY, Quit, None)]);
    cx.set_menus([Menu::new(TITLE).items([MenuItem::action("Quit Storage Saver", Quit)])]);
    cx.on_window_closed(|cx, _| {
        if cx.windows().is_empty() {
            cx.quit();
        }
    })
    .detach();
}
