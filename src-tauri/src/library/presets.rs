use crate::app::settings::load_settings;
use crate::app::state::AppState;
use crate::decode::formats::is_raw_file;
use crate::library::file_ops::{ensure_card_writable, write_file_atomic};
use crate::library::sidecars::parse_virtual_path;
use crate::library::{lrtemplate, preset_converter};
use crate::masks::generation::{
    MaskContent, MaskDefinition, generate_mask_bitmap, get_cached_or_generate_masks,
};
use crate::masks::source::MaskBase;
#[cfg(target_os = "android")]
use crate::platform::android::{
    is_android_content_uri, read_android_content_uri, resolve_android_content_uri_name,
};
use crate::render::cache_utils::calculate_base_hash;
use crate::render::gpu::context::get_or_init_gpu_context;
use crate::render::gpu::output::process_and_get_dynamic_image;
use crate::render::gpu::processor::RenderRequest;
use crate::render::image_processing::downscale_f32_image;
use crate::render::options::resolve_render_options_from_handle;
use crate::render::preview::prepare_preview_source;
use crate::render::source::RenderSource;
use crate::render::uniforms::get_all_adjustments_from_json;
use anyhow::Result;
use chrono::Utc;
use image::codecs::jpeg::JpegEncoder;
use image::{DynamicImage, GenericImageView, ImageBuffer, Luma, RgbImage};
use regex::regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::borrow::Cow;
use std::collections::HashSet;
use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::io::Cursor;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use tauri::{
    AppHandle, Manager,
    ipc::{Channel, InvokeResponseBody, Response},
};
use uuid::Uuid;

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct CommunityPreset {
    pub name: String,
    pub creator: String,
    pub adjustments: Value,
    #[serde(rename = "includeMasks")]
    pub include_masks: Option<bool>,
    #[serde(rename = "includeCropTransform")]
    pub include_crop_transform: Option<bool>,
}

#[tauri::command]
pub async fn generate_preset_preview(
    js_adjustments: serde_json::Value,
    app_handle: tauri::AppHandle,
) -> Result<Response, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app_handle.state::<AppState>();
        let context = get_or_init_gpu_context(&state, &app_handle)?;

        let loaded_image = state
            .original_image
            .lock()
            .unwrap()
            .clone()
            .ok_or("No original image loaded for preset preview")?;
        let is_raw = loaded_image.is_raw;

        let mut js_adjustments = js_adjustments;
        if crate::ai::jobs::has_ai_results(&js_adjustments) {
            let (source_path, sidecar_path) =
                crate::library::sidecars::parse_virtual_path(&loaded_image.path);
            if let Some(source_id) = crate::ai::jobs::source_id(&source_path) {
                let existing = crate::metadata::sidecar::load_sidecar(&sidecar_path).adjustments;
                crate::ai::jobs::reconcile_ai_results(
                    &mut js_adjustments,
                    &existing,
                    &source_id,
                    false,
                );
            }
        }

        crate::masks::anchor::resolve_loaded(&mut js_adjustments, &loaded_image, None);

        const PRESET_PREVIEW_DIM: u32 = 400;

        let preview = prepare_preview_source(
            &state,
            &context,
            &loaded_image,
            &js_adjustments,
            PRESET_PREVIEW_DIM,
            None,
        )?;
        let source = preview.render_source(&js_adjustments);
        let (scale_for_gpu, unscaled_crop_offset) = (preview.scale, preview.unscaled_crop_offset);
        let (img_w, img_h) = source.size();

        let mask_definitions: Vec<MaskDefinition> =
            crate::masks::generation::parse_mask_definitions(&js_adjustments);

        let scaled_crop_offset = (
            unscaled_crop_offset.0 * scale_for_gpu,
            unscaled_crop_offset.1 * scale_for_gpu,
        );
        let source = source.retouched(scale_for_gpu, scaled_crop_offset, is_raw);

        let mask_bitmaps = get_cached_or_generate_masks(
            &state,
            &loaded_image.path,
            &mask_definitions,
            img_w,
            img_h,
            scale_for_gpu,
            scaled_crop_offset,
            &js_adjustments,
            None,
        )
        .bitmaps;

        let render = resolve_render_options_from_handle(&app_handle, is_raw);
        let mut all_adjustments =
            get_all_adjustments_from_json(&js_adjustments, is_raw, loaded_image.as_shot, render);
        all_adjustments.global.show_clipping = 0;
        let lut_path = js_adjustments["lutPath"].as_str();
        let lut = lut_path
            .and_then(|p| crate::adjustments::lut_processing::get_or_load_lut(&state, p).ok());

        let processed_image = process_and_get_dynamic_image(
            &context,
            &state,
            &source,
            RenderRequest {
                adjustments: all_adjustments,
                mask_bitmaps: &mask_bitmaps,
                mask_cache_key: None,
                lut,
                roi: None,
                hsl_probe: false,
                motion_blur: crate::effects::motion_blur::MotionBlurs::new(
                    &source,
                    (img_w, img_h),
                    scaled_crop_offset,
                    loaded_image.image.width().max(loaded_image.image.height()) as f32
                        * scale_for_gpu,
                ),
            },
            "generate_preset_preview",
        )?;

        let mut buf = Cursor::new(Vec::new());
        processed_image
            .to_rgb8()
            .write_with_encoder(JpegEncoder::new_with_quality(&mut buf, 80))
            .map_err(|e| e.to_string())?;

        Ok(Response::new(buf.into_inner()))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn fetch_community_presets() -> Result<Vec<CommunityPreset>, String> {
    let client = reqwest::Client::new();
    let url = "https://raw.githubusercontent.com/CyberTimon/RapidRAW-Presets/main/manifest.json";

    let response = client
        .get(url)
        .header("User-Agent", "RapidRAW-App")
        .send()
        .await
        .map_err(|e| format!("Failed to fetch manifest from GitHub: {}", e))?;

    if !response.status().is_success() {
        return Err(format!("GitHub returned an error: {}", response.status()));
    }

    let presets: Vec<CommunityPreset> = response
        .json()
        .await
        .map_err(|e| format!("Failed to parse manifest.json: {}", e))?;

    Ok(presets)
}

static COMMUNITY_PREVIEW_RUN: AtomicU64 = AtomicU64::new(0);

#[tauri::command]
pub async fn generate_all_community_previews(
    image_paths: Vec<String>,
    presets: Vec<CommunityPreset>,
    on_preview: Channel,
    app_handle: tauri::AppHandle,
) -> Result<(), String> {
    let run = COMMUNITY_PREVIEW_RUN.fetch_add(1, Ordering::SeqCst) + 1;
    let is_superseded = move || COMMUNITY_PREVIEW_RUN.load(Ordering::SeqCst) != run;

    tauri::async_runtime::spawn_blocking(move || {
        let state = app_handle.state::<AppState>();
        let context = get_or_init_gpu_context(&state, &app_handle)?;

        const TILE_DIM: u32 = 360;
        const PROCESSING_DIM: u32 = TILE_DIM * 2;

        let settings = load_settings(app_handle.clone()).unwrap_or_default();

        let mut base_thumbnails: Vec<(
            DynamicImage,
            bool,
            crate::decode::as_shot::AsShot,
            f32,
            u64,
            String,
        )> = Vec::new();
        for image_path in image_paths.iter() {
            if is_superseded() {
                return Ok(());
            }
            let (source_path, _) = parse_virtual_path(image_path);
            let source_path_str = source_path.to_string_lossy().to_string();
            let image_bytes = fs::read(&source_path).map_err(|e| e.to_string())?;
            let original_image = crate::decode::image_loader::load_base_image_from_bytes(
                &image_bytes,
                &source_path_str,
                true,
                &settings,
                None,
            )
            .map_err(|e| e.to_string())?;

            let is_raw = is_raw_file(&source_path_str);
            let (orig_w, orig_h) = original_image.dimensions();
            let (base_image, base_scale) = if orig_w > PROCESSING_DIM || orig_h > PROCESSING_DIM {
                let downscaled =
                    downscale_f32_image(&original_image, PROCESSING_DIM, PROCESSING_DIM);
                let scale = downscaled.width() as f32 / orig_w as f32;
                (downscaled, scale)
            } else {
                (original_image, 1.0)
            };

            let mut sample_hasher = DefaultHasher::new();
            image_path.hash(&mut sample_hasher);

            base_thumbnails.push((
                base_image,
                is_raw,
                crate::decode::as_shot::as_shot(&source_path_str),
                base_scale,
                sample_hasher.finish(),
                image_path.clone(),
            ));
        }

        for preset in presets.iter() {
            if is_superseded() {
                return Ok(());
            }

            let mut processed_tiles: Vec<RgbImage> = Vec::new();
            let js_adjustments = &preset.adjustments;

            for (base_image, is_raw, as_shot, base_scale, sample_id, image_path) in
                base_thumbnails.iter()
            {
                let mut scaled_adjustments = js_adjustments.clone();
                crate::masks::anchor::resolve_anchors(
                    &mut scaled_adjustments,
                    None,
                    image_path,
                    crate::masks::anchor::original_dims(base_image, *base_scale),
                );
                if let Some(crop_val) = scaled_adjustments.get_mut("crop") {
                    *crop_val =
                        crate::render::geometry::scale_crop_value(crop_val, *base_scale as f64);
                }

                let converted = crate::adjustments::negative_conversion::apply_negative_conversion(
                    Cow::Borrowed(base_image),
                    *is_raw,
                    &scaled_adjustments,
                );
                let source_id = {
                    let mut hasher = DefaultHasher::new();
                    sample_id.hash(&mut hasher);
                    calculate_base_hash(&scaled_adjustments).hash(&mut hasher);
                    hasher.finish()
                };
                let source = RenderSource::edited_unaligned(
                    &converted,
                    source_id,
                    image_path,
                    &scaled_adjustments,
                );
                let (img_w, img_h) = source.size();

                let mask_definitions: Vec<MaskDefinition> =
                    crate::masks::generation::parse_mask_definitions(&scaled_adjustments);

                let actual_scaled_crop_offset = source.crop_offset();
                let source = source.retouched(*base_scale, actual_scaled_crop_offset, *is_raw);

                let mask_source = mask_definitions
                    .iter()
                    .any(MaskDefinition::requires_warped_image)
                    .then(|| {
                        MaskBase {
                            image: &converted,
                            units: *base_scale,
                            is_raw: *is_raw,
                            // Unaligned, as the preview's own source (edited_unaligned).
                            lateral_ca: None,
                        }
                        .source(
                            image_path,
                            &scaled_adjustments,
                            *base_scale,
                        )
                    });
                let mask_bitmaps: Vec<ImageBuffer<Luma<u8>, Vec<u8>>> = mask_definitions
                    .iter()
                    .filter_map(|def| {
                        generate_mask_bitmap(
                            def,
                            img_w,
                            img_h,
                            *base_scale,
                            actual_scaled_crop_offset,
                            MaskContent::of(&scaled_adjustments, mask_source.as_ref()),
                        )
                    })
                    .collect();

                let render = resolve_render_options_from_handle(&app_handle, *is_raw);
                let all_adjustments =
                    get_all_adjustments_from_json(&scaled_adjustments, *is_raw, *as_shot, render);
                let lut_path = js_adjustments["lutPath"].as_str();
                let lut = lut_path.and_then(|p| {
                    crate::adjustments::lut_processing::get_or_load_lut(&state, p).ok()
                });

                let processed_image_dynamic =
                    crate::render::gpu::output::process_and_get_dynamic_image(
                        &context,
                        &state,
                        &source,
                        RenderRequest {
                            adjustments: all_adjustments,
                            mask_bitmaps: &mask_bitmaps,
                            mask_cache_key: None,
                            lut,
                            roi: None,
                            hsl_probe: false,
                            motion_blur: crate::effects::motion_blur::MotionBlurs::new(
                                &source,
                                (img_w, img_h),
                                actual_scaled_crop_offset,
                                base_image.width().max(base_image.height()) as f32,
                            ),
                        },
                        "generate_all_community_previews",
                    )?;

                let processed_image = processed_image_dynamic.to_rgb8();

                let (proc_w, proc_h) = processed_image.dimensions();
                let size = proc_w.min(proc_h);
                let cropped_processed_image = image::imageops::crop_imm(
                    &processed_image,
                    (proc_w - size) / 2,
                    (proc_h - size) / 2,
                    size,
                    size,
                )
                .to_image();

                let final_tile = image::imageops::resize(
                    &cropped_processed_image,
                    TILE_DIM,
                    TILE_DIM,
                    image::imageops::FilterType::Lanczos3,
                );
                processed_tiles.push(final_tile);
            }

            let final_image_buffer = match processed_tiles.len() {
                1 => processed_tiles.remove(0),
                2 => {
                    let mut canvas = RgbImage::new(TILE_DIM * 2, TILE_DIM);
                    image::imageops::overlay(&mut canvas, &processed_tiles[0], 0, 0);
                    image::imageops::overlay(&mut canvas, &processed_tiles[1], TILE_DIM as i64, 0);
                    canvas
                }
                4 => {
                    let mut canvas = RgbImage::new(TILE_DIM * 2, TILE_DIM * 2);
                    image::imageops::overlay(&mut canvas, &processed_tiles[0], 0, 0);
                    image::imageops::overlay(&mut canvas, &processed_tiles[1], TILE_DIM as i64, 0);
                    image::imageops::overlay(&mut canvas, &processed_tiles[2], 0, TILE_DIM as i64);
                    image::imageops::overlay(
                        &mut canvas,
                        &processed_tiles[3],
                        TILE_DIM as i64,
                        TILE_DIM as i64,
                    );
                    canvas
                }
                _ => continue,
            };

            let mut jpeg = Cursor::new(Vec::new());
            if final_image_buffer
                .write_with_encoder(JpegEncoder::new_with_quality(&mut jpeg, 75))
                .is_ok()
            {
                let jpeg = jpeg.into_inner();
                let mut packet = Vec::with_capacity(4 + preset.name.len() + jpeg.len());
                packet.extend_from_slice(&(preset.name.len() as u32).to_le_bytes());
                packet.extend_from_slice(preset.name.as_bytes());
                packet.extend_from_slice(&jpeg);
                on_preview
                    .send(InvokeResponseBody::Raw(packet))
                    .map_err(|e| e.to_string())?;
            }
        }

        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Preset {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub adjustments: Value,
    #[serde(rename = "includeMasks", skip_serializing_if = "Option::is_none")]
    pub include_masks: Option<bool>,
    #[serde(
        rename = "includeCropTransform",
        skip_serializing_if = "Option::is_none"
    )]
    pub include_crop_transform: Option<bool>,
    #[serde(rename = "presetType", skip_serializing_if = "Option::is_none")]
    pub preset_type: Option<String>,
    #[serde(rename = "curvePreset", skip_serializing_if = "Option::is_none")]
    pub curve_preset: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub favorite: Option<bool>,
    #[serde(
        rename = "cameraModelRestriction",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub camera_model_restriction: Option<String>,
    #[serde(
        rename = "unavailableReason",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub unavailable_reason: Option<String>,
}

#[derive(Serialize)]
struct ExportPresetFile<'a> {
    creator: &'a str,
    presets: &'a [PresetItem],
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct PresetFolder {
    pub id: String,
    pub name: String,
    pub children: Vec<Preset>,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub enum PresetItem {
    Preset(Preset),
    Folder(PresetFolder),
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct PresetFile {
    pub presets: Vec<PresetItem>,
}

#[derive(Serialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct PresetImportFailure {
    pub file_name: String,
    pub error: String,
}

#[derive(Serialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct PresetImportWarning {
    pub file_name: String,
    pub message: String,
}

#[derive(Serialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct PresetImportResult {
    pub presets: Vec<PresetItem>,
    pub failures: Vec<PresetImportFailure>,
    pub warnings: Vec<PresetImportWarning>,
}

fn get_presets_path(app_handle: &AppHandle) -> Result<std::path::PathBuf, String> {
    let presets_dir = app_handle
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join("presets");

    if !presets_dir.exists() {
        fs::create_dir_all(&presets_dir).map_err(|e| e.to_string())?;
    }

    Ok(presets_dir.join("presets.json"))
}

static PRESET_LIBRARY_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn backup_presets(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let date = Utc::now().format("%Y-%m-%d");
    for index in 0..1000 {
        let suffix = if index == 0 {
            String::new()
        } else {
            format!("-{index}")
        };
        let backup = path.with_file_name(format!("presets.json.bak-{date}{suffix}"));
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&backup) {
            Ok(mut file) => {
                if let Err(error) = file.write_all(bytes).and_then(|()| file.sync_all()) {
                    let _ = fs::remove_file(&backup);
                    return Err(error.to_string());
                }
                #[cfg(unix)]
                fs::File::open(path.parent().ok_or("Presets directory missing")?)
                    .and_then(|parent| parent.sync_all())
                    .map_err(|e| e.to_string())?;
                return Ok(());
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.to_string()),
        }
    }
    Err("No free presets backup name".into())
}

fn load_presets_at(path: &Path) -> Result<Vec<PresetItem>, String> {
    let _guard = PRESET_LIBRARY_LOCK.lock().map_err(|e| e.to_string())?;
    let marker = path.with_file_name(".rapidroom-styles-v1");
    let replacement_marker = path.with_file_name(".rapidroom-styles-replacement-v1");
    let replacement_v2 = path.with_file_name(".rapidroom-styles-replacement-v2");
    let bytes = match fs::read(path) {
        Ok(bytes) => Some(bytes),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.to_string()),
    };
    let mut raw: Vec<Value> = if let Some(bytes) = &bytes {
        serde_json::from_slice(bytes).map_err(|e| e.to_string())?
    } else if !marker.exists() {
        serde_json::to_value(crate::library::starter_presets::library()?)
            .map_err(|e| e.to_string())?
            .as_array()
            .ok_or("Invalid built-in library")?
            .clone()
    } else {
        Vec::new()
    };
    // Validate before creating a backup or changing any files. Keep the raw
    // objects for v2 so fields from newer or imported presets survive intact.
    let mut presets: Vec<PresetItem> =
        serde_json::from_value(Value::Array(raw.clone())).map_err(|e| e.to_string())?;
    if !marker.exists() || !replacement_marker.exists() || !replacement_v2.exists() {
        if let Some(bytes) = &bytes {
            backup_presets(path, bytes)?;
        }
        if !replacement_v2.exists() {
            crate::library::starter_presets::retire_legacy_stock_folders(&mut raw)?;
            presets =
                serde_json::from_value(Value::Array(raw.clone())).map_err(|e| e.to_string())?;
        }
        if !marker.exists() {
            let before = presets.len();
            crate::library::starter_presets::include_styles(&mut presets)?;
            let additions = presets.len() - before;
            let added: Vec<Value> = presets[..additions]
                .iter()
                .map(serde_json::to_value)
                .collect::<Result<_, _>>()
                .map_err(|e| e.to_string())?;
            raw.splice(0..0, added);
        }
        // Persist before markers; a prior Styles marker protects deletions.
        let content = serde_json::to_vec_pretty(&raw).map_err(|e| e.to_string())?;
        write_file_atomic(path, &content).map_err(|e| e.to_string())?;
        write_file_atomic(&replacement_marker, b"1\n").map_err(|e| e.to_string())?;
        write_file_atomic(&marker, b"1\n").map_err(|e| e.to_string())?;
        write_file_atomic(&replacement_v2, b"1\n").map_err(|e| e.to_string())?;
    }
    Ok(presets)
}

#[tauri::command]
pub fn load_presets(app_handle: AppHandle) -> Result<Vec<PresetItem>, String> {
    load_presets_at(&get_presets_path(&app_handle)?)
}

fn save_presets_at(path: &Path, presets: &[PresetItem]) -> Result<(), String> {
    let _guard = PRESET_LIBRARY_LOCK.lock().map_err(|e| e.to_string())?;
    let existing = match fs::read(path) {
        Ok(bytes) => Some(bytes),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.to_string()),
    };
    if let Some(bytes) = existing
        && serde_json::from_slice::<Vec<PresetItem>>(&bytes).is_err()
    {
        backup_presets(path, &bytes)?;
    }
    let json_string = serde_json::to_string_pretty(presets).map_err(|e| e.to_string())?;
    write_file_atomic(path, json_string.as_bytes()).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn save_presets(presets: Vec<PresetItem>, app_handle: AppHandle) -> Result<(), String> {
    save_presets_at(&get_presets_path(&app_handle)?, &presets)?;
    crate::adjustments::develop_defaults::refresh(&app_handle);
    Ok(())
}

fn preset_file_display_name(file_path: &str) -> String {
    #[cfg(target_os = "android")]
    {
        if is_android_content_uri(file_path) {
            return resolve_android_content_uri_name(file_path)
                .unwrap_or_else(|_| file_path.to_string());
        }
    }

    Path::new(file_path)
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| file_path.to_string())
}

fn collect_top_level_preset_names(items: &[PresetItem]) -> HashSet<String> {
    items
        .iter()
        .map(|item| match item {
            PresetItem::Preset(p) => p.name.clone(),
            PresetItem::Folder(f) => f.name.clone(),
        })
        .collect()
}

fn read_preset_file_to_string(file_path: &str) -> Result<String, String> {
    #[cfg(target_os = "android")]
    {
        if is_android_content_uri(file_path) {
            let bytes = read_android_content_uri(file_path)?;
            return String::from_utf8(bytes)
                .map_err(|e| format!("Preset file is not valid UTF-8: {}", e));
        }
    }

    fs::read_to_string(file_path).map_err(|e| e.to_string())
}

fn parse_preset_file(file_path: &str) -> Result<(Vec<PresetItem>, Vec<String>), String> {
    let lower_path = preset_file_display_name(file_path).to_lowercase();
    let content = read_preset_file_to_string(file_path)
        .map_err(|e| format!("Failed to read preset file: {}", e))?;

    let is_legacy = if lower_path.ends_with(".xmp") || lower_path.ends_with(".lrtemplate") {
        true
    } else if lower_path.ends_with(".rrpreset") {
        false
    } else {
        !content.trim_start().starts_with('{')
    };

    if !is_legacy {
        let preset_file: PresetFile = serde_json::from_str(&content)
            .map_err(|e| format!("Failed to parse preset file: {}", e))?;
        return Ok((preset_file.presets, Vec::new()));
    }

    let mut not_imported = Vec::new();
    let xmp_content = if lower_path.ends_with(".lrtemplate") {
        if let Some(caps) = regex!(r#"(?s)s.xmp = "(.*)""#).captures(&content) {
            caps.get(1)
                .map(|m| m.as_str().replace(r#"\""#, r#"""#))
                .unwrap_or(content)
        } else {
            let converted = lrtemplate::lrtemplate_to_xmp(&content)?;
            not_imported = converted.unsupported;
            converted.xmp
        }
    } else {
        content
    };

    let mut converted_preset = preset_converter::convert_xmp_to_preset(&xmp_content)?;
    if let Some(reason) = crate::library::preset_xmp::unavailable_reason(&xmp_content)? {
        converted_preset.unavailable_reason = Some(reason);
    }
    let exact = crate::library::preset_xmp::exact_adjustments(&xmp_content)?;
    let is_exact = exact.is_some();
    if let Some(exact) = exact {
        converted_preset.adjustments = exact;
    }
    for item in
        preset_converter::lightroom_settings_not_transferred(&xmp_content, &converted_preset)
    {
        if !not_imported.iter().any(|existing| existing == item) {
            not_imported.push(item.to_string());
        }
    }
    if is_exact {
        not_imported.clear();
    }
    if !not_imported.is_empty() && converted_preset.unavailable_reason.is_none() {
        converted_preset.unavailable_reason = Some(format!(
            "Settings not supported: {}",
            not_imported.join(", ")
        ));
    }
    let mut warnings = if not_imported.is_empty() {
        Vec::new()
    } else {
        vec![format!(
            "Settings not imported: {}",
            not_imported.join(", ")
        )]
    };
    if !is_exact {
        warnings.extend(crate::integrations::lightroom_report::warning_lines(
            &crate::integrations::lightroom_report::settings_report(
                &xmp_content,
                &converted_preset,
            ),
        ));
    }
    let item = if let Some(name) = crate::library::preset_xmp::group_name(&xmp_content) {
        PresetItem::Folder(PresetFolder {
            id: format!("xmp-group:{name}"),
            name,
            children: vec![converted_preset],
        })
    } else {
        PresetItem::Preset(converted_preset)
    };
    Ok((vec![item], warnings))
}

fn merge_imported_items(
    target: &mut Vec<PresetItem>,
    taken_names: &mut HashSet<String>,
    imported: Vec<PresetItem>,
) {
    for mut imported_item in imported {
        if let PresetItem::Folder(incoming) = &mut imported_item
            && incoming.id.starts_with("xmp-group:")
            && let Some(PresetItem::Folder(existing)) = target
                .iter_mut()
                .find(|item| matches!(item, PresetItem::Folder(f) if f.name == incoming.name))
        {
            let mut names: HashSet<String> =
                existing.children.iter().map(|p| p.name.clone()).collect();
            for mut preset in incoming.children.drain(..) {
                preset.id = Uuid::new_v4().to_string();
                let name = preset.name.clone();
                let mut suffix = 1;
                while names.contains(&preset.name) {
                    preset.name = format!("{name} ({suffix})");
                    suffix += 1;
                }
                names.insert(preset.name.clone());
                existing.children.push(preset);
            }
            continue;
        }
        let original_name = match &mut imported_item {
            PresetItem::Preset(p) => {
                p.id = Uuid::new_v4().to_string();
                p.name.clone()
            }
            PresetItem::Folder(f) => {
                f.id = Uuid::new_v4().to_string();
                for child in &mut f.children {
                    child.id = Uuid::new_v4().to_string();
                }
                f.name.clone()
            }
        };

        let mut new_name = original_name.clone();
        let mut counter = 1;
        while taken_names.contains(&new_name) {
            new_name = format!("{} ({})", original_name, counter);
            counter += 1;
        }

        match &mut imported_item {
            PresetItem::Preset(p) => p.name = new_name.clone(),
            PresetItem::Folder(f) => f.name = new_name.clone(),
        }

        taken_names.insert(new_name);
        target.push(imported_item);
    }
}

fn import_preset_file_into_library(
    file_path: &str,
    app_handle: AppHandle,
) -> Result<Vec<PresetItem>, String> {
    let (imported, warnings) = parse_preset_file(file_path)?;
    for warning in warnings {
        log::warn!("{}: {}", preset_file_display_name(file_path), warning);
    }

    let mut current_presets = load_presets(app_handle.clone())?;
    let mut taken_names = collect_top_level_preset_names(&current_presets);
    merge_imported_items(&mut current_presets, &mut taken_names, imported);

    save_presets(current_presets.clone(), app_handle)?;
    Ok(current_presets)
}

#[tauri::command]
pub fn handle_import_presets_from_file(
    file_path: String,
    app_handle: AppHandle,
) -> Result<Vec<PresetItem>, String> {
    import_preset_file_into_library(&file_path, app_handle)
}

#[tauri::command]
pub fn handle_import_legacy_presets_from_file(
    file_path: String,
    app_handle: AppHandle,
) -> Result<Vec<PresetItem>, String> {
    import_preset_file_into_library(&file_path, app_handle)
}

#[tauri::command]
pub fn handle_import_presets_from_files(
    file_paths: Vec<String>,
    app_handle: AppHandle,
) -> Result<PresetImportResult, String> {
    let mut current_presets = load_presets(app_handle.clone())?;
    let mut taken_names = collect_top_level_preset_names(&current_presets);

    let mut failures: Vec<PresetImportFailure> = Vec::new();
    let mut warnings: Vec<PresetImportWarning> = Vec::new();
    let mut library_changed = false;

    for file_path in &file_paths {
        match parse_preset_file(file_path) {
            Ok((imported, file_warnings)) => {
                warnings.extend(
                    file_warnings
                        .into_iter()
                        .map(|message| PresetImportWarning {
                            file_name: preset_file_display_name(file_path),
                            message,
                        }),
                );
                library_changed |= !imported.is_empty();
                merge_imported_items(&mut current_presets, &mut taken_names, imported);
            }
            Err(error) => failures.push(PresetImportFailure {
                file_name: preset_file_display_name(file_path),
                error,
            }),
        }
    }

    if library_changed {
        save_presets(current_presets.clone(), app_handle)?;
    }

    Ok(PresetImportResult {
        presets: current_presets,
        failures,
        warnings,
    })
}

#[tauri::command]
pub fn handle_export_presets_to_file(
    presets_to_export: Vec<PresetItem>,
    file_path: String,
) -> Result<(), String> {
    ensure_card_writable(Path::new(&file_path))?;
    let preset_file = ExportPresetFile {
        creator: "Anonymous",
        presets: &presets_to_export,
    };

    let json_string = serde_json::to_string_pretty(&preset_file)
        .map_err(|e| format!("Failed to serialize presets: {}", e))?;
    fs::write(file_path, json_string).map_err(|e| format!("Failed to write preset file: {}", e))
}

#[tauri::command]
pub fn export_lightroom_preset(preset: Preset, file_path: String) -> Result<Vec<String>, String> {
    ensure_card_writable(Path::new(&file_path))?;
    let (xml, unsupported) = crate::library::preset_xmp::serialize(&preset)?;
    fs::write(file_path, xml).map_err(|e| e.to_string())?;
    Ok(unsupported)
}

#[tauri::command]
pub fn save_community_preset(
    name: String,
    adjustments: Value,
    app_handle: AppHandle,
    include_masks: Option<bool>,
    include_crop_transform: Option<bool>,
    preset_type: Option<String>,
) -> Result<(), String> {
    let mut current_presets = load_presets(app_handle.clone())?;

    let community_folder_name = "Community";
    let community_folder_id = match current_presets.iter_mut().find(|item| {
        if let PresetItem::Folder(f) = item {
            f.name == community_folder_name
        } else {
            false
        }
    }) {
        Some(PresetItem::Folder(folder)) => folder.id.clone(),
        _ => {
            let new_folder_id = Uuid::new_v4().to_string();
            let new_folder = PresetItem::Folder(PresetFolder {
                id: new_folder_id.clone(),
                name: community_folder_name.to_string(),
                children: Vec::new(),
            });
            current_presets.insert(0, new_folder);
            new_folder_id
        }
    };

    let new_preset = Preset {
        id: Uuid::new_v4().to_string(),
        name,
        description: None,
        adjustments,
        include_masks,
        include_crop_transform,
        preset_type: preset_type.or(Some("style".to_string())),
        curve_preset: None,
        favorite: None,
        camera_model_restriction: None,
        unavailable_reason: None,
    };

    if let Some(PresetItem::Folder(folder)) = current_presets.iter_mut().find(|item| {
        if let PresetItem::Folder(f) = item {
            f.id == community_folder_id
        } else {
            false
        }
    }) {
        folder.children.retain(|p| p.name != new_preset.name);
        folder.children.push(new_preset);
    }

    save_presets(current_presets, app_handle)
}

#[cfg(test)]
mod xmp_preset_browser_tests {
    use super::*;

    #[test]
    fn xmp_groups_merge_and_keep_profile_compatibility() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preset.xmp");
        fs::write(&path, r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/" crs:Exposure2012="1" crs:CameraModelRestriction="Sony" crs:CameraProfile="Adobe Standard"><crs:Group><rdf:Alt><rdf:li>Color &amp; Tone</rdf:li></rdf:Alt></crs:Group><crs:Name><rdf:Alt><rdf:li>Warm</rdf:li></rdf:Alt></crs:Name></rdf:Description></rdf:RDF></x:xmpmeta>"#).unwrap();
        let (items, _) = parse_preset_file(path.to_str().unwrap()).unwrap();
        let mut library = Vec::new();
        let mut names = HashSet::new();
        merge_imported_items(&mut library, &mut names, items.clone());
        merge_imported_items(&mut library, &mut names, items);
        assert_eq!(library.len(), 1);
        let PresetItem::Folder(group) = &library[0] else {
            panic!("missing group")
        };
        assert_eq!(group.name, "Color & Tone");
        assert_eq!(group.children.len(), 2);
        assert_ne!(group.children[0].id, group.children[1].id);
        assert_eq!(group.children[1].name, "Warm (1)");
        assert_eq!(
            group.children[0].camera_model_restriction.as_deref(),
            Some("Sony")
        );
        assert!(
            group.children[0]
                .unavailable_reason
                .as_ref()
                .unwrap()
                .contains("Adobe Standard")
        );
    }

    #[test]
    fn presets_show_individual_ignored_fields_and_approximations() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preset.xmp");
        fs::write(&path, r#"<root crs:Sharpness="0" crs:SharpenRadius="1"/>"#).unwrap();
        let (_, warnings) = parse_preset_file(path.to_str().unwrap()).unwrap();
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("SharpenRadius: ignored") && w.contains("radius/detail"))
        );
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("Sharpness: approximated") && w.contains("0-150"))
        );
    }

    #[test]
    fn own_xmp_export_reimports_exact_sparse_adjustments_and_applicability() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preset.xmp");
        let mut preset = preset_converter::convert_xmp_to_preset(
            r#"<rdf:Description crs:Exposure2012="1.25"/>"#,
        )
        .unwrap();
        preset.adjustments = serde_json::json!({"exposure":1.25,"brightness":8,"cameraExposureCompensation":true,"hsl":{"reds":{"hue":17}}});
        preset.camera_model_restriction = Some("Sony & Fujifilm".into());
        preset.unavailable_reason = Some("Requires camera profile: Adobe Standard".into());
        let (xml, missing) = crate::library::preset_xmp::serialize(&preset).unwrap();
        assert!(missing.contains(&"brightness".to_string()));
        assert!(xml.contains("crs:CameraModelRestriction=\"Sony &amp; Fujifilm\""));
        assert!(xml.contains("crs:CameraProfile=\"Adobe Standard\""));
        fs::write(&path, xml).unwrap();
        let (items, warnings) = parse_preset_file(path.to_str().unwrap()).unwrap();
        let PresetItem::Folder(group) = &items[0] else {
            panic!("missing group")
        };
        assert_eq!(group.children[0].adjustments, preset.adjustments);
        assert_eq!(
            group.children[0].camera_model_restriction,
            preset.camera_model_restriction
        );
        assert_eq!(
            group.children[0].unavailable_reason,
            preset.unavailable_reason
        );
        assert!(warnings.is_empty());
        preset.unavailable_reason = Some("Settings not supported: proprietary look".into());
        let (xml, missing) = crate::library::preset_xmp::serialize(&preset).unwrap();
        assert!(missing.contains(&"unavailableReason".to_string()));
        fs::write(&path, xml).unwrap();
        let (items, _) = parse_preset_file(path.to_str().unwrap()).unwrap();
        let PresetItem::Folder(group) = &items[0] else {
            panic!("missing group")
        };
        assert_eq!(
            group.children[0].unavailable_reason,
            preset.unavailable_reason
        );
        assert_eq!(
            group.children[0].camera_model_restriction,
            preset.camera_model_restriction
        );
    }
}

#[cfg(test)]
mod stock_folder_upgrade_tests {
    use super::*;

    // Sanitized older-converter values, not an export of a user's library.
    const OLDER: &[u8] =
        include_bytes!("../../../rapidroom/validation/fixtures/presets-stock-older.json");

    fn upgraded_library(path: &Path) {
        fs::write(path, OLDER).unwrap();
        fs::write(path.with_file_name(".rapidroom-styles-v1"), "1\n").unwrap();
        fs::write(
            path.with_file_name(".rapidroom-styles-replacement-v1"),
            "1\n",
        )
        .unwrap();
    }

    #[test]
    fn saving_backs_up_a_preset_library_that_no_longer_parses() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("presets.json");
        let original = br#"[{"preset":{"id":1}}]"#;
        fs::write(&path, original).unwrap();

        save_presets_at(&path, &[]).unwrap();

        let backups: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("presets.json.bak-")
            })
            .collect();
        assert_eq!(backups.len(), 1);
        assert_eq!(fs::read(&backups[0]).unwrap(), original);
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(&path).unwrap()).unwrap(),
            serde_json::json!([])
        );
    }

    #[test]
    fn older_library_upgrade_backs_up_exact_bytes_and_keeps_user_items_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("presets.json");
        upgraded_library(&path);
        let first_backup = path.with_file_name(format!(
            "presets.json.bak-{}",
            Utc::now().format("%Y-%m-%d")
        ));
        fs::write(&first_backup, b"earlier backup").unwrap();
        let older: Vec<Value> = serde_json::from_slice(OLDER).unwrap();
        load_presets_at(&path).unwrap();
        let expected = &older[3..];
        let actual: Vec<Value> = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(
            actual, expected,
            "mixed/moved/renamed/user items and unknown fields survive"
        );
        assert_eq!(fs::read(&first_backup).unwrap(), b"earlier backup");
        let backups: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|p| p.unwrap().path())
            .filter(|p| {
                p.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("presets.json.bak-")
            })
            .collect();
        assert_eq!(backups.len(), 2);
        assert!(backups.iter().any(|p| fs::read(p).unwrap() == OLDER));
        assert!(
            path.with_file_name(".rapidroom-styles-replacement-v2")
                .is_file()
        );
        let migrated = fs::read(&path).unwrap();
        load_presets_at(&path).unwrap();
        assert_eq!(fs::read(&path).unwrap(), migrated);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 6);
        fs::remove_file(&path).unwrap();
        assert!(
            load_presets_at(&path).unwrap().is_empty(),
            "deleted Styles stay deleted"
        );
    }

    #[test]
    fn first_upgrade_keeps_mixed_items_and_seeds_only_twenty_colour_styles() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("presets.json");
        fs::write(&path, OLDER).unwrap();
        let loaded = load_presets_at(&path).unwrap();
        let older: Vec<Value> = serde_json::from_slice(OLDER).unwrap();
        let saved: Vec<Value> = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        // The fixture's renamed Style has a deliberately older ID, so the
        // complete current pack is seeded ahead of the five retained items.
        assert_eq!(loaded.len(), 25);
        assert_eq!(&saved[20..], &older[3..]);
        assert!(saved[..20].iter().all(|item| item.get("preset").is_some()));
        assert!(loaded[..20].iter().all(|item| match item {
            PresetItem::Preset(p) => p.adjustments.get("monochrome") != Some(&Value::Bool(true)),
            _ => false,
        }));
    }

    #[test]
    fn user_uuid_named_cool_keeps_the_whole_original_color_folder() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("presets.json");
        upgraded_library(&path);
        let mut older: Vec<Value> = serde_json::from_slice(OLDER).unwrap();
        // Same ID shape and name as the GUI's addPreset("Cool", stockColor).
        older[1]["folder"]["children"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "id": "8f9ab237-4a89-49a2-9baa-c84c482f65c3", "name": "Cool",
                "adjustments": {"contrast": 42}, "favorite": true
            }));
        let bytes = serde_json::to_vec_pretty(&older).unwrap();
        fs::write(&path, &bytes).unwrap();
        load_presets_at(&path).unwrap();
        let saved: Vec<Value> = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let mut expected = vec![older[1].clone()];
        expected.extend_from_slice(&older[3..]);
        assert_eq!(
            saved, expected,
            "same-name user preset and all stock siblings survive"
        );
        assert!(
            fs::read_dir(dir.path())
                .unwrap()
                .map(|p| p.unwrap().path())
                .filter(|p| p
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("presets.json.bak-"))
                .any(|p| fs::read(p).unwrap() == bytes)
        );
    }

    #[test]
    fn stock_moved_between_original_groups_is_retained() {
        let mut library: Vec<Value> = serde_json::from_slice(OLDER).unwrap();
        library[2]["folder"]["children"][0]["id"] =
            Value::String("rapidroom-starter:Curve/Lighten.xmp".into());
        library[2]["folder"]["children"][0]["name"] = Value::String("Light".into());
        let moved = library[2].clone();
        crate::library::starter_presets::retire_legacy_stock_folders(&mut library).unwrap();
        assert!(library.contains(&moved));
    }

    #[test]
    fn malformed_library_is_neither_backed_up_nor_marked_complete() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("presets.json");
        fs::write(&path, b"[broken").unwrap();
        assert!(load_presets_at(&path).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"[broken");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn failed_backup_leaves_library_and_markers_unchanged() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("presets.json");
        upgraded_library(&path);
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o500)).unwrap();
        let result = load_presets_at(&path);
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
        assert!(result.is_err());
        assert_eq!(fs::read(&path).unwrap(), OLDER);
        assert!(
            !path
                .with_file_name(".rapidroom-styles-replacement-v2")
                .exists()
        );
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 3);
    }
}

#[cfg(test)]
#[path = "curve_preset_serde_tests.rs"]
mod curve_preset_serde_tests;
