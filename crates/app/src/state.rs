//! What every view shares: the folder being viewed, its volume's capacity, and the backend.

use std::sync::Arc;

use gpui_kit::{AppContext as _, Context, EventEmitter, Task};
use storage_saver_core::scan::DiskSummary;

use crate::backend::Backend;
use crate::paths::Os;

/// Changes a view may have to act on. `cx.observe` also reports a new capacity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AppEvent {
    /// `path()` now names another folder.
    PathChanged,
    /// Something inside `path()` was moved to the Trash, so it needs listing again.
    FolderChanged,
    /// This item was moved to the Trash. Sent before either of the others.
    Trashed(String),
}

/// Held while an item is being moved to the Trash.
pub struct Moving(#[allow(dead_code, reason = "counted by AppState")] Arc<()>);

pub struct AppState {
    backend: Arc<dyn Backend>,
    path: String,
    summary: Option<DiskSummary>,
    summary_error: Option<String>,
    summary_task: Task<()>,
    /// Shared with every `Moving`.
    moving: Arc<()>,
    /// Whether an update is replacing the app.
    installing: bool,
}

impl EventEmitter<AppEvent> for AppState {}

impl AppState {
    pub fn new(backend: Arc<dyn Backend>, path: String, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            backend,
            path,
            summary: None,
            summary_error: None,
            summary_task: Task::ready(()),
            moving: Arc::new(()),
            installing: false,
        };
        this.refresh_summary(cx);
        this
    }

    pub fn backend(&self) -> Arc<dyn Backend> {
        self.backend.clone()
    }

    /// Keep the result until the move has ended. `None` while an update is being installed, which
    /// ends the app and could interrupt the move.
    pub fn begin_move(&self) -> Option<Moving> {
        (!self.installing).then(|| Moving(self.moving.clone()))
    }

    /// Blocks moves until `end_install`. False, and blocks nothing, while one is running.
    pub fn begin_install(&mut self) -> bool {
        self.installing = Arc::strong_count(&self.moving) == 1;
        self.installing
    }

    pub fn end_install(&mut self) {
        self.installing = false;
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    /// The volume being viewed, or empty at the top level.
    pub fn volume(&self) -> String {
        Os::current().volume_of(&self.path)
    }

    /// Capacity of `volume()`, once it is known.
    pub fn summary(&self) -> Option<&DiskSummary> {
        self.summary.as_ref()
    }

    pub fn summary_error(&self) -> Option<&str> {
        self.summary_error.as_deref()
    }

    /// Free bytes on `volume()`.
    pub fn available(&self) -> Option<u64> {
        self.summary.as_ref().map(|summary| summary.available)
    }

    pub fn set_path(&mut self, path: String, cx: &mut Context<Self>) {
        if path == self.path {
            return;
        }
        let volume = self.volume();
        self.path = path;
        if self.volume() != volume {
            self.summary = None;
            self.summary_error = None;
            self.refresh_summary(cx);
        }
        cx.emit(AppEvent::PathChanged);
        cx.notify();
    }

    /// Reads the capacity again. The last one stays until then.
    pub fn refresh_summary(&mut self, cx: &mut Context<Self>) {
        let (backend, volume) = (self.backend.clone(), self.volume());
        let summary = cx.background_spawn(async move { backend.disk_summary(&volume) });
        self.summary_task = cx.spawn(async move |this, cx| {
            let summary = summary.await;
            this.update(cx, |this, cx| {
                match summary {
                    Ok(summary) => {
                        this.summary = Some(summary);
                        this.summary_error = None;
                    }
                    Err(error) => this.summary_error = Some(error),
                }
                cx.notify();
            })
            .ok();
        });
    }

    /// Call after moving `trashed` to the Trash. Leaves its folder if it was being viewed.
    pub fn item_trashed(&mut self, trashed: &str, cx: &mut Context<Self>) {
        let os = Os::current();
        self.refresh_summary(cx);
        cx.emit(AppEvent::Trashed(trashed.to_string()));
        if os.is_within(&self.path, trashed) {
            self.set_path(os.surviving_parent(&self.path, trashed), cx);
        } else if os.is_within(trashed, &self.path) {
            cx.emit(AppEvent::FolderChanged);
        }
    }
}
