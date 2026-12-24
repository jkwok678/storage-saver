//! One question or reply in the conversation.

use gpui_kit::component::{ActiveTheme as _, Icon};
use gpui_kit::{
    App, Entity, FontWeight, Role, SharedString, TestSupportExt as _, div, prelude::*, px, rgb,
};
use storage_saver_core::ai::AiRecommendation;

use super::chat::{Author, Message, Outcome};
use super::trash::Trash;
use super::{card, markdown};
use crate::icons::AppIcon;
use crate::theme::palette;

pub fn message(message: &Message, trash: &Entity<Trash>, cx: &App) -> impl IntoElement + use<> {
    let text = (!message.shown.is_empty())
        .then(|| markdown::view("text", message.shown.clone(), cx).text_size(px(13.0)));
    let bubble = div()
        .max_w_full()
        .min_w_0()
        .px(px(12.0))
        .py(px(10.0))
        .rounded(px(12.0))
        .text_size(px(13.0))
        .overflow_hidden();
    let row = div()
        .id(("message", message.id))
        .test_support()
        .role(Role::Article)
        .flex_none()
        .w_full()
        .flex();
    let (background, border) = palette(cx).reply;
    match &message.author {
        Author::User => row.aria_label("You").justify_end().child(
            bubble
                .bg(cx.theme().link)
                .rounded_br(px(4.0))
                .children(text.map(|text| text.text_color(gpui_kit::white()))),
        ),
        Author::Assistant {
            label,
            outcome,
            recommendations,
        } => row.aria_label(label.clone()).child(
            bubble
                .border_1()
                .border_color(rgb(border))
                .bg(rgb(background))
                .rounded_bl(px(4.0))
                // Cards need the room, and streamed text should not widen its bubble as it grows.
                .w_full()
                .child(badge(label.clone(), cx))
                .children(text)
                .when(*outcome == Some(Outcome::Stopped), |this| {
                    this.child(
                        div()
                            .mt(px(6.0))
                            .text_size(px(11.0))
                            .italic()
                            .text_color(cx.theme().muted_foreground)
                            .child(if message.content.is_empty() {
                                "Stopped before answering."
                            } else {
                                "Stopped."
                            }),
                    )
                })
                .when(!recommendations.is_empty(), |this| {
                    this.child(cards(recommendations, message.id, trash, cx))
                }),
        ),
    }
}

/// Who answered.
fn badge(label: SharedString, cx: &App) -> impl IntoElement + use<> {
    div()
        .flex()
        .items_center()
        .gap(px(5.0))
        .mb(px(6.0))
        .text_size(px(11.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(palette(cx).purple))
        .child(Icon::from(AppIcon::Sparkles).size(px(12.0)).flex_none())
        .child(div().min_w_0().child(label.to_uppercase()))
}

fn cards(
    recommendations: &[AiRecommendation],
    message: usize,
    trash: &Entity<Trash>,
    cx: &App,
) -> impl IntoElement + use<> {
    let title = format!("Recommended for cleanup ({})", recommendations.len());
    div()
        .id("cards")
        .role(Role::Group)
        .aria_label(title.clone())
        .mt(px(10.0))
        .pt(px(10.0))
        .border_t_1()
        .border_color(cx.theme().border)
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .text_size(px(12.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(cx.theme().muted_foreground)
                .child(title.to_uppercase()),
        )
        .children(
            recommendations
                .iter()
                .enumerate()
                .map(|(index, rec)| card::card(rec, message, index, trash, cx)),
        )
}
