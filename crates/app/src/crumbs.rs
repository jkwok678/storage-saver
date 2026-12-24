//! The row above a view: the trail of folders, its status and its button.

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::{App, IntoElement, Role, SharedString, Window, div, prelude::*, px};

use crate::paths::Os;

/// Links to every folder above `path`. `on_open` gets the one that was chosen.
pub fn breadcrumbs<F>(path: &str, cx: &App, on_open: F) -> impl IntoElement + use<F>
where
    F: Fn(String, &mut Window, &mut App) + Clone + 'static,
{
    let muted = cx.theme().muted_foreground;
    let crumbs = Os::current().breadcrumbs(path);
    let last = crumbs.len() - 1;
    div()
        .id("crumbs")
        .role(Role::Navigation)
        .aria_label("Folder")
        .flex()
        .flex_wrap()
        .gap(px(4.0))
        .min_w_0()
        .children(crumbs.into_iter().enumerate().map(move |(index, crumb)| {
            let separator = (index > 0).then(|| div().text_color(muted).child("/"));
            let item = if index == last {
                div().child(crumb.label).into_any_element()
            } else {
                let on_open = on_open.clone();
                Button::new(("crumb", index))
                    .link()
                    .compact()
                    .label(crumb.label)
                    .on_click(move |_, window, cx| on_open(crumb.path.clone(), window, cx))
                    .into_any_element()
            };
            div().flex().gap(px(4.0)).children(separator).child(item)
        }))
}

/// `crumbs`, with `status` and `button` at the far end.
pub fn location_bar(
    crumbs: impl IntoElement,
    status: impl Into<SharedString>,
    button: Button,
    cx: &App,
) -> impl IntoElement {
    let status = div()
        .text_color(cx.theme().muted_foreground)
        .child(status.into());
    div()
        .flex()
        .items_start()
        .justify_between()
        .gap(px(16.0))
        .child(crumbs.into_any_element())
        .child(
            div()
                .flex()
                .flex_shrink_0()
                .gap(px(12.0))
                .child(status)
                .child(button),
        )
}
