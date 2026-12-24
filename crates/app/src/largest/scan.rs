//! Ranks the largest files under a root, live while the walk runs.

use std::sync::{Arc, Mutex, PoisonError};

use async_channel::Sender;
use gpui_kit::{AppContext as _, Context, Task};
use storage_saver_core::scan::{LargestEvent, LargestFile};

use crate::backend::Backend;
use crate::paths::Os;

pub const LIMIT: usize = 100;

/// Held for as long as a walk runs. The core cancels whichever walk began last, so walks that
/// overlap could cancel each other: one that was stopped before it began would end its replacement.
static WALKING: Mutex<()> = Mutex::new(());

pub struct LargestScan {
    backend: Arc<dyn Backend>,
    pub root: String,
    pub files: Vec<LargestFile>,
    /// Files read so far.
    pub scanned: u64,
    pub error: Option<String>,
    /// Moved to the Trash since the scan started. The walk may have read them before that.
    trashed: Vec<String>,
    /// Set while scanning. Dropping it closes the event channel, which stops the walk behind it.
    task: Option<Task<()>>,
}

impl LargestScan {
    pub fn new(backend: Arc<dyn Backend>) -> Self {
        Self {
            backend,
            root: String::new(),
            files: Vec::new(),
            scanned: 0,
            error: None,
            trashed: Vec::new(),
            task: None,
        }
    }

    pub fn scanning(&self) -> bool {
        self.task.is_some()
    }

    /// Scan `root` from nothing, replacing any scan still running.
    pub fn start(&mut self, root: String, cx: &mut Context<Self>) {
        self.root = root.clone();
        self.files.clear();
        self.scanned = 0;
        self.error = None;
        self.trashed.clear();
        cx.notify();

        let backend = self.backend.clone();
        self.task = Some(cx.spawn(async move |this, cx| {
            let (events, received) = async_channel::unbounded();
            let walk = cx.background_spawn(async move { walk(&*backend, &root, events) });
            while let Ok(event) = received.recv().await {
                let applied = this.update(cx, |this, cx| {
                    this.apply(event);
                    cx.notify();
                });
                if applied.is_err() {
                    return;
                }
            }
            let result = walk.await;
            this.update(cx, |this, cx| {
                this.error = result.err();
                this.task = None;
                cx.notify();
            })
            .ok();
        }));
    }

    /// Ends the scan and keeps what it found.
    pub fn stop(&mut self, cx: &mut Context<Self>) {
        self.task = None;
        cx.notify();
    }

    /// Drops a trashed file, or every file in a trashed folder, without reading the disk again.
    pub fn forget(&mut self, trashed: &str, cx: &mut Context<Self>) {
        self.trashed.push(trashed.to_string());
        self.drop_trashed();
        cx.notify();
    }

    pub(super) fn apply(&mut self, event: LargestEvent) {
        match event {
            LargestEvent::Batch { files, scanned } => {
                self.files = files;
                self.scanned = scanned;
                self.drop_trashed();
            }
            LargestEvent::Done { scanned } => self.scanned = scanned,
        }
    }

    fn drop_trashed(&mut self) {
        let (os, trashed) = (Os::current(), &self.trashed);
        self.files
            .retain(|file| !trashed.iter().any(|gone| os.is_within(&file.path, gone)));
    }
}

/// Blocks until the walk ends, or until it notices that `events` has no receiver left.
pub(super) fn walk(
    backend: &dyn Backend,
    root: &str,
    events: Sender<LargestEvent>,
) -> Result<(), String> {
    let _walking = WALKING.lock().unwrap_or_else(PoisonError::into_inner);
    if events.is_closed() {
        return Ok(());
    }
    backend.scan_largest_files(root, LIMIT, &|event| {
        let wanted = events.try_send(event).is_ok();
        if !wanted {
            // Returning false only ends the reports, not the walk. No other walk can be running.
            backend.stop_largest_scan();
        }
        wanted
    })
}
