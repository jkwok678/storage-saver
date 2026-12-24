//! Settings: connecting the accounts the AI Advisor uses.

use gpui_kit::{Context, Entity, Window, div, prelude::*};

use crate::ai::AiProviders;

pub struct SettingsView {
    _providers: Entity<AiProviders>,
}

impl SettingsView {
    pub fn new(providers: Entity<AiProviders>, _: &mut Window, _: &mut Context<Self>) -> Self {
        Self {
            _providers: providers,
        }
    }
}

impl Render for SettingsView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full()
    }
}
