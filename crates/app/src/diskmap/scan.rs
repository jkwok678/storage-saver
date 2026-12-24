//! Scans the chart's root, then lists the folders wide enough to show a ring.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use gpui_kit::{AppContext as _, Context, Task};
use storage_saver_core::scan::{self, ChildEntry, ScanEvent};

use super::geometry::MAX_RINGS;
use super::layout::{Listings, total_bytes};

/// Folders narrower than two degrees do not get a ring of their own.
const MIN_EXPAND_TURN: f64 = 2.0 / 360.0;

/// What the Disk Map reads from the disk. Both calls block.
pub trait Backend: Send + Sync {
    /// `on_event` returns false once nobody is listening.
    fn scan(
        &self,
        path: &str,
        refresh: bool,
        on_event: &mut dyn FnMut(ScanEvent) -> bool,
    ) -> Result<(), String>;

    /// Free bytes on the volume at `volume`.
    fn available(&self, volume: &str) -> Option<u64>;
}

pub struct CoreBackend;

impl Backend for CoreBackend {
    fn scan(
        &self,
        path: &str,
        refresh: bool,
        on_event: &mut dyn FnMut(ScanEvent) -> bool,
    ) -> Result<(), String> {
        scan::scan_directory(path, refresh, on_event)
    }

    fn available(&self, volume: &str) -> Option<u64> {
        scan::disk_summary(Some(volume))
            .ok()
            .map(|disk| disk.available)
    }
}

struct Job {
    path: String,
    depth: usize,
    refresh: bool,
    /// Share of the whole circle.
    turn: f64,
}

pub struct SunburstScan {
    backend: Arc<dyn Backend>,
    pub listings: Listings,
    /// Still reading the root or a folder inside it.
    pub scanning: bool,
    pub root_scanning: bool,
    pub error: Option<String>,
    /// Dropping it closes the event channel, which stops the walk behind it.
    task: Option<Task<()>>,
}

impl SunburstScan {
    pub fn new(backend: Arc<dyn Backend>) -> Self {
        Self {
            backend,
            listings: Listings::new(),
            scanning: false,
            root_scanning: false,
            error: None,
            task: None,
        }
    }

    pub fn entries(&self, path: &str) -> &[ChildEntry] {
        self.listings.get(path).map_or(&[], Vec::as_slice)
    }

    /// Scan `root`, replacing any scan still running. What is already known about it stays on
    /// screen until the new listing arrives.
    pub fn start(&mut self, root: String, refresh: bool, cx: &mut Context<Self>) {
        let known = self.listings.remove_entry(&root);
        self.listings = known.into_iter().collect();
        self.scanning = true;
        self.root_scanning = true;
        self.error = None;
        cx.notify();

        let backend = self.backend.clone();
        self.task = Some(cx.spawn(async move |this, cx| {
            let mut queue = VecDeque::from([Job {
                path: root,
                depth: 0,
                refresh,
                turn: 1.0,
            }]);
            // One at a time: a new scan cancels the one before it. Folders inside the root were
            // measured with it, so listing them does not walk the disk again.
            while let Some(job) = queue.pop_front() {
                let (tx, rx) = async_channel::unbounded();
                let walk = cx.background_spawn({
                    let (backend, path) = (backend.clone(), job.path.clone());
                    async move {
                        backend.scan(&path, job.refresh, &mut |event| tx.try_send(event).is_ok())
                    }
                });

                let mut rows = HashMap::new();
                while let Ok(event) = rx.recv().await {
                    let applied = this.update(cx, |this, cx| {
                        this.apply(&job.path, &mut rows, event);
                        while let Ok(event) = rx.try_recv() {
                            this.apply(&job.path, &mut rows, event);
                        }
                        cx.notify();
                    });
                    if applied.is_err() {
                        return;
                    }
                }

                let result = walk.await;
                let finished = this.update(cx, |this, cx| {
                    match result {
                        Ok(()) => queue.extend(child_jobs(&job, this.entries(&job.path))),
                        Err(error) if job.depth == 0 => this.error = Some(error),
                        // A folder that cannot be listed just has no ring.
                        Err(_) => {}
                    }
                    this.root_scanning = false;
                    this.scanning = !queue.is_empty();
                    cx.notify();
                });
                if finished.is_err() {
                    return;
                }
            }
        }));
    }

    /// `rows` maps each path to its row in the listing being filled.
    fn apply(&mut self, listing: &str, rows: &mut HashMap<String, usize>, event: ScanEvent) {
        match event {
            ScanEvent::Started { entries } => {
                *rows = entries
                    .iter()
                    .enumerate()
                    .map(|(row, entry)| (entry.path.clone(), row))
                    .collect();
                self.listings.insert(listing.to_string(), entries);
            }
            ScanEvent::Sized { path, bytes, error } => {
                let entry = rows
                    .get(&path)
                    .and_then(|row| self.listings.get_mut(listing)?.get_mut(*row));
                if let Some(entry) = entry {
                    entry.bytes = Some(bytes);
                    entry.error = error;
                }
            }
            ScanEvent::Done => {}
        }
    }
}

/// Folders of a finished listing that are wide enough to show a ring.
fn child_jobs(job: &Job, entries: &[ChildEntry]) -> Vec<Job> {
    let total = total_bytes(entries);
    // The top level lists volumes, which are not walked until opened.
    if job.depth + 1 >= MAX_RINGS || job.path.is_empty() || total == 0 {
        return Vec::new();
    }
    entries
        .iter()
        .filter(|entry| entry.is_dir && entry.error.is_none())
        .filter_map(|entry| {
            let turn = entry.bytes? as f64 / total as f64 * job.turn;
            (turn >= MIN_EXPAND_TURN).then(|| Job {
                path: entry.path.clone(),
                depth: job.depth + 1,
                refresh: false,
                turn,
            })
        })
        .collect()
}
