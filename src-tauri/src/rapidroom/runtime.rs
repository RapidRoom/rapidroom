#[cfg(feature = "mcp")]
use tauri::Manager;

pub(crate) fn handle_display_event(window: &tauri::Window, event: &tauri::WindowEvent) {
    // Dragging the window to a display with a different backing scale
    // changes the physical size without ever emitting Resized.
    if let tauri::WindowEvent::ScaleFactorChanged { new_inner_size, .. } = event {
        crate::render::gpu::display::resize_display(window, *new_inner_size);
    }
}

/// One ONNX Runtime for every AI model: WebGPU and OpenVINO are both plugins of it.
pub(crate) fn ort_library_path(
    resource_path: &std::path::Path,
    library_name: &str,
) -> std::path::PathBuf {
    #[cfg(all(
        feature = "native-openvino",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    crate::ai::openvino_runtime::configure(resource_path);
    resource_path.join(library_name)
}

/// The WebGPU plugin offers a device even without Vulkan, and would run on a software driver (llvmpipe),
/// which is several times slower than ONNX Runtime's CPU provider. `WGPU_BACKEND` counts: the app
/// sets it to `gl` when the Vulkan driver is unusable.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) fn hardware_vulkan_adapter() -> bool {
    if cfg!(target_os = "macos") {
        return true;
    }
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    pollster::block_on(instance.enumerate_adapters(wgpu::Backends::VULKAN))
        .iter()
        .any(|adapter| adapter.get_info().device_type != wgpu::DeviceType::Cpu)
}

/// Whether a model that needs this much on the graphics card may go there now. Integrated graphics
/// use the computer's own memory, so a large model could push an open photo out of it (#1141).
pub(crate) fn memory_for_gpu_model(bytes: u64) -> bool {
    let mut system = match sysinfo::System::new() {
        Ok(system) => system,
        Err(_) => return false,
    };
    system.refresh_memory();
    let free = system.available_memory();
    if free < bytes {
        log::info!(
            "An AI model stays on the CPU: it needs {} MB for the GPU, {} MB are free",
            bytes >> 20,
            free >> 20
        );
    }
    free >= bytes
}

/// Puts a session on ONNX Runtime's own CPU provider. Naming its device is the only way: `ort`'s
/// `CPU` provider just sets the memory arena, and a session with no provider moves to OpenVINO's
/// CPU device once a denoise has registered that plugin (#858).
pub(crate) fn on_ort_cpu(
    builder: ort::session::builder::SessionBuilder,
) -> ort::Result<ort::session::builder::SessionBuilder> {
    #[cfg(target_os = "linux")]
    if let Some(cpu) = crate::ai::models::environment()?
        .devices()
        .find(|device| device.ep().is_ok_and(|ep| ep == "CPUExecutionProvider"))
    {
        return Ok(builder.with_devices([cpu], None)?);
    }
    Ok(builder)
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

#[cfg(test)]
mod tests {
    #[test]
    fn a_model_larger_than_the_free_memory_stays_on_the_cpu() {
        assert!(super::memory_for_gpu_model(1));
        assert!(!super::memory_for_gpu_model(u64::MAX));
    }
}
