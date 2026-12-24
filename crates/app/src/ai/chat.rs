//! The conversation with the AI CLI: sending, streaming and stopping.

use std::sync::Arc;

use gpui_kit::{AppContext as _, Context, SharedString, Task};
use storage_saver_core::ai::{AiQuery, AiQueryEvent, AiRecommendation, ChatTurn};

use super::markdown;
use crate::backend::Backend;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Failed,
    Stopped,
}

pub enum Author {
    User,
    Assistant {
        /// Kept so switching provider or model does not relabel earlier replies.
        label: SharedString,
        /// Set when the reply did not finish.
        outcome: Option<Outcome>,
        recommendations: Vec<AiRecommendation>,
    },
}

pub struct Message {
    pub id: usize,
    pub author: Author,
    pub content: String,
    /// `content`, ready for the markdown view.
    pub shown: SharedString,
}

impl Message {
    fn new(id: usize, author: Author, content: String) -> Self {
        let mut this = Self {
            id,
            author,
            content: String::new(),
            shown: SharedString::default(),
        };
        this.set_content(content);
        this
    }

    fn set_content(&mut self, content: String) {
        self.shown = markdown::prepare(&content).into();
        self.content = content;
    }

    /// Failed and stopped replies are not answers, so the AI should not build on them.
    fn turn(&self) -> Option<ChatTurn> {
        let role = match &self.author {
            Author::User => "user",
            Author::Assistant { outcome: None, .. } if !self.content.trim().is_empty() => {
                "assistant"
            }
            Author::Assistant { .. } => return None,
        };
        Some(ChatTurn {
            role: role.into(),
            content: self.content.clone(),
        })
    }
}

/// Who to ask, and about which folder.
pub struct Ask {
    pub provider: &'static str,
    pub provider_name: &'static str,
    /// The model and effort, unless they are the CLI's defaults.
    pub model_label: Option<String>,
    pub model: Option<String>,
    pub effort: Option<&'static str>,
    pub current_path: String,
}

struct Reply {
    provider_name: &'static str,
    /// Dropping it closes the event channel, so nothing more arrives.
    _task: Task<()>,
}

pub struct Chat {
    backend: Arc<dyn Backend>,
    pub messages: Vec<Message>,
    /// The reply being written, which is the last message.
    reply: Option<Reply>,
    pub status: Option<SharedString>,
    pub error: Option<SharedString>,
    next_id: usize,
}

impl Chat {
    pub fn new(backend: Arc<dyn Backend>, cx: &mut Context<Self>) -> Self {
        // The CLI would go on working for nobody.
        cx.on_app_quit(|this, _| {
            this.stop_cli();
            async {}
        })
        .detach();
        Self {
            backend,
            messages: Vec::new(),
            reply: None,
            status: None,
            error: None,
            next_id: 0,
        }
    }

    pub fn querying(&self) -> bool {
        self.reply.is_some()
    }

    /// Whether `prompt` was sent. Only one question is asked at a time.
    pub fn send(&mut self, prompt: &str, ask: Ask, cx: &mut Context<Self>) -> bool {
        let prompt = prompt.trim();
        if prompt.is_empty() || self.querying() {
            return false;
        }
        let query = AiQuery {
            provider: ask.provider.into(),
            prompt: prompt.into(),
            current_path: Some(ask.current_path),
            history: self.messages.iter().filter_map(Message::turn).collect(),
            model: ask.model,
            effort: ask.effort.map(Into::into),
        };
        let label = match ask.model_label {
            Some(model) => format!("{} · {model}", ask.provider_name).into(),
            None => ask.provider_name.into(),
        };
        self.push(Author::User, prompt.into());
        self.push(
            Author::Assistant {
                label,
                outcome: None,
                recommendations: Vec::new(),
            },
            String::new(),
        );
        self.error = None;
        self.status = Some("Gathering storage data…".into());
        self.reply = Some(Reply {
            provider_name: ask.provider_name,
            _task: self.query(query, cx),
        });
        cx.notify();
        true
    }

    fn push(&mut self, author: Author, content: String) {
        self.messages
            .push(Message::new(self.next_id, author, content));
        self.next_id += 1;
    }

    fn query(&self, query: AiQuery, cx: &mut Context<Self>) -> Task<()> {
        let (tx, rx) = async_channel::unbounded();
        let backend = self.backend.clone();
        let answer = cx.background_spawn(async move {
            backend.query_ai(&query, &|event| {
                tx.try_send(event).ok();
            })
        });
        cx.spawn(async move |this, cx| {
            while let Ok(event) = rx.recv().await {
                let applied = this.update(cx, |this, cx| {
                    this.apply(event);
                    while let Ok(event) = rx.try_recv() {
                        this.apply(event);
                    }
                    cx.notify();
                });
                if applied.is_err() {
                    return;
                }
            }
            let result = answer.await;
            this.update(cx, |this, cx| this.finish(result, cx)).ok();
        })
    }

    fn apply(&mut self, event: AiQueryEvent) {
        let Some(reply) = self.messages.last_mut() else {
            return;
        };
        self.status = None;
        match event {
            AiQueryEvent::Status { message } => self.status = Some(message.into()),
            // Each chunk holds the whole answer so far.
            AiQueryEvent::Chunk { text } => reply.set_content(text),
            AiQueryEvent::Done {
                answer,
                recommendations: found,
            } => {
                reply.set_content(answer);
                if let Author::Assistant {
                    recommendations, ..
                } = &mut reply.author
                {
                    *recommendations = found;
                }
            }
        }
    }

    fn finish(&mut self, result: Result<(), String>, cx: &mut Context<Self>) {
        let Some(reply) = self.reply.take() else {
            return;
        };
        self.status = None;
        if let Err(error) = result {
            if let Some(message) = self.messages.last_mut()
                && message.content.is_empty()
            {
                message.set_content(format!("Could not query {}: {error}", reply.provider_name));
            }
            self.set_outcome(Outcome::Failed);
            self.error = Some(error.into());
        }
        cx.notify();
    }

    fn set_outcome(&mut self, set: Outcome) {
        if let Some(Message {
            author: Author::Assistant { outcome, .. },
            ..
        }) = self.messages.last_mut()
        {
            *outcome = Some(set);
        }
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) {
        self.stop_cli();
        if self.reply.take().is_some() {
            self.status = None;
            self.set_outcome(Outcome::Stopped);
            cx.notify();
        }
    }

    fn stop_cli(&self) {
        if self.querying() {
            self.backend.stop_ai_query();
        }
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        if self.querying() {
            return;
        }
        self.messages.clear();
        self.error = None;
        self.status = None;
        cx.notify();
    }
}

impl Drop for Chat {
    fn drop(&mut self) {
        self.stop_cli();
    }
}
