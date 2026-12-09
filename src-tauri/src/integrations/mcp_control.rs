use serde_json::{Value, json};
use tauri::AppHandle;
#[cfg(feature = "mcp")]
use tauri::Manager;

#[cfg(feature = "mcp")]
pub(crate) fn persist_enabled(app: &AppHandle, enabled: bool) -> Result<(), String> {
    let path = crate::app::settings::get_settings_path(app)?;
    let mut settings = if path.exists() {
        serde_json::from_str::<Value>(&std::fs::read_to_string(&path).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?
    } else {
        json!({})
    };
    settings
        .as_object_mut()
        .ok_or("Settings must be a JSON object")?
        .insert("mcpEnabled".into(), json!(enabled));
    crate::library::file_ops::write_file_atomic(
        &path,
        serde_json::to_string_pretty(&settings)
            .map_err(|e| e.to_string())?
            .as_bytes(),
    )
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn mcp_control_status(app_handle: AppHandle) -> Value {
    #[cfg(feature = "mcp")]
    {
        let state = app_handle.state::<crate::app::state::AppState>();
        let mirror = state.mcp.mirror.lock().unwrap();
        control_status(&mirror)
    }
    #[cfg(not(feature = "mcp"))]
    {
        let _ = app_handle;
        json!({"available":false,"enabled":false,"port":0,"generation":0})
    }
}

#[cfg(feature = "mcp")]
pub(crate) fn control_status(mirror: &crate::app::state::McpMirror) -> Value {
    json!({"available":true,"enabled":mirror.port!=0,"port":mirror.port,"generation":mirror.generation})
}

#[tauri::command]
pub async fn set_mcp_enabled(enabled: bool, app_handle: AppHandle) -> Result<Value, String> {
    #[cfg(feature = "mcp")]
    crate::integrations::mcp::set_enabled(app_handle.clone(), enabled, true).await?;
    #[cfg(not(feature = "mcp"))]
    if enabled {
        return Err("This build does not include AI control".into());
    }
    Ok(mcp_control_status(app_handle))
}
