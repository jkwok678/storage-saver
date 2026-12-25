//! The version of the app, and getting a newer one.

use gpui_kit::component::button::Button;
use gpui_kit::component::live_region::LiveRegion;
use gpui_kit::component::progress::Progress;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _};
use gpui_kit::{App, Context, FontWeight, Role, div, prelude::*, px, rgb};

use super::SettingsView;
use crate::ai::{error_banner, style};
use crate::icons;
use crate::theme::palette;
use crate::updates::{CURRENT_VERSION, Status, Updates};

const RELEASES: &str = "https://github.com/jkwok678/storage-saver-for-developers/releases/tag/v";

impl SettingsView {
    pub(super) fn updates_section(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let updates = self.updates.read(cx);
        let error = updates.error().map(ToString::to_string);
        let automatic = updates.automatic();
        let can_update = updates.obstacle().is_none();
        let percent = match updates.status() {
            Status::Downloading(_, percent) => Some(f32::from(*percent)),
            _ => None,
        };
        let notes = updates.status().version().map(|version| {
            let url = format!("{RELEASES}{version}");
            Button::new("notes")
                .outline()
                .small()
                .label("What’s new")
                .on_click(move |_, _, cx| cx.open_url(&url))
        });
        let status = status_text(updates);

        div()
            .id("updates")
            .role(Role::Region)
            .aria_label("Updates")
            .mt(px(12.0))
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(
                div()
                    .id("updates-title")
                    .role(Role::Heading)
                    .aria_label("Updates")
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Updates"),
            )
            .child(
                div()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(cx.theme().border)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(8.0))
                            .px(px(12.0))
                            .py(px(10.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(10.0))
                                    .child(icons::logo(32.0))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .child(
                                                div()
                                                    .text_size(px(13.0))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .child(format!(
                                                        "Storage Saver {CURRENT_VERSION}"
                                                    )),
                                            )
                                            .child(
                                                LiveRegion::new("update-status", status)
                                                    .text_size(px(12.0))
                                                    .text_color(cx.theme().muted_foreground),
                                            ),
                                    )
                                    .children(notes)
                                    .children(self.update_button(cx)),
                            )
                            .children(percent.map(|percent| {
                                Progress::new("update-progress")
                                    .color(cx.theme().link)
                                    .value(percent)
                                    .accessibility_label("Update download")
                            })),
                    )
                    .when(can_update, |this| {
                        this.child(div().h(px(1.0)).bg(rgb(palette(cx).bar_border)))
                            .child(
                                div().px(px(12.0)).py(px(10.0)).child(
                                    Switch::new("automatic")
                                        .small()
                                        .checked(automatic)
                                        .label("Check for updates when the app starts")
                                        .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                            this.updates.update(cx, |updates, cx| {
                                                updates.set_automatic(*checked, cx)
                                            });
                                        })),
                                ),
                            )
                    }),
            )
            .children(error.map(|error| error_banner(error, cx)))
    }

    /// The next step, or nothing in a copy that cannot update.
    fn update_button(&self, cx: &mut Context<Self>) -> Option<Button> {
        let updates = self.updates.read(cx);
        if updates.obstacle().is_some() {
            return None;
        }
        type Step = fn(&mut Updates, &mut Context<Updates>);
        let (label, step): (_, Option<Step>) = match updates.status() {
            Status::Unknown | Status::UpToDate => ("Check for updates", Some(Updates::check)),
            Status::Checking => ("Checking…", None),
            Status::Available(_) => ("Download", Some(Updates::download)),
            Status::Downloading(..) => ("Downloading…", None),
            Status::Ready(_) => ("Update and restart", Some(Updates::install)),
            Status::Installing(_) => ("Installing…", None),
        };
        let button = Button::new("update-step").small();
        let button = if updates.status().version().is_some() {
            style::primary(button, cx as &App)
        } else {
            button.outline()
        };
        Some(
            button
                .label(label)
                .disabled(step.is_none())
                .when(step.is_none(), |this| this.opacity(0.55))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(step) = step {
                        this.updates.update(cx, step);
                    }
                })),
        )
    }
}

fn status_text(updates: &Updates) -> String {
    if let Some(obstacle) = updates.obstacle() {
        return obstacle.into();
    }
    match updates.status() {
        Status::Unknown => "Not checked for updates yet".into(),
        Status::Checking => "Checking for updates…".into(),
        Status::UpToDate => "Up to date".into(),
        Status::Available(version) => format!("Version {version} is available"),
        // Without the percentage, which a screen reader would read out at every step.
        Status::Downloading(version, _) => format!("Downloading version {version}…"),
        Status::Ready(version) => format!("Version {version} is ready to install"),
        Status::Installing(version) => format!("Installing version {version}…"),
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{TestAppContext, VisualTestContext};

    use crate::settings::tests::open_with;
    use crate::updates::tests::FakeUpdates;

    fn step(cx: &mut VisualTestContext) -> Option<String> {
        cx.update(|window, cx| {
            window.render_frame(cx);
            let button = window.try_find("update-step")?;
            button.label().map(Into::into)
        })
    }

    fn click(id: &'static str, cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            window.render_frame(cx);
            window.click(id, cx);
        });
        cx.run_until_parked();
    }

    #[gpui_kit::test]
    fn one_button_leads_through_the_update(cx: &mut TestAppContext) {
        let (view, cx) = open_with(vec![], FakeUpdates::offering("9.0.0"), cx);
        assert_eq!(step(cx).as_deref(), Some("Download"));
        click("update-step", cx);
        assert_eq!(step(cx).as_deref(), Some("Update and restart"));

        click("automatic", cx);
        assert!(!view.read_with(cx, |view, cx| view.updates.read(cx).automatic()));
    }

    #[gpui_kit::test]
    fn a_copy_that_cannot_update_says_why(cx: &mut TestAppContext) {
        let updates = FakeUpdates {
            obstacle: Some("Not installed".into()),
            ..FakeUpdates::default()
        };
        let (view, cx) = open_with(vec![], updates, cx);
        assert_eq!(step(cx), None);
        view.read_with(cx, |view, cx| {
            assert_eq!(super::status_text(view.updates.read(cx)), "Not installed");
        });
    }
}
