use serde_json::{Value, json};
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::time::timeout;
use uuid::Uuid;

use super::{UI_TIMEOUT, adjustments};
use crate::app::state::{AppState, McpEditorState};

pub(super) fn active_session(app_handle: &AppHandle) -> Option<McpEditorState> {
    app_handle
        .state::<AppState>()
        .mcp
        .mirror
        .lock()
        .unwrap()
        .editor
        .clone()
}

pub(super) fn require_active_session(
    app_handle: &AppHandle,
    expected_path: Option<&str>,
) -> Result<McpEditorState, String> {
    let state = app_handle.state::<AppState>();
    let editor_state = state
        .mcp
        .mirror
        .lock()
        .unwrap()
        .editor
        .clone()
        .ok_or_else(|| {
            "RapidRAW MCP is available only while an image is loaded in the editor session"
                .to_string()
        })?;
    if let Some(expected_path) = expected_path
        && editor_state.path != expected_path
    {
        return Err(format!(
            "image is not in the active RapidRAW editor session: {expected_path}"
        ));
    }
    Ok(editor_state)
}

pub(super) async fn request_ui(
    app_handle: &AppHandle,
    kind: &str,
    payload: Value,
) -> Result<Value, String> {
    let request_id = Uuid::new_v4().to_string();
    let (sender, receiver) = tokio::sync::oneshot::channel();
    let state = app_handle.state::<AppState>();
    state
        .mcp
        .ui_waiters
        .lock()
        .unwrap()
        .insert(request_id.clone(), sender);

    let mut command = payload;
    if let Some(object) = command.as_object_mut() {
        object.insert("requestId".to_string(), Value::String(request_id.clone()));
        object.insert("kind".to_string(), Value::String(kind.to_string()));
        object.insert(
            "generation".into(),
            json!(state.mcp.mirror.lock().unwrap().generation),
        );
    }
    if let Err(error) = app_handle.emit("mcp-command", command) {
        state.mcp.ui_waiters.lock().unwrap().remove(&request_id);
        return Err(error.to_string());
    }

    match timeout(UI_TIMEOUT, receiver).await {
        Ok(Ok(result)) => result,
        Ok(Err(_)) => Err("MCP UI bridge was disconnected".to_string()),
        Err(_) => {
            state.mcp.ui_waiters.lock().unwrap().remove(&request_id);
            Err("RapidRAW UI did not acknowledge the MCP command in time".to_string())
        }
    }
}

pub fn ui_response(
    request_id: String,
    response: Value,
    error: Option<String>,
    state: State<'_, AppState>,
) -> Result<(), String> {
    let sender = state
        .mcp
        .ui_waiters
        .lock()
        .unwrap()
        .remove(&request_id)
        .ok_or_else(|| "unknown or expired MCP UI request".to_string())?;
    sender
        .send(error.map_or(Ok(response), Err))
        .map_err(|_| "MCP request receiver was dropped".to_string())
}

pub fn sync_editor_state(
    path: String,
    adjustments: Value,
    generation: u64,
    state: State<'_, AppState>,
) -> Result<Value, String> {
    // The editor's state is the truth even when it is outside the MCP schema
    // (an out-of-range value from an imported sidecar, say). Store it anyway and
    // report the problem, so MCP never serves an older state.
    let validation_error =
        adjustments::validate_adjustments_with_baseline(&adjustments, Some(&adjustments)).err();
    let revision = adjustments::revision_for(&path, &adjustments);
    let editor_state = McpEditorState {
        path,
        adjustments,
        revision,
        validation_error,
    };
    let value = editor_state_value(&editor_state);
    state
        .mcp
        .mirror
        .lock()
        .unwrap()
        .publish(generation, Some(editor_state))?;
    Ok(value)
}

pub fn clear_editor_session(generation: u64, state: State<'_, AppState>) -> Result<(), String> {
    state.mcp.mirror.lock().unwrap().publish(generation, None)
}

pub(super) fn editor_state_value(state: &McpEditorState) -> Value {
    json!({
        "imagePath": state.path,
        "adjustments": state.adjustments,
        "editRevision": state.revision,
        "isSelected": true,
        "validationError": state.validation_error,
    })
}

pub(super) fn ensure_path_exists(path: &str, directory: bool) -> Result<(), String> {
    let (source_path, _) = crate::library::sidecars::parse_virtual_path(path);
    let valid = if directory {
        source_path.is_dir()
    } else {
        source_path.is_file()
    };
    if valid {
        Ok(())
    } else {
        Err(format!("path does not exist or has the wrong type: {path}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actual_javascript_style_coordinates_survive_rpc_state_roundtrips() {
        // Captured from the production Amount200 failure. Browser-generated
        // curve coordinates must keep their IEEE-754 values through IPC/RPC;
        // otherwise an unchanged editor is falsely rejected as a stale base.
        let coordinates = [
            183.00000000000006_f64,
            217.00000000000006,
            238.00000000000006,
            239.00000000000006,
        ];
        let mut state = json!({"curves":{"blue":[{"x":192,"y":coordinates[0]}],"green":[{"x":192,"y":coordinates[1]}],"luma":[{"x":192,"y":coordinates[2]}],"red":[{"x":192,"y":coordinates[3]}]}});
        for _ in 0..8 {
            state = serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
            for (channel, expected) in ["blue", "green", "luma", "red"]
                .into_iter()
                .zip(coordinates)
            {
                assert_eq!(
                    state["curves"][channel][0]["y"].as_f64().unwrap().to_bits(),
                    expected.to_bits(),
                    "{channel}"
                );
            }
        }
    }
}

#[cfg(test)]
mod mirror_restart_tests {
    use crate::app::state::{McpEditorState, McpMirror};

    fn photo(path: &str) -> McpEditorState {
        McpEditorState {
            path: path.into(),
            adjustments: serde_json::json!({}),
            revision: path.into(),
            validation_error: None,
        }
    }

    #[test]
    fn restarted_listener_has_no_editor_until_a_current_mirror_arrives() {
        let mut mirror = McpMirror {
            port: 7790,
            ..Default::default()
        };
        let old = mirror.generation;
        mirror.publish(old, Some(photo("/a.raw"))).unwrap();

        mirror.stop();
        assert!(mirror.publish(old, Some(photo("/a.raw"))).is_err());
        // The listener can restart on the same port before the UI mirrors B.
        mirror.port = 7790;
        assert!(mirror.editor.is_none());
        assert!(mirror.publish(old, Some(photo("/a.raw"))).is_err());
        assert!(mirror.editor.is_none());

        mirror
            .publish(mirror.generation, Some(photo("/b.raw")))
            .unwrap();
        assert!(mirror.publish(old, None).is_err());
        assert_eq!(mirror.editor.unwrap().path, "/b.raw");
    }
}
