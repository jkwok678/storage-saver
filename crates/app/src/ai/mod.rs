//! AI Advisor: a chat beside the current view that suggests what to clean up.

use std::sync::Arc;

use gpui_kit::{Context, Entity, EventEmitter, Window, div, prelude::*, px};

use crate::backend::Backend;
use crate::state::AppState;

/// The accounts, shared by the panel and Settings.
pub struct AiProviders {
    _backend: Arc<dyn Backend>,
}

impl AiProviders {
    /// Reads nothing until the panel or Settings asks.
    pub fn new(backend: Arc<dyn Backend>) -> Self {
        Self { _backend: backend }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AiPanelEvent {
    Close,
    OpenSettings,
}

/// Kept while hidden, so closing it keeps the conversation. Sets its own width.
pub struct AiAdvisorPanel {
    _state: Entity<AppState>,
    _providers: Entity<AiProviders>,
}

impl EventEmitter<AiPanelEvent> for AiAdvisorPanel {}

impl AiAdvisorPanel {
    pub fn new(
        state: Entity<AppState>,
        providers: Entity<AiProviders>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Self {
        Self {
            _state: state,
            _providers: providers,
        }
    }
}

impl Render for AiAdvisorPanel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().h_full().flex_none().w(px(340.0))
    }
}
