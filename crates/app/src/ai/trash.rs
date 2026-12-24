//! Moving recommended items to the Trash, each only after the user confirms it.
//!
//! `ask` opens one card's prompt and `confirm` answers it. Nothing else reaches the backend, and
//! the answer has to name the card whose prompt is open, so a stale or repeated click does nothing.

use std::collections::HashMap;
use std::path::PathBuf;

use gpui_kit::{AppContext as _, Context, Entity, FocusHandle, Task};
use storage_saver_core::scan::TrashOutcome;

use crate::paths::Os;
use crate::state::AppState;

/// One card: the same path can be recommended by several replies.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CardId {
    pub message: usize,
    pub path: String,
}

enum Prompt {
    /// Waiting for the user to answer.
    Asking(CardId),
    /// Confirmed, so it cannot be answered again until the move ends.
    Moving(
        CardId,
        #[allow(dead_code, reason = "dropping it would cancel")] Task<()>,
    ),
}

pub struct Trash {
    state: Entity<AppState>,
    /// At most one prompt is open.
    prompt: Option<Prompt>,
    /// By path key.
    moved: HashMap<String, TrashOutcome>,
    /// The path that failed and why.
    error: Option<(String, String)>,
    /// The card whose prompt was opened last.
    last_asked: Option<CardId>,
    /// The button that opened that prompt.
    pub ask_focus: FocusHandle,
    pub cancel_focus: FocusHandle,
}

impl Trash {
    pub fn new(state: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        Self {
            last_asked: None,
            ask_focus: cx.focus_handle(),
            cancel_focus: cx.focus_handle(),
            state,
            prompt: None,
            moved: HashMap::new(),
            error: None,
        }
    }

    /// Opens `card`'s prompt in place of any other. Waits for a move that is still running.
    pub fn ask(&mut self, card: CardId, cx: &mut Context<Self>) {
        if self.is_busy() || self.is_moved(&card.path) {
            return;
        }
        self.error = None;
        self.last_asked = Some(card.clone());
        self.prompt = Some(Prompt::Asking(card));
        cx.notify();
    }

    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        if !self.is_busy() {
            self.prompt = None;
            cx.notify();
        }
    }

    /// The user agreed to move `card`. Ignored unless its own prompt is open and unanswered.
    pub fn confirm(&mut self, card: &CardId, cx: &mut Context<Self>) {
        if !matches!(&self.prompt, Some(Prompt::Asking(asked)) if asked == card) {
            return;
        }
        self.error = None;
        cx.notify();
        let state = self.state.read(cx);
        let (backend, path) = (state.backend(), card.path.clone());
        let Some(moving) = state.begin_move() else {
            self.error = Some((path, "An update is being installed.".into()));
            return;
        };
        let moved = cx.background_spawn(async move {
            let _moving = moving;
            backend.move_to_trash(&path)
        });
        let task = cx.spawn(async move |this, cx| {
            let moved = moved.await;
            this.update(cx, |this, cx| this.finish(moved, cx)).ok();
        });
        self.prompt = Some(Prompt::Moving(card.clone(), task));
    }

    fn finish(&mut self, moved: Result<TrashOutcome, String>, cx: &mut Context<Self>) {
        let Some(Prompt::Moving(card, _)) = self.prompt.take() else {
            return;
        };
        match moved {
            Ok(outcome) => {
                self.moved
                    .insert(Os::current().path_key(&card.path), outcome);
                self.state
                    .update(cx, |state, cx| state.item_trashed(&card.path, cx));
            }
            Err(error) => {
                self.error = Some((card.path.clone(), error));
                // Still open, to try again or give up.
                self.prompt = Some(Prompt::Asking(card));
            }
        }
        cx.notify();
    }

    /// Shows `path` in Finder or File Explorer.
    pub fn reveal(&mut self, path: String, cx: &mut Context<Self>) {
        // The system says nothing when the item is gone.
        let target = PathBuf::from(&path);
        let found = cx.background_spawn(async move { target.symlink_metadata().map(|_| target) });
        cx.spawn(async move |this, cx| {
            let found = found.await;
            this.update(cx, |this, cx| {
                match found {
                    Ok(target) => cx.reveal_path(&target),
                    Err(error) => this.error = Some((path, error.to_string())),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Whether a move is running.
    pub fn is_busy(&self) -> bool {
        matches!(self.prompt, Some(Prompt::Moving(..)))
    }

    /// Whether `card`'s prompt is open, answered or not.
    pub fn is_prompting(&self, card: &CardId) -> bool {
        matches!(
            &self.prompt,
            Some(Prompt::Asking(open) | Prompt::Moving(open, _)) if open == card
        )
    }

    pub fn was_asked_last(&self, card: &CardId) -> bool {
        self.last_asked.as_ref() == Some(card)
    }

    /// Whether `path` is in the Trash. Trashing a folder takes everything inside it along.
    pub fn is_moved(&self, path: &str) -> bool {
        self.moved
            .keys()
            .any(|moved| Os::current().is_within(path, moved))
    }

    /// Known only for the item that was moved itself.
    pub fn outcome(&self, path: &str) -> Option<&TrashOutcome> {
        self.moved.get(&Os::current().path_key(path))
    }

    pub fn error(&self, path: &str) -> Option<&str> {
        let os = Os::current();
        self.error
            .as_ref()
            .filter(|(failed, _)| os.path_key(failed) == os.path_key(path))
            .map(|(_, error)| error.as_str())
    }
}
