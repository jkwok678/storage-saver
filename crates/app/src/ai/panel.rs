//! The panel itself: account, conversation and composer.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::live_region::LiveRegion;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _,
};
use gpui_kit::{
    AnyElement, App, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, Pixels,
    Render, Role, ScrollHandle, Subscription, TestSupportExt as _, Window, canvas, div,
    linear_color_stop, linear_gradient, prelude::*, px, rgb,
};

use super::chat::{Ask, Chat};
use super::composer::{Composer, ComposerEvent};
use super::message::message;
use super::picker::ModelPicker;
use super::prefs::Prefs;
use super::providers::{AiProviders, ProviderId};
use super::style::{RED, primary};
use super::trash::Trash;
use super::width::PanelWidth;
use crate::icons::AppIcon;
use crate::paths::Os;
use crate::state::AppState;
use crate::theme::{GREY, palette};

/// Inside the panel's rounded border, which does not clip its corners.
const INNER_RADIUS: Pixels = px(11.0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AiPanelEvent {
    Close,
    OpenSettings,
}

/// Kept while hidden, so closing it keeps the conversation. Sets its own width.
pub struct AiAdvisorPanel {
    state: Entity<AppState>,
    providers: Entity<AiProviders>,
    pub(super) picker: Entity<ModelPicker>,
    pub(super) chat: Entity<Chat>,
    pub(super) trash: Entity<Trash>,
    pub(super) composer: Entity<Composer>,
    pub(super) width: Entity<PanelWidth>,
    pub(super) scroll: ScrollHandle,
    /// How far the conversation could scroll when it was last drawn.
    scrollable: Rc<Cell<Pixels>>,
    focus: FocusHandle,
    /// A question from elsewhere in the app, held until the accounts have been checked.
    pending: Option<String>,
    _subscriptions: [Subscription; 6],
}

impl EventEmitter<AiPanelEvent> for AiAdvisorPanel {}

impl AiAdvisorPanel {
    pub fn new(
        state: Entity<AppState>,
        providers: Entity<AiProviders>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let backend = state.read(cx).backend();
        let prefs = cx.new(|_| Prefs::load());
        let chat = cx.new(|cx| Chat::new(backend.clone(), cx));
        let trash = cx.new(|cx| Trash::new(state.clone(), cx));
        let picker = cx.new(|cx| ModelPicker::new(backend, providers.clone(), prefs.clone(), cx));
        let composer = cx.new(|cx| Composer::new(picker.clone(), window, cx));
        let width = cx.new(|cx| PanelWidth::new(prefs, cx));
        let subscriptions = [
            cx.observe(&chat, |this, chat, cx| {
                this.scroll.scroll_to_bottom();
                let querying = chat.read(cx).querying();
                this.composer.update(cx, |composer, cx| {
                    composer.querying = querying;
                    cx.notify();
                });
                cx.notify();
            }),
            cx.observe(&trash, |_, _, cx| cx.notify()),
            cx.observe(&picker, |_, _, cx| cx.notify()),
            cx.observe_in(&providers, window, |this, providers, window, cx| {
                if !providers.read(cx).checking()
                    && let Some(prompt) = this.pending.take()
                {
                    this.ask(&prompt, window, cx);
                }
                cx.notify();
            }),
            cx.observe(&width, |_, _, cx| cx.notify()),
            cx.subscribe_in(
                &composer,
                window,
                |this, composer, event, window, cx| match event {
                    ComposerEvent::Send => {
                        let text = composer.update(cx, |composer, cx| composer.text(cx));
                        this.send(&text, window, cx);
                    }
                    ComposerEvent::Stop => this.stop(cx),
                },
            ),
        ];
        providers.update(cx, |providers, cx| providers.load(cx));
        Self {
            state,
            providers,
            picker,
            chat,
            trash,
            composer,
            width,
            scroll: ScrollHandle::new(),
            scrollable: Rc::default(),
            focus: cx.focus_handle(),
            pending: None,
            _subscriptions: subscriptions,
        }
    }

    /// Asks a question from elsewhere in the app. One that cannot be sent now is left in the box.
    pub(crate) fn ask(&mut self, prompt: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.providers.read(cx).checking() {
            self.pending = Some(prompt.into());
            return;
        }
        let provider = self.picker.read(cx).provider();
        if !self.providers.read(cx).connected(provider) || !self.submit(prompt, cx) {
            self.composer
                .update(cx, |composer, cx| composer.offer(prompt, window, cx));
        } else if self.composer.update(cx, |composer, cx| composer.text(cx)) == prompt {
            self.composer
                .update(cx, |composer, cx| composer.clear(window, cx));
        }
    }

    pub(super) fn send(&mut self, prompt: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.submit(prompt, cx) {
            self.composer
                .update(cx, |composer, cx| composer.clear(window, cx));
        }
    }

    /// False, and nothing sent, while a reply is on its way.
    fn submit(&mut self, prompt: &str, cx: &mut Context<Self>) -> bool {
        let picker = self.picker.read(cx);
        let effort = picker.effort(cx);
        let ask = Ask {
            provider: picker.provider().id(),
            provider_name: picker.provider().name(),
            model_label: picker.reply_label(cx),
            model: effort.and_then(|effort| effort.model.clone()),
            effort: effort.and_then(|effort| effort.effort),
            current_path: self.state.read(cx).path().into(),
        };
        self.chat.update(cx, |chat, cx| chat.send(prompt, ask, cx))
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        self.chat.update(cx, |chat, cx| chat.stop(cx));
    }

    fn clear(&mut self, cx: &mut Context<Self>) {
        self.trash.update(cx, |trash, cx| trash.cancel(cx));
        self.chat.update(cx, |chat, cx| chat.clear(cx));
    }

    fn header(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let logo = linear_gradient(
            135.0,
            linear_color_stop(rgb(0x7928ca), 0.0),
            linear_color_stop(rgb(0xff0080), 1.0),
        );
        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .px(px(14.0))
            .py(px(10.0))
            .rounded_t(INNER_RADIUS)
            .border_b_1()
            .border_color(rgb(palette(cx).bar_border))
            .bg(rgb(palette(cx).bar))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(22.0))
                            .rounded(px(6.0))
                            .bg(logo)
                            .text_color(gpui_kit::white())
                            .child(Icon::from(AppIcon::Sparkles).size(px(13.0))),
                    )
                    .child(
                        div()
                            .id("title")
                            .role(Role::Heading)
                            .aria_label("AI Advisor")
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("AI Advisor"),
                    ),
            )
            .child(
                Button::new("close")
                    .ghost()
                    .small()
                    .icon(Icon::from(AppIcon::Close))
                    .tooltip("Close AI Advisor")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(AiPanelEvent::Close))),
            )
    }

    fn account(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let provider = self.picker.read(cx).provider();
        let providers = self.providers.read(cx);
        let tabs = ProviderId::ALL.map(|id| {
            Button::new(id.id())
                .ghost()
                .xsmall()
                .h(px(24.0))
                .flex_1()
                .label(id.name())
                .role(Role::Tab)
                .selected(id == provider)
                .aria_selected(id == provider)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.picker
                        .update(cx, |picker, cx| picker.set_provider(id, cx));
                }))
        });
        let manage = if providers.can_connect(provider) {
            "Connect in Settings"
        } else {
            "Manage accounts"
        };
        let status = providers.status_text(provider);
        let dot = providers.status_dot(provider);
        div()
            .flex()
            .flex_col()
            .flex_none()
            .gap(px(8.0))
            .px(px(14.0))
            .py(px(10.0))
            .border_b_1()
            .border_color(rgb(palette(cx).bar_border))
            .bg(rgb(palette(cx).account_bar))
            .child(
                div()
                    .id("providers")
                    .role(Role::TabList)
                    .aria_label("AI Provider")
                    .flex()
                    .gap(px(2.0))
                    .p(px(2.0))
                    .rounded(px(7.0))
                    .bg(rgb(palette(cx).tab_track))
                    .children(tabs),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .text_size(px(12.0))
                    .child(dot)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(cx.theme().muted_foreground)
                            .child(LiveRegion::new("status", status).truncate()),
                    )
                    .child(
                        Button::new("accounts")
                            .link()
                            .compact()
                            .xsmall()
                            .label(manage)
                            .tooltip("Connect or sign out of accounts in Settings")
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(AiPanelEvent::OpenSettings);
                            })),
                    ),
            )
    }

    fn conversation(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let chat = self.chat.read(cx);
        let content: Vec<AnyElement> = if chat.messages.is_empty() {
            vec![self.empty(cx).into_any_element()]
        } else {
            chat.messages
                .iter()
                .map(|each| message(each, &self.trash, cx).into_any_element())
                .collect()
        };
        let chat = self.chat.read(cx);
        let (progress, on_progress) = palette(cx).progress;
        let status = chat.status.clone().map(|status| {
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(8.0))
                .px(px(12.0))
                .py(px(8.0))
                .rounded(px(8.0))
                .bg(rgb(progress))
                .text_color(rgb(on_progress))
                .text_size(px(12.0))
                .child(Spinner::new().small().color(cx.theme().link))
                .child(LiveRegion::new("progress", status).min_w_0())
        });
        let error = chat.error.clone().map(|error| {
            let provider = self.picker.read(cx).provider();
            let connect = self.providers.read(cx).can_connect(provider).then(|| {
                primary(Button::new("sign-in"), cx)
                    .xsmall()
                    .h(px(24.0))
                    .label(format!("Sign in to {} in Settings", provider.name()))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(AiPanelEvent::OpenSettings)))
            });
            error_banner(error.to_string(), cx)
                .flex_none()
                .items_start()
                .children(connect)
        });

        let (scroll, was_scrollable) = (self.scroll.clone(), self.scrollable.clone());
        let has_messages = !self.chat.read(cx).messages.is_empty();
        // A long reply is laid out a moment after it arrives, below where the end was.
        let follow_end = canvas(
            move |_, window, _| {
                let max = scroll.max_offset().y;
                let before = was_scrollable.replace(max);
                if has_messages && max > before && scroll.offset().y <= px(1.0) - before {
                    scroll.scroll_to_bottom();
                    window.request_animation_frame();
                }
            },
            |_, _, _, _| {},
        );

        div()
            .relative()
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .id("conversation")
                    .test_support()
                    .role(Role::Log)
                    .aria_label("Conversation")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .p(px(14.0))
                    .children(content)
                    .children(status)
                    .children(error),
            )
            .child(follow_end.absolute().size_0())
            .vertical_scrollbar(&self.scroll)
    }

    /// Shown before the first question.
    fn empty(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let provider = self.picker.read(cx).provider().name();
        let (from, to) = palette(cx).icon_fill;
        let icon = linear_gradient(
            135.0,
            linear_color_stop(rgb(from), 0.0),
            linear_color_stop(rgb(to), 1.0),
        );
        let muted = cx.theme().muted_foreground;
        let starter = palette(cx).starter;
        let prompts = Os::current().starter_prompts();
        let prompts = prompts.into_iter().enumerate().map(|(index, prompt)| {
            Button::new(("prompt", index))
                .outline()
                .w_full()
                .h_auto()
                .px(px(10.0))
                .py(px(8.0))
                .bg(rgb(starter))
                .accessibility_label(prompt)
                .child(
                    div()
                        .w_full()
                        .whitespace_normal()
                        .text_size(px(12.0))
                        .child(prompt),
                )
                .on_click(cx.listener(move |this, _, window, cx| this.send(prompt, window, cx)))
        });
        div()
            .flex_none()
            .my_auto()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(8.0))
            .px(px(6.0))
            .py(px(8.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(36.0))
                    .rounded(px(10.0))
                    .bg(icon)
                    .text_color(rgb(palette(cx).purple))
                    .child(Icon::from(AppIcon::Sparkles).size(px(20.0))),
            )
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Ask anything about your disk"),
            )
            .child(
                div()
                    .max_w(px(320.0))
                    .text_center()
                    .text_size(px(12.5))
                    .text_color(muted)
                    .child(format!(
                        "Uses your {provider} subscription. The AI queries your scanned folder \
                         tree, largest files, and inspects disk paths in read-only mode to find \
                         what can be safely deleted."
                    )),
            )
            .child(
                div()
                    .id("prompts")
                    .role(Role::Group)
                    .aria_label("Suggested questions")
                    .w_full()
                    .mt(px(10.0))
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(GREY))
                            .child("SUGGESTED QUESTIONS:"),
                    )
                    .children(prompts),
            )
    }

    fn footer(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let chat = self.chat.read(cx);
        let querying = chat.querying();
        let tools = (!chat.messages.is_empty()).then(|| {
            let link = |id: &'static str, label: &'static str| {
                Button::new(id).link().compact().xsmall().label(label)
            };
            div()
                .flex()
                .justify_between()
                .child(
                    link("clear", "Clear conversation")
                        .disabled(querying)
                        .on_click(cx.listener(|this, _, _, cx| this.clear(cx))),
                )
                .children(querying.then(|| {
                    link("stop-responding", "Stop responding")
                        .text_color(rgb(RED))
                        .on_click(cx.listener(|this, _, _, cx| this.stop(cx)))
                }))
        });
        div()
            .flex()
            .flex_col()
            .flex_none()
            .gap(px(6.0))
            .px(px(14.0))
            .py(px(10.0))
            .rounded_b(INNER_RADIUS)
            .border_t_1()
            .border_color(rgb(palette(cx).bar_border))
            .bg(rgb(palette(cx).bar))
            .children(tools)
            .child(self.composer.clone())
    }
}

/// `error` in a box of its own, read out at once.
pub fn error_banner(error: String, cx: &App) -> gpui_kit::Div {
    let (background, color) = palette(cx).error;
    div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .px(px(10.0))
        .py(px(6.0))
        .rounded(px(6.0))
        .bg(rgb(background))
        .text_color(rgb(color))
        .text_size(px(11.5))
        .child(LiveRegion::new("error", error).assertive().w_full())
}

impl Focusable for AiAdvisorPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for AiAdvisorPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let width = self.width.read(cx).shown(window);
        div()
            .id("ai-panel")
            .role(Role::Complementary)
            .aria_label("AI Storage Advisor")
            .track_focus(&self.focus)
            .relative()
            .flex()
            .flex_col()
            .flex_none()
            .h_full()
            .w(px(width))
            .overflow_hidden()
            .rounded(px(12.0))
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().group_box)
            .child(self.header(cx))
            .child(self.account(cx))
            .child(self.conversation(cx))
            .child(self.footer(cx))
            // Last, so nothing covers it.
            .child(self.width.clone())
    }
}
