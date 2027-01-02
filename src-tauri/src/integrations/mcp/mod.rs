mod adjustments;
mod effect_map_tools;
mod habits;
mod http;
mod mask_tools;
mod masks;
mod measure;
mod preview;
mod server;
mod tools;
mod ui;

mod library;
mod presets;

pub use http::{cleanup_endpoint, initialize_runtime, set_enabled, start_server};

use crate::app::state::AppState;
use serde_json::Value;
use tauri::State;

#[tauri::command]
pub fn validate_mcp_adjustments(adjustments: Value, baseline: Option<Value>) -> Result<(), String> {
    adjustments::validate_adjustments_with_baseline(&adjustments, baseline.as_ref())
}

#[tauri::command(async)]
pub fn create_mcp_virtual_copy(
    path: String,
    adjustments: Value,
    baseline: Option<Value>,
) -> Result<String, String> {
    library::validate_paths(std::slice::from_ref(&path))?;
    adjustments::validate_adjustments_with_baseline(&adjustments, baseline.as_ref())?;
    crate::library::sidecars::create_virtual_copy_from_draft(&path, adjustments)
}

#[tauri::command(async)]
pub fn set_mcp_image_metadata(
    paths: Vec<String>,
    changes: Value,
    app: tauri::AppHandle,
) -> Result<(), String> {
    library::validate_metadata(&changes)?;
    library::validate_paths(&paths)?;
    crate::library::sidecars::set_assistant_metadata(&paths, &changes, &app)
}

#[tauri::command]
pub fn ui_response(
    request_id: String,
    response: Value,
    error: Option<String>,
    state: State<'_, AppState>,
) -> Result<(), String> {
    ui::ui_response(request_id, response, error, state)
}

#[tauri::command]
pub fn sync_editor_state(
    path: String,
    adjustments: Value,
    generation: u64,
    state: State<'_, AppState>,
) -> Result<Value, String> {
    ui::sync_editor_state(path, adjustments, generation, state)
}

#[tauri::command]
pub fn clear_editor_session(generation: u64, state: State<'_, AppState>) -> Result<(), String> {
    ui::clear_editor_session(generation, state)
}

#[tauri::command]
pub fn mcp_status(state: State<'_, AppState>) -> Value {
    serde_json::json!({ "port": state.mcp.mirror.lock().unwrap().port })
}

use std::time::Duration;

pub(crate) const PROTOCOL_VERSION: rmcp::model::ProtocolVersion =
    rmcp::model::ProtocolVersion::LATEST;
pub(crate) const DEFAULT_PORT: u16 = 7790;
pub(crate) const MAX_HEADER_BYTES: usize = 32 * 1024;
pub(crate) const MAX_BODY_BYTES: usize = 12 * 1024 * 1024;
// Longer than the frontend's own waits (40 s), so the UI reports its timeout first.
pub(crate) const UI_TIMEOUT: Duration = Duration::from_secs(60);
