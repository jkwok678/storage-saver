//! The window: header, capacity, the current view, and the AI Advisor beside it.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::{ActiveTheme as _, Icon, Selectable as _, Sizable as _};
use gpui_kit::{
    AnyElement, App, Context, Entity, FocusHandle, FontWeight, Role, SharedString, Subscription,
    Window, div, prelude::*, px, rgb,
};

use crate::OpenSettings;
use crate::ai::{AiAdvisorPanel, AiPanelEvent, AiProviders, style};
use crate::browse::BrowseView;
use crate::developer::{DeveloperEvent, DeveloperView};
use crate::diskmap::DiskMapView;
use crate::format::format_bytes;
use crate::icons::{self, AppIcon};
use crate::largest::LargestFilesView;
use crate::paths::Os;
use crate::settings::SettingsView;
use crate::state::AppState;
use crate::theme;
use crate::updates::Updates;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Browse,
    DiskMap,
    LargestFiles,
    Developer,
    Settings,
}

const TABS: [(View, &str); 4] = [
    (View::Browse, "Browse"),
    (View::DiskMap, "Disk Map"),
    (View::LargestFiles, "Largest Files"),
    (View::Developer, "Developer"),
];

/// Built when its tab is opened and dropped when it is left, which stops its scan.
enum Content {
    Browse(Entity<BrowseView>),
    DiskMap(Entity<DiskMapView>),
    LargestFiles(Entity<LargestFilesView>),
    Developer(Entity<DeveloperView>),
    Settings(Entity<SettingsView>),
}

impl Content {
    fn element(&self) -> AnyElement {
        match self {
            Self::Browse(view) => view.clone().into_any_element(),
            Self::DiskMap(view) => view.clone().into_any_element(),
            Self::LargestFiles(view) => view.clone().into_any_element(),
            Self::Developer(view) => view.clone().into_any_element(),
            Self::Settings(view) => view.clone().into_any_element(),
        }
    }
}

pub struct Shell {
    state: Entity<AppState>,
    providers: Entity<AiProviders>,
    updates: Entity<Updates>,
    view: View,
    content: Content,
    /// Built the first time it is opened, then kept with its conversation.
    ai_panel: Option<Entity<AiAdvisorPanel>>,
    ai_open: bool,
    focus: FocusHandle,
    _state_changed: Subscription,
    _updates_changed: Subscription,
    ai_events: Option<Subscription>,
    developer_events: Option<Subscription>,
}

impl Shell {
    pub fn new(
        state: Entity<AppState>,
        updates: Entity<Updates>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        // Keyboard input goes nowhere until something has focus.
        focus.focus(window, cx);
        listen_for_settings(window, cx);
        theme::follow_system(window, cx);
        let backend = state.read(cx).backend();
        Self {
            providers: cx.new(|_| AiProviders::new(backend)),
            view: View::Browse,
            content: Content::Browse(cx.new(|cx| BrowseView::new(state.clone(), window, cx))),
            ai_panel: None,
            ai_open: false,
            focus,
            _state_changed: cx.observe(&state, |_, _, cx| cx.notify()),
            _updates_changed: cx.observe(&updates, |_, _, cx| cx.notify()),
            ai_events: None,
            developer_events: None,
            state,
            updates,
        }
    }

    pub fn show(&mut self, view: View, window: &mut Window, cx: &mut Context<Self>) {
        if view == self.view {
            return;
        }
        let state = self.state.clone();
        self.view = view;
        self.developer_events = None;
        self.content = match view {
            View::Browse => Content::Browse(cx.new(|cx| BrowseView::new(state, window, cx))),
            View::DiskMap => Content::DiskMap(cx.new(|cx| DiskMapView::new(state, window, cx))),
            View::LargestFiles => {
                Content::LargestFiles(cx.new(|cx| LargestFilesView::new(state, window, cx)))
            }
            View::Developer => {
                let dev = cx.new(|cx| DeveloperView::new(state, window, cx));
                self.developer_events = Some(cx.subscribe_in(
                    &dev,
                    window,
                    |this, _, event: &DeveloperEvent, window, cx| match event {
                        DeveloperEvent::AskAi { prompt } => {
                            this.open_ai_with_prompt(prompt, window, cx);
                        }
                    },
                ));
                Content::Developer(dev)
            }
            View::Settings => {
                let (providers, updates) = (self.providers.clone(), self.updates.clone());
                Content::Settings(cx.new(|cx| SettingsView::new(providers, updates, window, cx)))
            }
        };
        cx.notify();
    }

    fn ensure_ai_panel(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<AiAdvisorPanel> {
        if let Some(panel) = &self.ai_panel {
            return panel.clone();
        }
        let (state, providers) = (self.state.clone(), self.providers.clone());
        let panel = cx.new(|cx| AiAdvisorPanel::new(state, providers, window, cx));
        self.ai_events = Some(cx.subscribe_in(
            &panel,
            window,
            |this, _, event: &AiPanelEvent, window, cx| match event {
                AiPanelEvent::Close => {
                    this.ai_open = false;
                    this.focus.focus(window, cx);
                    cx.notify();
                }
                AiPanelEvent::OpenSettings => this.show(View::Settings, window, cx),
            },
        ));
        self.ai_panel = Some(panel.clone());
        panel
    }

    fn open_ai_with_prompt(&mut self, prompt: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.ai_open = true;
        let panel = self.ensure_ai_panel(window, cx);
        panel.update(cx, |panel, cx| panel.ask(prompt, window, cx));
        cx.notify();
    }

    pub(crate) fn toggle_ai(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ai_open = !self.ai_open;
        if self.ai_open {
            self.ensure_ai_panel(window, cx);
        }
        cx.notify();
    }

    fn header(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let tabs = TABS.map(|(view, label)| {
            let selected = self.view == view;
            Button::new(label)
                .ghost()
                .small()
                .label(label)
                .selected(selected)
                .toggled(selected)
                .on_click(cx.listener(move |this, _, window, cx| this.show(view, window, cx)))
        });
        let toggle_on = rgb(theme::palette(cx).toggle_on);
        let in_settings = self.view == View::Settings;
        // Settings shows the update itself.
        let update = self.updates.read(cx).status().version().is_some() && !in_settings;
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(16.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(icons::logo(28.0))
                    .child(
                        div()
                            .id("title")
                            .role(Role::Heading)
                            .text_size(px(22.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Storage"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        div()
                            .id("views")
                            .role(Role::Navigation)
                            .aria_label("Views")
                            .flex()
                            .gap(px(2.0))
                            .p(px(2.0))
                            .rounded(px(8.0))
                            .bg(cx.theme().muted)
                            .children(tabs),
                    )
                    .when(update, |this| {
                        let button = Button::new("update").small().label("Update available");
                        this.child(style::primary(button, cx).on_click(
                            cx.listener(|this, _, window, cx| {
                                this.show(View::Settings, window, cx)
                            }),
                        ))
                    })
                    .child(
                        Button::new("ai")
                            .ghost()
                            .small()
                            .border_1()
                            .border_color(cx.theme().border)
                            .icon(Icon::from(AppIcon::Sparkles))
                            .label("AI Advisor")
                            .selected(self.ai_open)
                            .toggled(self.ai_open)
                            .when(self.ai_open, |this| this.bg(toggle_on))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.toggle_ai(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("settings")
                            .ghost()
                            .small()
                            .border_1()
                            .border_color(cx.theme().border)
                            .icon(Icon::from(AppIcon::Gear))
                            .accessibility_label("Settings")
                            .tooltip(format!("Settings ({})", Os::current().settings_shortcut()))
                            .selected(in_settings)
                            .toggled(in_settings)
                            .when(in_settings, |this| this.bg(toggle_on))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let next = if in_settings {
                                    View::Browse
                                } else {
                                    View::Settings
                                };
                                this.show(next, window, cx);
                            })),
                    ),
            )
    }

    fn capacity(&self, cx: &App) -> impl IntoElement + use<> {
        let state = self.state.read(cx);
        let summary = state.summary();
        let bar = summary.map(|summary| {
            Progress::new("capacity")
                .h(px(14.0))
                .rounded_full()
                .color(cx.theme().link)
                .value(percent_full(summary.used, summary.total))
                .accessibility_label(Os::current().disk_label(&state.volume()))
        });
        let failed = summary.is_none() && state.summary_error().is_some();
        div().flex().flex_col().gap(px(8.0)).children(bar).child(
            div()
                .text_color(if failed {
                    cx.theme().danger
                } else {
                    cx.theme().muted_foreground
                })
                .child(self.capacity_text(cx)),
        )
    }

    fn capacity_text(&self, cx: &App) -> SharedString {
        let state = self.state.read(cx);
        match (state.summary(), state.summary_error()) {
            (Some(summary), _) => format!(
                "{:.0}% full · {} used · {} free",
                percent_full(summary.used, summary.total),
                format_bytes(summary.used),
                format_bytes(summary.available),
            )
            .into(),
            (None, Some(error)) => error.to_string().into(),
            (None, None) => "Reading disk…".into(),
        }
    }
}

fn percent_full(used: u64, total: u64) -> f32 {
    if total == 0 {
        return 0.0;
    }
    (used as f64 / total as f64 * 100.0) as f32
}

/// Opens Settings from the shortcut and the menu, whatever has focus.
fn listen_for_settings(window: &Window, cx: &mut Context<Shell>) {
    let (shell, window) = (cx.weak_entity(), window.window_handle());
    App::on_action(cx, move |_: &OpenSettings, cx| {
        let shell = shell.clone();
        // The window is busy delivering the action.
        cx.defer(move |cx| {
            window
                .update(cx, |_, window, cx| {
                    shell.update(cx, |shell, cx| shell.show(View::Settings, window, cx))
                })
                .ok();
        });
    });
}

impl Render for Shell {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = self.ai_panel.clone().filter(|_| self.ai_open);
        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .gap(px(14.0))
            .px(px(24.0))
            .pt(px(22.0))
            .pb(px(16.0))
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .text_size(px(15.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .gap(px(12.0))
                    .child(self.header(cx))
                    .child(self.capacity(cx)),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .gap(px(14.0))
                    .overflow_hidden()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .child(self.content.element()),
                    )
                    .children(panel),
            )
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{TestAppContext, VisualTestContext};
    use storage_saver_core::scan::DiskSummary;

    use super::*;
    use crate::test_support::{FakeBackend, open_view};
    use crate::updates::tests::FakeUpdates;

    fn open(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
        open_with(FakeUpdates::default(), cx)
    }

    fn open_with(
        updates: FakeUpdates,
        cx: &mut TestAppContext,
    ) -> (Entity<Shell>, &mut VisualTestContext) {
        let backend = FakeBackend {
            summary: Some(DiskSummary {
                total: 1000,
                available: 250,
                used: 750,
            }),
            ..Default::default()
        };
        open_view(backend, "/", cx, |state, window, cx| {
            let updates = cx.new(|cx| Updates::new(Arc::new(updates), state.clone(), cx));
            Shell::new(state, updates, window, cx)
        })
    }

    fn press(keys: &str, cx: &mut VisualTestContext) {
        for key in keys.split(' ') {
            cx.update(|window, cx| window.press(key, cx));
        }
        cx.run_until_parked();
    }

    fn view(shell: &Entity<Shell>, cx: &VisualTestContext) -> View {
        shell.read_with(cx, |shell, _| shell.view)
    }

    #[gpui_kit::test]
    fn shows_how_full_the_volume_is(cx: &mut TestAppContext) {
        let (shell, cx) = open(cx);
        shell.read_with(cx, |shell, cx| {
            assert_eq!(
                shell.capacity_text(cx),
                "75% full · 750 bytes used · 250 bytes free"
            );
        });
    }

    #[gpui_kit::test]
    fn tabs_and_toggles_work_from_the_keyboard(cx: &mut TestAppContext) {
        let (shell, cx) = open(cx);
        assert_eq!(view(&shell, cx), View::Browse);
        press("tab tab enter", cx);
        assert_eq!(view(&shell, cx), View::DiskMap);
        press("tab enter", cx);
        assert_eq!(view(&shell, cx), View::LargestFiles);
        press("tab enter", cx);
        assert_eq!(view(&shell, cx), View::Developer);
        press("tab enter", cx);
        assert!(shell.read_with(cx, |shell, _| shell.ai_open));
        // The gear opens Settings, then goes back to Browse.
        press("tab enter", cx);
        assert_eq!(view(&shell, cx), View::Settings);
        press("enter", cx);
        assert_eq!(view(&shell, cx), View::Browse);
    }

    #[gpui_kit::test]
    fn the_shortcut_opens_settings(cx: &mut TestAppContext) {
        let (shell, cx) = open(cx);
        press(crate::SETTINGS_KEY, cx);
        assert_eq!(view(&shell, cx), View::Settings);
    }

    #[gpui_kit::test]
    fn an_update_leads_to_settings(cx: &mut TestAppContext) {
        let (shell, cx) = open_with(FakeUpdates::offering("9.0.0"), cx);
        cx.update(|window, cx| {
            window.render_frame(cx);
            window.click("update", cx);
        });
        cx.run_until_parked();
        assert_eq!(view(&shell, cx), View::Settings);
        cx.update(|window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("update").is_none());
        });
    }

    #[gpui_kit::test]
    fn closing_the_advisor_keeps_it(cx: &mut TestAppContext) {
        let (shell, cx) = open(cx);
        let toggle = |cx: &mut VisualTestContext| {
            shell.update_in(cx, |shell, window, cx| shell.toggle_ai(window, cx));
            shell.read_with(cx, |shell, _| {
                (shell.ai_open, shell.ai_panel.clone().unwrap().entity_id())
            })
        };
        let (open, first) = toggle(cx);
        assert!(open);
        assert_eq!(toggle(cx), (false, first));

        shell.update_in(cx, |shell, window, cx| shell.toggle_ai(window, cx));
        let panel = shell.read_with(cx, |shell, _| shell.ai_panel.clone().unwrap());
        panel.update(cx, |_, cx| cx.emit(AiPanelEvent::Close));
        cx.run_until_parked();
        assert!(!shell.read_with(cx, |shell, _| shell.ai_open));
    }

    #[gpui_kit::test]
    fn ask_ai_from_developer_opens_advisor_and_sends_question(cx: &mut TestAppContext) {
        use storage_saver_core::dev::{
            DevGroup, DevItem, DevItemKind, DevSafety, DevScanEvent, ReclaimableSize,
        };

        let backend = Arc::new(FakeBackend {
            summary: Some(DiskSummary {
                total: 1000,
                available: 250,
                used: 750,
            }),
            providers: vec![crate::ai::tests::provider("claude", true)],
            dev_events: vec![
                DevScanEvent::Discovered {
                    items: vec![DevItem {
                        id: "temp-mystery".into(),
                        group: DevGroup::TempFiles,
                        kind: DevItemKind::TempEntry,
                        title: "mystery-cache".into(),
                        subtitle: "Temp folder".into(),
                        explanation: "Temporary files.".into(),
                        path: Some("/tmp/mystery-cache".into()),
                        safety: DevSafety::Review,
                        command: None,
                        allocated_bytes: Some(5 * 1024 * 1024),
                        reclaimable: ReclaimableSize::UpTo(5 * 1024 * 1024),
                        modified: None,
                        evidence: None,
                    }],
                },
                DevScanEvent::Done,
            ],
            ..Default::default()
        });
        let (shell, cx) = open_view(backend.clone(), "/", cx, |state, window, cx| {
            let updates =
                cx.new(|cx| Updates::new(Arc::new(FakeUpdates::default()), state.clone(), cx));
            Shell::new(state, updates, window, cx)
        });

        shell.update_in(cx, |shell, window, cx| {
            shell.show(View::Developer, window, cx);
        });
        cx.run_until_parked();
        assert!(!shell.read_with(cx, |shell, _| shell.ai_open));

        cx.update(|window, cx| {
            window.render_frame(cx);
            window.click(("expand", 0usize), cx);
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.render_frame(cx);
            window.click(("ask-ai", 0usize), cx);
        });
        cx.run_until_parked();

        assert!(shell.read_with(cx, |shell, _| shell.ai_open));
        let queries = backend.queries.lock().unwrap();
        assert_eq!(queries.len(), 1);
        assert!(queries[0].prompt.contains("/tmp/mystery-cache"));
        assert!(queries[0].prompt.contains("mystery-cache"));
    }
}
