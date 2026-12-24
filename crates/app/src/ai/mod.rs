//! AI Advisor: a chat beside the current view that suggests what to clean up.

mod card;
mod chat;
mod composer;
mod markdown;
mod message;
mod models;
mod old_prefs;
mod panel;
mod picker;
mod prefs;
mod providers;
pub mod style;
#[cfg(test)]
pub mod tests;
mod trash;
mod width;

pub use panel::{AiAdvisorPanel, AiPanelEvent, error_banner};
pub use providers::{AiProviders, ProviderId};
