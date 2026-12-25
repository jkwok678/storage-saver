//! A backend with fixed answers, and a window to test a view in.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use gpui_kit::{
    AppContext as _, Context, Entity, Render, TestAppContext, VisualTestContext, Window,
};
use storage_saver_core::ai::{AiModel, AiProviderStatus, AiQuery, AiQueryEvent};
use storage_saver_core::dev::{
    DevScanConfig, DevScanEvent, DevTrashOutcome, DevTrashRequest, DockerRemoveBatchResult,
    DockerRemoveOutcome, DockerRemoveRequest, DockerSnapshot, DockerState,
};
use storage_saver_core::scan::{ChildEntry, DiskSummary, LargestEvent, ScanEvent, TrashOutcome};

use crate::backend::Backend;
use crate::paths::Os;
use crate::state::AppState;

/// `path` as this system writes it, so that it splits into the same folders everywhere.
pub fn native(path: &str) -> String {
    match Os::current() {
        Os::Windows if !path.is_empty() => format!("C:{}", path.replace('/', "\\")),
        _ => path.into(),
    }
}

/// Whatever is left at its default fails, or is empty.
#[derive(Default)]
pub struct FakeBackend {
    pub summary: Option<DiskSummary>,
    /// By folder. Folder sizes arrive after the listing, as they do from a real walk.
    pub listings: HashMap<String, Vec<ChildEntry>>,
    pub largest: Vec<LargestEvent>,
    pub trash: Option<TrashOutcome>,
    pub providers: Vec<AiProviderStatus>,
    pub models: Vec<AiModel>,
    pub answer: Vec<AiQueryEvent>,
    /// Fails questions, after `answer`, and model lists while it is set.
    pub ai_error: Mutex<Option<String>>,
    /// Folders scanned, and whether each was a refresh.
    pub scans: Mutex<Vec<(String, bool)>>,
    pub scan_stops: AtomicUsize,
    pub largest_scans: Mutex<Vec<String>>,
    pub largest_stops: AtomicUsize,
    pub dev_events: Vec<DevScanEvent>,
    pub dev_error: Option<String>,
    pub dev_scans: AtomicUsize,
    /// The extra project folders of each scan.
    pub dev_roots: Mutex<Vec<Vec<PathBuf>>>,
    pub dev_stops: AtomicUsize,
    pub dev_trash_requests: Mutex<Vec<Vec<DevTrashRequest>>>,
    pub dev_trash_outcomes: Mutex<Option<Vec<DevTrashOutcome>>>,
    pub docker_snapshot: Option<DockerSnapshot>,
    pub docker_inspections: AtomicUsize,
    pub docker_opens: AtomicUsize,
    pub docker_open_error: Option<String>,
    pub docker_remove_requests: Mutex<Vec<Vec<DockerRemoveRequest>>>,
    pub docker_remove_result: Mutex<Option<DockerRemoveBatchResult>>,
    pub trashed: Mutex<Vec<String>>,
    pub queries: Mutex<Vec<AiQuery>>,
    /// How often a question was stopped.
    pub ai_stops: Mutex<usize>,
}

impl FakeBackend {
    /// Paths of the folders are made `native`.
    pub fn with_listings(listings: Vec<(&str, Vec<ChildEntry>)>) -> Self {
        Self {
            listings: listings
                .into_iter()
                .map(|(path, entries)| (native(path), entries))
                .collect(),
            ..Self::default()
        }
    }

    pub fn take_scans(&self) -> Vec<(String, bool)> {
        std::mem::take(&mut *self.scans.lock().unwrap())
    }

    fn ai_result<T>(&self, value: T) -> Result<T, String> {
        self.ai_error.lock().unwrap().clone().map_or(Ok(value), Err)
    }

    fn provider(&self, id: &str, connected: bool) -> Result<AiProviderStatus, String> {
        let mut provider = self.providers.iter().find(|provider| provider.id == id);
        let provider = provider.take().ok_or("No such provider")?;
        Ok(AiProviderStatus {
            connected,
            ..provider.clone()
        })
    }
}

impl Backend for FakeBackend {
    fn disk_summary(&self, _: &str) -> Result<DiskSummary, String> {
        self.summary.ok_or_else(|| "No such disk".into())
    }

    fn scan_directory(
        &self,
        path: &str,
        refresh: bool,
        on_event: &mut dyn FnMut(ScanEvent) -> bool,
    ) -> Result<(), String> {
        self.scans.lock().unwrap().push((path.into(), refresh));
        let entries = self.listings.get(path).ok_or("No such folder")?;
        let started = entries
            .iter()
            .cloned()
            .map(|mut entry| {
                entry.bytes = entry.bytes.filter(|_| !entry.is_dir);
                entry
            })
            .collect();
        on_event(ScanEvent::Started { entries: started });
        for entry in entries.iter().filter(|entry| entry.is_dir) {
            on_event(ScanEvent::Sized {
                path: entry.path.clone(),
                bytes: entry.bytes.unwrap_or(0),
                error: entry.error.clone(),
            });
        }
        on_event(ScanEvent::Done);
        Ok(())
    }

    fn stop_scan(&self) {
        self.scan_stops.fetch_add(1, Ordering::Relaxed);
    }

    fn scan_largest_files(
        &self,
        root: &str,
        _: usize,
        on_event: &(dyn Fn(LargestEvent) -> bool + Sync),
    ) -> Result<(), String> {
        self.largest_scans.lock().unwrap().push(root.into());
        for event in &self.largest {
            on_event(event.clone());
        }
        Ok(())
    }

    fn stop_largest_scan(&self) {
        self.largest_stops.fetch_add(1, Ordering::Relaxed);
    }

    fn scan_developer(
        &self,
        config: &DevScanConfig,
        on_event: &(dyn Fn(DevScanEvent) -> bool + Sync),
    ) -> Result<(), String> {
        self.dev_scans.fetch_add(1, Ordering::Relaxed);
        self.dev_roots
            .lock()
            .unwrap()
            .push(config.extra_project_roots.clone());
        for event in &self.dev_events {
            if !on_event(event.clone()) {
                break;
            }
        }
        self.dev_error.clone().map_or(Ok(()), Err)
    }

    fn stop_developer_scan(&self) {
        self.dev_stops.fetch_add(1, Ordering::Relaxed);
    }

    fn trash_dev_items(&self, requests: &[DevTrashRequest]) -> Vec<DevTrashOutcome> {
        self.dev_trash_requests
            .lock()
            .unwrap()
            .push(requests.to_vec());
        if let Some(outcomes) = self.dev_trash_outcomes.lock().unwrap().clone() {
            return outcomes;
        }
        requests
            .iter()
            .map(|req| DevTrashOutcome {
                id: req.id.clone(),
                path: req.path.clone(),
                result: Ok(TrashOutcome {
                    original_path: req.path.clone(),
                    trash_path: format!("/.Trash/{}", req.id),
                    freed_bytes: 0,
                    put_back: true,
                }),
            })
            .collect()
    }

    fn inspect_docker(&self) -> DockerSnapshot {
        self.docker_inspections.fetch_add(1, Ordering::Relaxed);
        self.docker_snapshot.clone().unwrap_or(DockerSnapshot {
            state: DockerState::Stopped {
                disk_image_bytes: None,
                disk_image_path: None,
            },
            scanned_at: 0,
        })
    }

    fn remove_docker_items(&self, requests: &[DockerRemoveRequest]) -> DockerRemoveBatchResult {
        self.docker_remove_requests
            .lock()
            .unwrap()
            .push(requests.to_vec());
        if let Some(result) = self.docker_remove_result.lock().unwrap().clone() {
            return result;
        }
        DockerRemoveBatchResult {
            outcomes: requests
                .iter()
                .map(|req| DockerRemoveOutcome {
                    id: req.id.clone(),
                    result: Ok(()),
                })
                .collect(),
            disk_image_before: None,
            disk_image_after: None,
        }
    }

    fn open_docker_app(&self) -> Result<(), String> {
        self.docker_opens.fetch_add(1, Ordering::Relaxed);
        self.docker_open_error.clone().map_or(Ok(()), Err)
    }

    fn move_to_trash(&self, path: &str) -> Result<TrashOutcome, String> {
        self.trashed.lock().unwrap().push(path.into());
        self.trash.clone().ok_or_else(|| "Could not move it".into())
    }

    fn ai_providers_status(&self) -> Vec<AiProviderStatus> {
        self.providers.clone()
    }

    fn connect_ai_provider(&self, provider: &str) -> Result<AiProviderStatus, String> {
        self.provider(provider, true)
    }

    fn disconnect_ai_provider(&self, provider: &str) -> Result<AiProviderStatus, String> {
        self.provider(provider, false)
    }

    fn ai_models(&self, _: &str) -> Result<Vec<AiModel>, String> {
        self.ai_result(self.models.clone())
    }

    fn query_ai(&self, query: &AiQuery, on_event: &dyn Fn(AiQueryEvent)) -> Result<(), String> {
        self.queries.lock().unwrap().push(query.clone());
        for event in &self.answer {
            on_event(event.clone());
        }
        self.ai_result(())
    }

    fn stop_ai_query(&self) {
        *self.ai_stops.lock().unwrap() += 1;
    }
}

/// Opens `build`'s view at `path`, set up as the app sets it up, once its first scan is done.
pub fn open_view<'a, V: Render>(
    backend: impl Into<Arc<FakeBackend>>,
    path: &str,
    cx: &'a mut TestAppContext,
    build: impl FnOnce(Entity<AppState>, &mut Window, &mut Context<V>) -> V,
) -> (Entity<V>, &'a mut VisualTestContext) {
    cx.update(crate::init);
    let (backend, path) = (backend.into(), path.to_string());
    let state = cx.new(|cx| AppState::new(backend, path, cx));
    let mut view = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let opened = cx.new(|cx| build(state, window, cx));
        view = Some(opened.clone());
        gpui_kit::base::Root::new(opened, window, cx)
    });
    cx.run_until_parked();
    (view.unwrap(), cx)
}
