mod commands;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .invoke_handler(tauri::generate_handler![
            commands::disk_summary,
            commands::scan_directory,
            commands::stop_scan,
            commands::scan_largest_files,
            commands::stop_largest_scan,
            commands::move_to_trash,
            commands::ai_providers_status,
            commands::connect_ai_provider,
            commands::disconnect_ai_provider,
            commands::ai_models,
            commands::query_ai,
            commands::stop_ai_query
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
