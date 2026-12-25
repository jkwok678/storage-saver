//! Tracks developer cleanup items and Trash outcomes, live while the walk runs.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use async_channel::Sender;
use gpui_kit::{AppContext as _, Context, Task};
use storage_saver_core::dev::{
    DevGroup, DevItem, DevItemKind, DevSafety, DevScanConfig, DevScanEvent, DevTrashOutcome,
    DockerItem, DockerRemoveBatchResult, DockerSnapshot, DockerState,
};
use storage_saver_core::scan::TrashOutcome;

use crate::backend::Backend;
use crate::paths::Os;

/// Held for as long as a walk runs. The core cancels whichever walk began last, so walks that
/// overlap could cancel each other: one that was stopped before it began would end its replacement.
static WALKING: Mutex<()> = Mutex::new(());

pub(super) struct DevScan {
    backend: Arc<dyn Backend>,
    config: DevScanConfig,
    items: Vec<DevItem>,
    /// Where each id sits in `items`.
    index: HashMap<String, usize>,
    pub error: Option<String>,
    pub moved: HashMap<String, TrashOutcome>,
    pub move_errors: HashMap<String, String>,
    pub docker: Option<DockerSnapshot>,
    pub docker_loading: bool,
    pub docker_removed: HashSet<String>,
    pub docker_remove_errors: HashMap<String, String>,
    scanned: bool,
    /// The user ended the last scan early.
    stopped: bool,
    /// Set while scanning. Dropping it closes the event channel, which stops the walk behind it.
    task: Option<Task<()>>,
    docker_task: Option<Task<()>>,
}

impl DevScan {
    pub(super) fn new(backend: Arc<dyn Backend>) -> Self {
        Self {
            backend,
            config: DevScanConfig::default(),
            items: Vec::new(),
            index: HashMap::new(),
            error: None,
            moved: HashMap::new(),
            move_errors: HashMap::new(),
            docker: None,
            docker_loading: false,
            docker_removed: HashSet::new(),
            docker_remove_errors: HashMap::new(),
            scanned: false,
            stopped: false,
            task: None,
            docker_task: None,
        }
    }

    pub(super) fn scanning(&self) -> bool {
        self.task.is_some()
    }

    pub(super) fn scanned(&self) -> bool {
        self.scanned
    }

    pub(super) fn stopped(&self) -> bool {
        self.stopped
    }

    pub(super) fn items(&self) -> &[DevItem] {
        &self.items
    }

    /// Folders to search for projects besides the usual ones. Used from the next scan.
    pub(super) fn set_project_roots(&mut self, roots: Vec<PathBuf>) {
        self.config.extra_project_roots = roots;
    }

    pub(super) fn clear_items(&mut self) {
        self.items.clear();
        self.index.clear();
    }

    /// Scan developer locations from nothing, replacing any scan still running.
    pub(super) fn start(&mut self, cx: &mut Context<Self>) {
        self.clear_items();
        self.stopped = false;
        self.error = None;
        self.moved.clear();
        self.move_errors.clear();
        self.scanned = false;
        self.refresh_docker(cx);
        cx.notify();

        let backend = self.backend.clone();
        let config = self.config.clone();
        self.task = Some(cx.spawn(async move |this, cx| {
            let (events, received) = async_channel::unbounded();
            let walk = cx.background_spawn(async move { walk(&*backend, &config, events) });
            while let Ok(event) = received.recv().await {
                let applied = this.update(cx, |this, cx| {
                    this.apply(event);
                    while let Ok(event) = received.try_recv() {
                        this.apply(event);
                    }
                    cx.notify();
                });
                if applied.is_err() {
                    return;
                }
            }
            let result = walk.await;
            this.update(cx, |this, cx| {
                this.error = result.err();
                this.scanned = true;
                this.task = None;
                cx.notify();
            })
            .ok();
        }));
    }

    /// Ends the scan and keeps what it found.
    pub(super) fn stop(&mut self, cx: &mut Context<Self>) {
        if self.task.take().is_some() {
            self.stopped = true;
        }
        cx.notify();
    }

    pub(super) fn apply(&mut self, event: DevScanEvent) {
        match event {
            DevScanEvent::Discovered { items } => {
                for item in items {
                    if let Entry::Vacant(slot) = self.index.entry(item.id.clone()) {
                        slot.insert(self.items.len());
                        self.items.push(item);
                    }
                }
            }
            DevScanEvent::Sized {
                id,
                allocated_bytes,
                reclaimable,
            } => {
                if let Some(&pos) = self.index.get(&id) {
                    let temp = matches!(
                        self.items[pos].kind,
                        DevItemKind::TempEntry | DevItemKind::ClaudeTempSession { .. }
                    );
                    if temp && allocated_bytes < self.config.temp_min_bytes {
                        self.remove_at(pos);
                    } else {
                        self.items[pos].allocated_bytes = Some(allocated_bytes);
                        self.items[pos].reclaimable = reclaimable;
                    }
                }
            }
            DevScanEvent::Done => self.scanned = true,
        }
    }

    /// Order does not matter, as `group_items` sorts.
    fn remove_at(&mut self, pos: usize) {
        let removed = self.items.swap_remove(pos);
        self.index.remove(&removed.id);
        if let Some(moved) = self.items.get(pos) {
            self.index.insert(moved.id.clone(), pos);
        }
    }

    /// Drops unmoved items within `trashed` without reading the disk again.
    pub(super) fn forget(&mut self, trashed: &str, cx: &mut Context<Self>) {
        let os = Os::current();
        self.items.retain(|item| {
            if self.moved.contains_key(&item.id) {
                return true;
            }
            let Some(path) = item.path.as_deref() else {
                return true;
            };
            !os.is_within(path, trashed)
        });
        self.index = self
            .items
            .iter()
            .enumerate()
            .map(|(pos, item)| (item.id.clone(), pos))
            .collect();
        cx.notify();
    }

    pub(super) fn record_trash_outcomes(
        &mut self,
        outcomes: &[DevTrashOutcome],
        cx: &mut Context<Self>,
    ) {
        for outcome in outcomes {
            match &outcome.result {
                Ok(info) => {
                    self.moved.insert(outcome.id.clone(), info.clone());
                    self.move_errors.remove(&outcome.id);
                }
                Err(err) => {
                    self.move_errors.insert(outcome.id.clone(), err.clone());
                }
            }
        }
        cx.notify();
    }

    pub(super) fn refresh_docker(&mut self, cx: &mut Context<Self>) {
        self.docker_loading = true;
        self.docker_removed.clear();
        self.docker_remove_errors.clear();
        cx.notify();

        let backend = self.backend.clone();
        self.docker_task = Some(cx.spawn(async move |this, cx| {
            let snapshot = cx
                .background_spawn(async move { backend.inspect_docker() })
                .await;
            this.update(cx, |this, cx| {
                this.docker = Some(snapshot);
                this.docker_loading = false;
                this.docker_task = None;
                cx.notify();
            })
            .ok();
        }));
    }

    pub(super) fn record_docker_outcomes(
        &mut self,
        result: &DockerRemoveBatchResult,
        cx: &mut Context<Self>,
    ) {
        for outcome in &result.outcomes {
            match &outcome.result {
                Ok(()) => {
                    self.docker_removed.insert(outcome.id.clone());
                    self.docker_remove_errors.remove(&outcome.id);
                }
                Err(err) => {
                    self.docker_remove_errors
                        .insert(outcome.id.clone(), err.clone());
                }
            }
        }
        if let Some(after) = result.disk_image_after
            && let Some(snapshot) = self.docker.as_mut()
        {
            match &mut snapshot.state {
                DockerState::NotInstalled {
                    disk_image_bytes, ..
                }
                | DockerState::Stopped {
                    disk_image_bytes, ..
                }
                | DockerState::RemoteContext {
                    disk_image_bytes, ..
                }
                | DockerState::Running {
                    disk_image_bytes, ..
                }
                | DockerState::Error {
                    disk_image_bytes, ..
                } => *disk_image_bytes = Some(after),
            }
        }
        cx.notify();
    }

    pub(super) fn docker_is_removed(&self, id: &str) -> bool {
        self.docker_removed.contains(id)
    }

    pub(super) fn docker_remove_error(&self, id: &str) -> Option<&str> {
        self.docker_remove_errors.get(id).map(String::as_str)
    }

    pub(super) fn docker_items(&self) -> &[DockerItem] {
        match self.docker.as_ref().map(|d| &d.state) {
            Some(DockerState::Running { items, .. }) => items,
            _ => &[],
        }
    }

    pub(super) fn docker_item_by_id(&self, id: &str) -> Option<&DockerItem> {
        self.docker_items().iter().find(|item| item.id == id)
    }

    pub(super) fn docker_disk_bytes(&self) -> Option<u64> {
        self.docker
            .as_ref()
            .and_then(|d| d.state.disk_image_bytes())
    }

    pub(super) fn is_moved(&self, id: &str) -> bool {
        self.moved.contains_key(id)
    }

    pub(super) fn move_error(&self, id: &str) -> Option<&str> {
        self.move_errors.get(id).map(String::as_str)
    }

    pub(super) fn group_items(&self, group: DevGroup) -> Vec<&DevItem> {
        let mut items: Vec<&DevItem> = self
            .items
            .iter()
            .filter(|item| item.group == group)
            .collect();
        items.sort_by(|a, b| {
            let a_synthetic_keep = a.path.is_none() && a.safety == DevSafety::Keep;
            let b_synthetic_keep = b.path.is_none() && b.safety == DevSafety::Keep;
            a_synthetic_keep
                .cmp(&b_synthetic_keep)
                .then_with(|| b.allocated_bytes.cmp(&a.allocated_bytes))
                .then_with(|| a.title.cmp(&b.title))
                .then_with(|| a.id.cmp(&b.id))
        });
        items
    }

    pub(super) fn group_total(&self, group: DevGroup) -> u64 {
        self.items
            .iter()
            .filter(|item| item.group == group && !self.moved.contains_key(&item.id))
            .map(|item| item.allocated_bytes.unwrap_or(0))
            .sum()
    }

    pub(super) fn item_by_id(&self, id: &str) -> Option<&DevItem> {
        self.index.get(id).map(|&pos| &self.items[pos])
    }
}

/// Blocks until the walk ends, or until it notices that `events` has no receiver left.
pub(super) fn walk(
    backend: &dyn Backend,
    config: &DevScanConfig,
    events: Sender<DevScanEvent>,
) -> Result<(), String> {
    let _walking = WALKING.lock().unwrap_or_else(PoisonError::into_inner);
    if events.is_closed() {
        return Ok(());
    }
    backend.scan_developer(config, &|event| {
        let wanted = events.try_send(event).is_ok();
        if !wanted {
            // Returning false only ends the reports, not the walk. No other walk can be running.
            backend.stop_developer_scan();
        }
        wanted
    })
}
