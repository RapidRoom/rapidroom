//! Copy the finished picture to the clipboard: the photo as the last export settings would write
//! it as a JPEG, but always in sRGB, at most [`LONG_EDGE`] pixels on the long side and without
//! location data.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::Value;
use tauri::Manager;

use super::rapidroom_export::{
    load_export_sidecar, prepare_instagram_settings, rendered_dimensions_for_base,
    resolve_instagram_framing,
};
use super::{
    encode::encode_image_to_bytes, estimate_export_memory, geometry::compute_export_output_size,
    process_image_for_export, settings::ExportAdjustmentsMode, settings::ExportSettings,
    settings::ResizeMode, settings::ResizeOptions, wait_for_ai_bases,
};
use crate::adjustments::develop_defaults;
use crate::app::settings::{ExportPreset, load_settings};
use crate::app::state::AppState;
use crate::decode::formats::is_raw_file;
use crate::decode::image_loader::prepare_base_image;
use crate::library::sidecars::parse_virtual_path;
use crate::render::adjustment_utils::hydrate_adjustments;
use crate::render::color_space::OutputColorSpace;
use crate::render::gpu::context::get_or_init_gpu_context;
use crate::render::preview::cached_base_image;

const LONG_EDGE: u32 = 2560;
const LAST_USED_PRESET_ID: &str = "__last_used__";

/// The copy that is still wanted. Starting another one cancels it: the newest copy wins.
static CURRENT: Mutex<Option<Arc<AtomicBool>>> = Mutex::new(None);

fn begin() -> Arc<AtomicBool> {
    let token = Arc::new(AtomicBool::new(false));
    let mut current = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(older) = current.replace(Arc::clone(&token)) {
        older.store(true, Ordering::SeqCst);
    }
    token
}

fn still_wanted(token: &AtomicBool) -> Result<(), String> {
    if token.load(Ordering::SeqCst) {
        Err("A newer copy replaced this one.".to_string())
    } else {
        Ok(())
    }
}

/// The settings of the last export, as a plain sRGB SDR JPEG without location data.
fn clipboard_settings(presets: &[ExportPreset]) -> Result<ExportSettings, String> {
    let mut settings = match presets.iter().find(|p| p.id == LAST_USED_PRESET_ID) {
        Some(preset) => crate::export::export_recipes::preset_to_export_settings(preset)?,
        // What the export panel starts with before the first export.
        None => serde_json::from_value(serde_json::json!({
            "jpegQuality": 90,
            "keepMetadata": true,
            "stripGps": true,
            "stripPrivateMetadata": true,
        }))
        .map_err(|e| e.to_string())?,
    };
    settings.strip_gps = true;
    // A last export from before this setting has no value for it, which reads as off.
    settings.strip_private_metadata = true;
    settings.hdr = false;
    // For chats and posts, where many programs ignore the embedded profile.
    settings.color_space = OutputColorSpace::Srgb;
    settings.export_original = None;
    settings.export_masks = false;
    Ok(settings)
}

/// Shrinks the resize so that the finished canvas, borders and padding included, fits.
fn cap_long_edge(settings: &mut ExportSettings, width: u32, height: u32) {
    let (out_width, out_height) = compute_export_output_size(width, height, settings);
    if out_width.max(out_height) > LONG_EDGE {
        settings.resize = Some(ResizeOptions {
            mode: ResizeMode::LongEdge,
            value: LONG_EDGE,
            dont_enlarge: true,
        });
    }
}

struct Picture {
    png: Vec<u8>,
    jpeg: Vec<u8>,
}

fn render(
    path: &str,
    current_edit: Option<Value>,
    app_handle: &tauri::AppHandle,
    token: &AtomicBool,
) -> Result<Picture, String> {
    let state = app_handle.state::<AppState>();
    let settings = load_settings(app_handle.clone()).unwrap_or_default();
    let mut export_settings = clipboard_settings(&settings.export_presets)?;
    prepare_instagram_settings(&mut export_settings, "jpg")?;

    let (source_path, sidecar_path) = parse_virtual_path(path);
    let source_path_str = source_path.to_string_lossy().to_string();
    tauri::async_runtime::block_on(crate::integrations::immich::ensure_local(
        app_handle,
        &source_path,
    ))?;
    let context = get_or_init_gpu_context(&state, app_handle)?;
    still_wanted(token)?;

    let is_current_edit = current_edit.is_some();
    if !is_current_edit {
        crate::ai::jobs::ensure_ready(app_handle, path, token)
            .map_err(|e| format!("Failed to generate AI results: {e}"))?;
    }
    let mode = ExportAdjustmentsMode::UseSidecars {
        active_path: is_current_edit.then(|| path.to_string()),
        active_adjustments: current_edit.clone(),
    };
    let sidecar = load_export_sidecar(
        &sidecar_path,
        &source_path,
        &settings,
        &mode,
        is_current_edit,
    )?;
    let mut js_adjustments = current_edit.unwrap_or_else(|| {
        develop_defaults::resolve(&sidecar.adjustments, &source_path).into_owned()
    });
    hydrate_adjustments(&state, &mut js_adjustments);
    let framing = resolve_instagram_framing(&export_settings, path, &sidecar);
    let export_xmp = crate::metadata::export_metadata::ExportXmp::from_metadata(&sidecar);

    let is_raw = is_raw_file(&source_path_str);
    // The editor's own pixels, when this photo is open and they match its recipe.
    let loaded_image = is_current_edit
        .then(|| {
            state
                .original_image
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
        })
        .flatten()
        .filter(|loaded| parse_virtual_path(&loaded.path).0 == source_path)
        .filter(|loaded| {
            loaded.lateral_ca
                == crate::adjustments::rapidroom_lateral_ca::decoded(path, &js_adjustments)
        });

    let estimated_memory = estimate_export_memory(
        &source_path_str,
        is_raw,
        loaded_image
            .as_ref()
            .map(|loaded| (loaded.image.width(), loaded.image.height())),
        crate::export::geometry::upscale_factor(&js_adjustments),
        js_adjustments["masks"].as_array().map_or(0, |m| m.len()),
        "jpg",
        export_settings.jpeg_quality,
    );
    let _reservation = state
        .memory_budget
        .reserve(estimated_memory, Some(token))
        .ok_or("A newer copy replaced this one.")?;

    let decode_settings =
        crate::adjustments::rapidroom_lateral_ca::settings_for(&settings, path, &js_adjustments);
    let loaded_image = loaded_image
        .map(|loaded| {
            crate::decode::rapidroom_image_loader::exact_for_file(
                &state.decoded_image_cache,
                &state.decode_flights,
                loaded,
                &decode_settings,
            )
        })
        .transpose()?;
    let (source_image, source_image_path) = match &loaded_image {
        Some(loaded) => (Arc::clone(&loaded.image), loaded.path.as_str()),
        None => (
            Arc::new(crate::export::original::load_export_source_image(
                &source_path_str,
                &decode_settings,
            )?),
            source_path_str.as_str(),
        ),
    };
    still_wanted(token)?;
    if is_current_edit {
        wait_for_ai_bases(app_handle, path, &source_image, &js_adjustments, token)?;
    }
    let base_image = loaded_image
        .as_ref()
        .and_then(|loaded| cached_base_image(&state, &loaded.image, &js_adjustments))
        .unwrap_or_else(|| {
            match prepare_base_image(&source_image, source_image_path, &js_adjustments) {
                std::borrow::Cow::Owned(prepared) => Arc::new(prepared),
                std::borrow::Cow::Borrowed(_) => Arc::clone(&source_image),
            }
        });
    let base_scale = crate::ai::upscale::scale_between(&source_image, &base_image);
    drop(source_image);

    let (width, height) = rendered_dimensions_for_base(
        (base_image.width(), base_image.height()),
        base_scale,
        &js_adjustments,
    );
    cap_long_edge(&mut export_settings, width, height);
    still_wanted(token)?;

    let mut image = process_image_for_export(
        &source_path_str,
        framing.as_ref(),
        &base_image,
        base_scale,
        &js_adjustments,
        &export_settings,
        &context,
        &state,
        is_raw,
        app_handle,
        "jpg",
        None,
    )?
    .image;
    drop(base_image);
    // Rounding in the size estimate must not break the promise.
    if image.width().max(image.height()) > LONG_EDGE {
        image = image.resize(LONG_EDGE, LONG_EDGE, image::imageops::FilterType::Lanczos3);
    }
    still_wanted(token)?;

    let mut jpeg = encode_image_to_bytes(&image, "jpg", &export_settings, None, None)?;
    if export_settings.keep_metadata {
        crate::metadata::export_metadata::write_image_with_metadata(
            &mut jpeg,
            &source_path_str,
            "jpg",
            crate::metadata::export_privacy::ExportMetadataPrivacy::from_settings(&export_settings),
            &export_xmp,
            export_settings.dpi,
            true,
        )?;
    }
    let png = encode_image_to_bytes(&image, "png", &export_settings, None, None)?;
    still_wanted(token)?;
    Ok(Picture { png, jpeg })
}

/// Main thread only. GTK keeps the data and serves it until something else is copied, also
/// while the window is not focused. It works the same on Wayland and X11.
#[cfg(target_os = "linux")]
fn put_on_clipboard(picture: Picture) -> Result<(), String> {
    let clipboard = gtk::Clipboard::get(&gtk::gdk::SELECTION_CLIPBOARD);
    let targets = [
        gtk::TargetEntry::new("image/png", gtk::TargetFlags::empty(), 0),
        gtk::TargetEntry::new("image/jpeg", gtk::TargetFlags::empty(), 1),
    ];
    let accepted = clipboard.set_with_data(&targets, move |_, selection, info| {
        let data = if info == 1 {
            &picture.jpeg
        } else {
            &picture.png
        };
        selection.set(&selection.target(), 8, data);
    });
    if accepted {
        Ok(())
    } else {
        Err("The clipboard did not accept the picture.".to_string())
    }
}

#[cfg(not(target_os = "linux"))]
fn put_on_clipboard(_picture: Picture) -> Result<(), String> {
    Err("Copying the picture is only available on Linux.".to_string())
}

/// What became of one copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum CopyOutcome {
    Copied,
    /// A newer copy replaced this one, so there is nothing to say.
    Superseded,
    /// Handed to GTK while no window of ours was active. GNOME ignores that on Wayland, without
    /// an error, so the user has to be told.
    NotActive,
}

/// Main thread only.
#[cfg(target_os = "linux")]
fn may_be_ignored() -> bool {
    use gtk::prelude::*;
    let wayland =
        gtk::gdk::Display::default().is_some_and(|d| d.type_().name().contains("Wayland"));
    wayland
        && !gtk::Window::list_toplevels()
            .into_iter()
            .filter_map(|widget| widget.downcast::<gtk::Window>().ok())
            .any(|window| window.is_active())
}

#[cfg(not(target_os = "linux"))]
fn may_be_ignored() -> bool {
    false
}

#[tauri::command]
pub async fn copy_picture_to_clipboard(
    path: String,
    current_edit_adjustments: Option<Value>,
    app_handle: tauri::AppHandle,
) -> Result<CopyOutcome, String> {
    let token = begin();
    let worker_token = Arc::clone(&token);
    let worker_handle = app_handle.clone();
    let rendered = tokio::task::spawn_blocking(move || {
        render(
            &path,
            current_edit_adjustments,
            &worker_handle,
            &worker_token,
        )
    })
    .await
    .map_err(|e| format!("Copying the picture stopped unexpectedly: {e}"))
    .and_then(|result| result);
    let picture = match rendered {
        Ok(picture) => picture,
        Err(_) if token.load(Ordering::SeqCst) => return Ok(CopyOutcome::Superseded),
        Err(error) => return Err(error),
    };

    let (tx, rx) = tokio::sync::oneshot::channel();
    app_handle
        .run_on_main_thread(move || {
            // Checked here, on the one thread that writes, so an older copy can't land last.
            let result = if token.load(Ordering::SeqCst) {
                Ok(CopyOutcome::Superseded)
            } else {
                let ignored = may_be_ignored();
                put_on_clipboard(picture).map(|()| {
                    if ignored {
                        CopyOutcome::NotActive
                    } else {
                        CopyOutcome::Copied
                    }
                })
            };
            let _ = tx.send(result);
        })
        .map_err(|e| e.to_string())?;
    rx.await.map_err(|e| e.to_string())?
}

#[cfg(test)]
#[path = "rapidroom_clipboard_tests.rs"]
mod tests;
