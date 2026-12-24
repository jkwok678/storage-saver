//! Tauri commands: run each core call off the UI thread and forward its events to the frontend.

use storage_saver_core::ai::{self, AiModel, AiProviderStatus, AiQuery, AiQueryEvent, ChatTurn};
use storage_saver_core::scan::{self, DiskSummary, LargestEvent, ScanEvent, TrashOutcome};
use tauri::ipc::Channel;

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    match tauri::async_runtime::spawn_blocking(work).await {
        Ok(result) => result,
        Err(err) => Err(err.to_string()),
    }
}

#[tauri::command]
pub async fn disk_summary(path: Option<String>) -> Result<DiskSummary, String> {
    blocking(move || scan::disk_summary(path.as_deref())).await
}

#[tauri::command]
pub async fn scan_directory(
    path: String,
    refresh: bool,
    on_event: Channel<ScanEvent>,
) -> Result<(), String> {
    blocking(move || scan::scan_directory(&path, refresh, |event| on_event.send(event).is_ok()))
        .await
}

#[tauri::command]
pub fn stop_scan() {
    scan::stop_scan();
}

#[tauri::command]
pub async fn scan_largest_files(
    path: String,
    limit: usize,
    on_event: Channel<LargestEvent>,
) -> Result<(), String> {
    blocking(move || scan::scan_largest_files(&path, limit, |event| on_event.send(event).is_ok()))
        .await
}

#[tauri::command]
pub fn stop_largest_scan() {
    scan::stop_largest_scan();
}

#[tauri::command]
pub async fn move_to_trash(path: String) -> Result<TrashOutcome, String> {
    blocking(move || scan::move_to_trash(&path)).await
}

#[tauri::command]
pub async fn ai_providers_status() -> Result<Vec<AiProviderStatus>, String> {
    blocking(|| Ok(ai::ai_providers_status())).await
}

#[tauri::command]
pub async fn connect_ai_provider(provider: String) -> Result<AiProviderStatus, String> {
    blocking(move || ai::connect_ai_provider(&provider)).await
}

#[tauri::command]
pub async fn disconnect_ai_provider(provider: String) -> Result<AiProviderStatus, String> {
    blocking(move || ai::disconnect_ai_provider(&provider)).await
}

#[tauri::command]
pub async fn ai_models(provider: String) -> Result<Vec<AiModel>, String> {
    blocking(move || ai::ai_models(&provider)).await
}

#[tauri::command]
pub async fn query_ai(
    provider: String,
    prompt: String,
    current_path: Option<String>,
    history: Vec<ChatTurn>,
    model: Option<String>,
    effort: Option<String>,
    on_event: Channel<AiQueryEvent>,
) -> Result<(), String> {
    let query = AiQuery {
        provider,
        prompt,
        current_path,
        history,
        model,
        effort,
    };
    blocking(move || {
        ai::query_ai(&query, |event| {
            let _ = on_event.send(event);
        })
    })
    .await
}

#[tauri::command]
pub fn stop_ai_query() {
    ai::stop_ai_query();
}
