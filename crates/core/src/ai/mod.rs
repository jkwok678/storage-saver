//! Advisor questions answered by the Claude Code or Cursor CLI.

mod cli;
mod invocation;
mod prompt;
mod provider;
mod query;
mod recommend;
mod safety;
mod stream;
mod types;

pub use provider::{ai_models, ai_providers_status, connect_ai_provider, disconnect_ai_provider};
pub use query::{query_ai, stop_ai_query};
pub use types::{AiModel, AiProviderStatus, AiQuery, AiQueryEvent, AiRecommendation, ChatTurn};

#[cfg(test)]
mod tests;
