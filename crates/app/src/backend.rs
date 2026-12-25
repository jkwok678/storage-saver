//! Everything the UI asks of the core. Tests answer with a fake.

use storage_saver_core::ai::{self, AiModel, AiProviderStatus, AiQuery, AiQueryEvent};
use storage_saver_core::dev::{
    self, DevScanConfig, DevScanEvent, DevTrashOutcome, DevTrashRequest, DockerRemoveBatchResult,
    DockerRemoveRequest, DockerSnapshot,
};
use storage_saver_core::scan::{self, DiskSummary, LargestEvent, ScanEvent, TrashOutcome};

/// Every call except the `stop_` ones blocks, so run them on the background executor.
pub trait Backend: Send + Sync {
    /// The volume at `volume`, or all of them together when it is empty.
    fn disk_summary(&self, volume: &str) -> Result<DiskSummary, String>;

    /// Lists `path`, then measures its folders. A new scan cancels the one before it, and so does
    /// `on_event` returning false. Use `folder_scan::FolderScan`, which also stops it in between.
    fn scan_directory(
        &self,
        path: &str,
        refresh: bool,
        on_event: &mut dyn FnMut(ScanEvent) -> bool,
    ) -> Result<(), String>;

    fn stop_scan(&self);

    /// `on_event` returning false ends the reports, but not the walk: call `stop_largest_scan`.
    fn scan_largest_files(
        &self,
        root: &str,
        limit: usize,
        on_event: &(dyn Fn(LargestEvent) -> bool + Sync),
    ) -> Result<(), String>;

    fn stop_largest_scan(&self);

    /// `on_event` returning false ends the reports, but not the walk: call `stop_developer_scan`.
    fn scan_developer(
        &self,
        config: &DevScanConfig,
        on_event: &(dyn Fn(DevScanEvent) -> bool + Sync),
    ) -> Result<(), String>;

    fn stop_developer_scan(&self);

    fn trash_dev_items(&self, requests: &[DevTrashRequest]) -> Vec<DevTrashOutcome>;

    fn inspect_docker(&self) -> DockerSnapshot;

    fn remove_docker_items(&self, requests: &[DockerRemoveRequest]) -> DockerRemoveBatchResult;

    fn open_docker_app(&self) -> Result<(), String>;

    fn move_to_trash(&self, path: &str) -> Result<TrashOutcome, String>;

    fn ai_providers_status(&self) -> Vec<AiProviderStatus>;

    fn connect_ai_provider(&self, provider: &str) -> Result<AiProviderStatus, String>;

    fn disconnect_ai_provider(&self, provider: &str) -> Result<AiProviderStatus, String>;

    fn ai_models(&self, provider: &str) -> Result<Vec<AiModel>, String>;

    fn query_ai(&self, query: &AiQuery, on_event: &dyn Fn(AiQueryEvent)) -> Result<(), String>;

    fn stop_ai_query(&self);
}

pub struct CoreBackend;

impl Backend for CoreBackend {
    fn disk_summary(&self, volume: &str) -> Result<DiskSummary, String> {
        scan::disk_summary(Some(volume))
    }

    fn scan_directory(
        &self,
        path: &str,
        refresh: bool,
        on_event: &mut dyn FnMut(ScanEvent) -> bool,
    ) -> Result<(), String> {
        scan::scan_directory(path, refresh, on_event)
    }

    fn stop_scan(&self) {
        scan::stop_scan();
    }

    fn scan_largest_files(
        &self,
        root: &str,
        limit: usize,
        on_event: &(dyn Fn(LargestEvent) -> bool + Sync),
    ) -> Result<(), String> {
        scan::scan_largest_files(root, limit, on_event)
    }

    fn stop_largest_scan(&self) {
        scan::stop_largest_scan();
    }

    fn scan_developer(
        &self,
        config: &DevScanConfig,
        on_event: &(dyn Fn(DevScanEvent) -> bool + Sync),
    ) -> Result<(), String> {
        dev::scan_developer(config, on_event)
    }

    fn stop_developer_scan(&self) {
        dev::stop_developer_scan();
    }

    fn trash_dev_items(&self, requests: &[DevTrashRequest]) -> Vec<DevTrashOutcome> {
        dev::trash_dev_items(requests)
    }

    fn inspect_docker(&self) -> DockerSnapshot {
        dev::inspect_docker()
    }

    fn remove_docker_items(&self, requests: &[DockerRemoveRequest]) -> DockerRemoveBatchResult {
        dev::remove_docker_items(requests)
    }

    fn open_docker_app(&self) -> Result<(), String> {
        dev::open_docker_app()
    }

    fn move_to_trash(&self, path: &str) -> Result<TrashOutcome, String> {
        scan::move_to_trash(path)
    }

    fn ai_providers_status(&self) -> Vec<AiProviderStatus> {
        ai::ai_providers_status()
    }

    fn connect_ai_provider(&self, provider: &str) -> Result<AiProviderStatus, String> {
        ai::connect_ai_provider(provider)
    }

    fn disconnect_ai_provider(&self, provider: &str) -> Result<AiProviderStatus, String> {
        ai::disconnect_ai_provider(provider)
    }

    fn ai_models(&self, provider: &str) -> Result<Vec<AiModel>, String> {
        ai::ai_models(provider)
    }

    fn query_ai(&self, query: &AiQuery, on_event: &dyn Fn(AiQueryEvent)) -> Result<(), String> {
        ai::query_ai(query, on_event)
    }

    fn stop_ai_query(&self) {
        ai::stop_ai_query();
    }
}
