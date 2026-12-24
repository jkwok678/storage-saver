//! Provider status, chat turns, and advisor events sent to the UI.

#[derive(Clone, Debug)]
pub struct AiProviderStatus {
    pub id: String,
    pub name: String,
    pub installed: bool,
    pub connected: bool,
    pub account: Option<String>,
    pub detail: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AiModel {
    pub id: String,
    pub label: String,
}

#[derive(Clone, Debug)]
pub struct ChatTurn {
    pub role: String,
    pub content: String,
}

/// One question for the advisor, with the chat so far.
#[derive(Clone, Debug)]
pub struct AiQuery {
    pub provider: String,
    pub prompt: String,
    pub current_path: Option<String>,
    pub history: Vec<ChatTurn>,
    /// The CLI's own default when `None`.
    pub model: Option<String>,
    pub effort: Option<String>,
}

#[derive(Clone, Debug)]
pub struct AiRecommendation {
    pub path: String,
    pub name: String,
    pub is_dir: bool,
    pub bytes: Option<u64>,
    pub safety: String,
    pub reason: String,
    pub exists: bool,
}

#[derive(Clone, Debug)]
pub enum AiQueryEvent {
    Status {
        message: String,
    },
    Chunk {
        text: String,
    },
    Done {
        answer: String,
        recommendations: Vec<AiRecommendation>,
    },
}
