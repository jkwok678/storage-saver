//! The foot of the panel: which model answers, and the box to write a question in.

use gpui_kit::component::button::Button;
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::searchable_list::SearchableListItem;
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, IndexPath, Sizable as _};
use gpui_kit::{
    Context, Entity, EventEmitter, Render, SharedString, Subscription, Window, div, prelude::*, px,
};

use super::picker::ModelPicker;
use super::style::{RED, filled, primary};

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Choice {
    value: String,
    label: SharedString,
}

impl SearchableListItem for Choice {
    type Value = String;

    fn title(&self) -> SharedString {
        self.label.clone()
    }

    fn value(&self) -> &String {
        &self.value
    }
}

type Choices = Entity<SelectState<Vec<Choice>>>;

pub enum ComposerEvent {
    /// Send what is in the box.
    Send,
    Stop,
}

pub struct Composer {
    picker: Entity<ModelPicker>,
    pub(super) models: Choices,
    efforts: Choices,
    /// What the two menus were last given.
    listed: [(Vec<Choice>, Option<usize>); 2],
    pub(super) input: Entity<TextareaState>,
    /// Waiting for a reply, which locks everything but Stop.
    pub querying: bool,
    _subscriptions: [Subscription; 4],
}

impl EventEmitter<ComposerEvent> for Composer {}

impl Composer {
    pub fn new(picker: Entity<ModelPicker>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let models = cx.new(|cx| SelectState::new(Vec::new(), None, window, cx));
        let efforts = cx.new(|cx| SelectState::new(Vec::new(), None, window, cx));
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 5)
                .submit_on_enter(true)
        });
        let subscriptions = [
            cx.observe_in(&picker, window, |this, _, window, cx| this.sync(window, cx)),
            cx.subscribe(&models, |this, _, event: &SelectEvent<Vec<Choice>>, cx| {
                if let SelectEvent::Confirm(Some(key)) = event {
                    let key = key.clone();
                    this.picker
                        .update(cx, |picker, cx| picker.pick_model(key, cx));
                }
            }),
            cx.subscribe(&efforts, |this, _, event: &SelectEvent<Vec<Choice>>, cx| {
                if let SelectEvent::Confirm(Some(label)) = event {
                    let label = label.clone();
                    this.picker
                        .update(cx, |picker, cx| picker.pick_effort(label, cx));
                }
            }),
            cx.subscribe(&input, |_, input, event, cx| match event {
                // Enter while an input method is composing picks the candidate.
                InputEvent::PressEnter { shift: false, .. } if !input.read(cx).is_composing() => {
                    cx.emit(ComposerEvent::Send);
                }
                InputEvent::Change => cx.notify(),
                _ => {}
            }),
        ];
        let mut this = Self {
            picker,
            models,
            efforts,
            listed: Default::default(),
            input,
            querying: false,
            _subscriptions: subscriptions,
        };
        this.sync(window, cx);
        this
    }

    pub fn text(&self, cx: &Context<Self>) -> SharedString {
        self.input.read(cx).value()
    }

    pub fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.input
            .update(cx, |input, cx| input.set_value("", window, cx));
    }

    /// Puts `prompt` in the box, below whatever is being written there.
    pub fn offer(&mut self, prompt: &str, window: &mut Window, cx: &mut Context<Self>) {
        let draft = self.text(cx);
        if draft.contains(prompt) {
            return;
        }
        let text = if draft.trim().is_empty() {
            prompt.to_string()
        } else {
            format!("{draft}\n{prompt}")
        };
        self.input
            .update(cx, |input, cx| input.set_value(text, window, cx));
        cx.notify();
    }

    /// Shows what the picker offers.
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picker = self.picker.read(cx);
        let placeholder = format!(
            "Ask {} about your storage…\n(Enter to send)",
            picker.provider().name()
        );
        let models: Vec<_> = picker
            .models()
            .iter()
            .map(|model| Choice {
                value: model.key.clone(),
                label: model.label.clone().into(),
            })
            .collect();
        let model = picker.model(cx);
        let efforts: Vec<_> = model
            .iter()
            .flat_map(|model| &model.efforts)
            .map(|effort| Choice {
                value: effort.label.into(),
                label: effort.label.into(),
            })
            .collect();
        let index = |choices: &[Choice], value: Option<&str>| {
            choices
                .iter()
                .position(|choice| Some(choice.value.as_str()) == value)
        };
        let picked_model = index(&models, model.map(|model| model.key.as_str()));
        let picked_effort = index(&efforts, picker.effort(cx).map(|effort| effort.label));

        let listed = [(models, picked_model), (efforts, picked_effort)];
        for ((menu, new), old) in [&self.models, &self.efforts]
            .into_iter()
            .zip(&listed)
            .zip(&self.listed)
        {
            menu.update(cx, |menu, cx| {
                if new.0 != old.0 {
                    menu.set_items(new.0.clone(), window, cx);
                }
                menu.set_selected_index(new.1.map(IndexPath::new), window, cx);
            });
        }
        self.listed = listed;
        self.input.update(cx, |input, cx| {
            input.set_placeholder(placeholder, window, cx)
        });
        cx.notify();
    }

    fn pickers(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let picker = self.picker.read(cx);
        let error = picker
            .error()
            .map(|error| SharedString::from(error.to_string()));
        let field = |label: &'static str, menu: &Choices, placeholder: &'static str, locked| {
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .min_w_0()
                .text_size(px(11.5))
                .text_color(cx.theme().muted_foreground)
                .child(label)
                .child(
                    div().flex_1().min_w_0().child(
                        Select::new(menu)
                            .small()
                            .text_size(px(12.0))
                            .accessibility_label(label)
                            .placeholder(placeholder)
                            .disabled(locked),
                    ),
                )
        };
        let models = field(
            "Model",
            &self.models,
            picker.placeholder(cx),
            self.querying || self.listed[0].0.is_empty(),
        );
        let efforts = field(
            "Effort",
            &self.efforts,
            super::models::DEFAULT_LABEL,
            self.querying || self.listed[1].0.len() < 2,
        );
        div()
            .flex()
            .gap(px(8.0))
            .child(
                models
                    .id("model")
                    .flex_basis(gpui_kit::relative(0.58))
                    .when_some(error, |this, error| {
                        this.tooltip(move |window, cx| {
                            Tooltip::new(error.clone()).build(window, cx)
                        })
                    }),
            )
            .child(efforts.flex_1())
    }
}

impl Render for Composer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let empty = self.input.read(cx).value().trim().is_empty();
        let provider = self.picker.read(cx).provider().name();
        let button = if self.querying {
            filled(Button::new("stop"), RED, 0xd70015, cx)
                .label("Stop")
                .tooltip("Stop generation")
                .on_click(cx.listener(|_, _, _, cx| cx.emit(ComposerEvent::Stop)))
        } else {
            primary(Button::new("send"), cx)
                .label("Send")
                .tooltip("Send query")
                .disabled(empty)
                .when(empty, |this| this.opacity(0.45))
                .on_click(cx.listener(|_, _, _, cx| cx.emit(ComposerEvent::Send)))
        };
        div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(self.pickers(cx))
            .child(
                div()
                    .flex()
                    .items_end()
                    .gap(px(8.0))
                    .child(
                        div().flex_1().min_w_0().child(
                            Textarea::new(&self.input)
                                .small()
                                .text_size(px(12.5))
                                .aria_label(format!("Ask {provider} about your storage"))
                                .disabled(self.querying),
                        ),
                    )
                    .child(button),
            )
    }
}
