#[cfg(feature = "mcp")]
use tauri::Manager;

pub(crate) fn handle_display_event(window: &tauri::Window, event: &tauri::WindowEvent) {
    // Dragging the window to a display with a different backing scale
    // changes the physical size without ever emitting Resized.
    if let tauri::WindowEvent::ScaleFactorChanged { new_inner_size, .. } = event {
        crate::render::gpu::display::resize_display(window, *new_inner_size);
    }
}

pub(crate) fn ort_library_path(
    resource_path: &std::path::Path,
    library_name: &str,
) -> std::path::PathBuf {
    #[cfg(all(
        feature = "native-openvino",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    let accelerated = crate::ai::openvino_runtime::configure(resource_path);
    #[cfg(not(all(
        feature = "native-openvino",
        target_os = "linux",
        target_arch = "x86_64"
    )))]
    let accelerated: Option<std::path::PathBuf> = None;
    accelerated.unwrap_or_else(|| resource_path.join(library_name))
}

#[cfg(feature = "mcp")]
pub(crate) fn start_mcp(
    app_handle: &tauri::AppHandle,
    settings: &crate::app::settings::AppSettings,
) {
    if let Err(error) = crate::integrations::mcp::initialize_runtime(app_handle) {
        log::warn!("Unable to initialize MCP runtime: {}", error);
    } else if settings.mcp_enabled {
        crate::integrations::mcp::start_server(app_handle.clone());
    }
}

#[cfg(not(feature = "mcp"))]
pub(crate) fn start_mcp(
    _app_handle: &tauri::AppHandle,
    _settings: &crate::app::settings::AppSettings,
) {
}

#[cfg(feature = "mcp")]
pub(crate) fn cleanup_mcp(window: &tauri::Window) {
    if window.label() == "main" {
        crate::integrations::mcp::cleanup_endpoint(window.app_handle());
    }
}

#[cfg(not(feature = "mcp"))]
pub(crate) fn cleanup_mcp(_window: &tauri::Window) {}
