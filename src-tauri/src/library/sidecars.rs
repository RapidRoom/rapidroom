use crate::adjustments::auto_adjust::{
    AutoAdjustMode, auto_results_to_json, perform_auto_analysis,
};
use crate::app::settings::{AppSettings, load_settings};
use crate::app::state::AppState;
use crate::decode::as_shot::as_shot;
use crate::decode::baseline_exposure::BaselineOptions;
use crate::decode::formats::is_supported_image_file;
use crate::decode::image_loader;
use crate::library::albums::add_to_album;
use crate::library::file_ops::{
    ensure_card_tree_writable, ensure_card_writable, ensure_card_writable_for_paths,
    is_card_read_only_path, read_file_mapped, write_file_atomically,
    write_file_atomically_unmerged,
};
use crate::library::preset_converter;
use crate::library::tagging::COLOR_TAG_PREFIX;
use crate::library::thumbnails::{
    add_to_thumbnail_queue, emit_thumbnail_cache_setup_error, emit_thumbnail_generated,
    generate_single_thumbnail_and_cache, has_ai_patches, increment_thumbnail_progress,
    resolve_thumbnail_cache_dir, stream_thumbnail_regeneration,
};
use crate::metadata::sidecar::{
    ImageFlag, ImageMetadata, apply_user_flag, apply_user_rating, lock_sidecar,
    update_applied_preset, update_sidecar_file as update_sidecar,
};
use crate::metadata::xmp::{
    extract_xmp_label, extract_xmp_rating, extract_xmp_tags, is_xmp_sidecar_path,
    merge_xmp_metadata_fields, resolve_xmp_path, sync_metadata_from_xmp, sync_metadata_to_xmp,
};
use crate::render::adjustment_utils::{default_adjustments, effective_baseline_exposure};
use crate::render::gpu::context::get_or_init_gpu_context;
use image::DynamicImage;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::{fs, thread};
use tauri::{AppHandle, Emitter, Manager};
use uuid::Uuid;
use walkdir::WalkDir;

#[derive(Debug)]
struct ImportedXmpSidecar {
    sidecar_path: PathBuf,
    metadata: ImageMetadata,
    not_transferred: Vec<&'static str>,
    adjustments_applied: bool,
    metadata_applied: bool,
    already_applied: bool,
    draft_preserved: bool,
    settings_report: crate::integrations::lightroom_report::Report,
    unchanged: bool,
    brush_table_refusals: Vec<crate::integrations::lightroom_masks::BrushTableRefusal>,
    mask_failures: Vec<crate::integrations::lightroom_masks::MaskFailure>,
    /// The sidecar already had an Auto parameter object, and this import put
    /// that object back. A later EXIF hydrate must not rebuild it.
    kept_stored_auto_profile: bool,
}

const NO_SUPPORTED_XMP_CONTENT_ERROR: &str =
    "No supported Lightroom adjustments or metadata were found in the selected XMP file.";

#[derive(Serialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct XmpSidecarImportResult {
    pub matched: usize,
    pub imported: usize,
    pub unchanged: usize,
    pub skipped: usize,
    pub failed: usize,
    pub failures: Vec<String>,
    pub imported_paths: Vec<String>,
    pub adjustments_imported_paths: Vec<String>,
    pub already_applied_paths: Vec<String>,
    pub preserved_draft_paths: Vec<String>,
    pub unchanged_paths: Vec<String>,
    pub not_transferred: Vec<XmpNotTransferred>,
}

#[derive(Serialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct XmpNotTransferred {
    pub path: String,
    pub items: Vec<&'static str>,
    pub settings_report: crate::integrations::lightroom_report::Report,
    pub brush_table_refusals: Vec<crate::integrations::lightroom_masks::BrushTableRefusal>,
    pub mask_failures: Vec<crate::integrations::lightroom_masks::MaskFailure>,
}

#[derive(Serialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct XmpImageImportResult {
    #[serde(flatten)]
    pub metadata: ImageMetadata,
    pub not_transferred: Vec<&'static str>,
    pub adjustments_applied: bool,
    pub already_applied: bool,
    pub draft_preserved: bool,
    pub settings_report: crate::integrations::lightroom_report::Report,
    pub unchanged: bool,
    pub brush_table_refusals: Vec<crate::integrations::lightroom_masks::BrushTableRefusal>,
    pub mask_failures: Vec<crate::integrations::lightroom_masks::MaskFailure>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XmpEditorDraft {
    path: String,
    adjustments: Value,
}

/// A virtual copy id in `IMG.ARW.<id>.rrdata`: six lowercase hex characters
/// from RapidRoom, or a full UUID from the Lightroom catalog importer.
pub fn is_virtual_copy_id(id: &str) -> bool {
    (id.len() == 6 && id.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')))
        || (id.len() == 36 && Uuid::parse_str(id).is_ok())
}

pub fn parse_sidecar_name(file_name: &str) -> Option<(&str, Option<&str>)> {
    let base = file_name.strip_suffix(".rrdata")?;
    if base.len() >= 7 && base.as_bytes()[base.len() - 7] == b'.' {
        let id = &base[base.len() - 6..];
        if id.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')) {
            return Some((&base[..base.len() - 7], Some(id)));
        }
    }
    Some((base, None))
}

pub fn parse_virtual_path(virtual_path: &str) -> (PathBuf, PathBuf) {
    let (source_path_str, copy_id) = if let Some((base, id)) = virtual_path.rsplit_once("?vc=") {
        (base.to_string(), Some(id.to_string()))
    } else {
        (virtual_path.to_string(), None)
    };

    let source_path = PathBuf::from(source_path_str);

    let sidecar_filename = if let Some(id) = copy_id {
        format!(
            "{}.{}.rrdata",
            source_path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy(),
            id
        )
    } else {
        format!(
            "{}.rrdata",
            source_path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
        )
    };

    let sidecar_path = source_path.with_file_name(sidecar_filename);
    (source_path, sidecar_path)
}

pub fn resolve_lens_params_in_adjustments(
    adjustments: &mut Value,
    exif_data: &Option<HashMap<String, String>>,
    lens_db: Option<&crate::adjustments::lens_correction::LensDatabase>,
    _source_path: &Path,
) {
    if adjustments["lensCorrectionMode"] == "auto"
        && let (Some(db), Some(exif)) = (lens_db, exif_data)
        && let Some((maker, model)) =
            crate::adjustments::lens_correction::lens_identity_from_exif(db, exif)
    {
        adjustments["lensMaker"] = serde_json::json!(maker);
        adjustments["lensModel"] = serde_json::json!(model);
    }
}

#[tauri::command]
pub async fn save_metadata_and_update_thumbnail(
    path: String,
    adjustments: Value,
    app_handle: AppHandle,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        save_metadata_and_update_thumbnail_blocking(path, adjustments, app_handle)
    })
    .await
    .map_err(|error| error.to_string())?
}

fn save_metadata_and_update_thumbnail_blocking(
    path: String,
    adjustments: Value,
    app_handle: AppHandle,
) -> Result<(), String> {
    let state = app_handle.state::<AppState>();
    let (source_path, sidecar_path) = parse_virtual_path(&path);
    ensure_card_writable(&source_path)?;
    let lens_db = crate::adjustments::lens_correction::database();
    let source_id = crate::ai::jobs::source_id(&source_path);

    let settings = load_settings(app_handle.clone()).unwrap_or_else(|_| AppSettings {
        enable_xmp_sync: Some(false),
        ..Default::default()
    });
    let exif = crate::metadata::sidecar::load_sidecar_with_exif(&sidecar_path, &source_path).exif;
    let mut had_ai_work = false;
    let mut stripped_ai_results = false;
    let metadata = save_develop_metadata(&source_path, &sidecar_path, &settings, |current| {
        if current.exif.is_none() {
            current.exif = exif;
        }
        had_ai_work = crate::ai::jobs::needs_generation(&current.adjustments, &source_path);
        let mut final_adjustments = adjustments;
        stripped_ai_results = source_id.as_ref().is_some_and(|source_id| {
            crate::ai::jobs::reconcile_ai_results(
                &mut final_adjustments,
                &current.adjustments,
                source_id,
                true,
            )
        });
        resolve_lens_params_in_adjustments(
            &mut final_adjustments,
            &current.exif,
            lens_db,
            &source_path,
        );
        current.adjustments = final_adjustments;
    })?;

    if stripped_ai_results {
        crate::ai::jobs::enqueue(&app_handle, std::slice::from_ref(&path), true);
    } else if had_ai_work && !crate::ai::jobs::needs_generation(&metadata.adjustments, &source_path)
    {
        crate::ai::jobs::resolve(&app_handle, std::slice::from_ref(&path));
    }

    queue_import_thumbnail_refresh(path, app_handle.clone(), &state);
    Ok(())
}

fn queue_import_thumbnail_refresh(
    path: String,
    app_handle: AppHandle,
    state: &tauri::State<'_, AppState>,
) {
    let loaded_image_lock = state.original_image.lock().unwrap();
    let preloaded_image_option = if let Some(loaded_image) = loaded_image_lock.as_ref() {
        if loaded_image.path == path {
            Some(loaded_image.image.clone())
        } else {
            None
        }
    } else {
        None
    };
    drop(loaded_image_lock);

    let gpu_context = get_or_init_gpu_context(state, &app_handle).ok();
    let app_handle_clone = app_handle.clone();
    let path_clone = path.clone();

    add_to_thumbnail_queue(state, 1, &app_handle);

    thread::spawn(move || {
        let state = app_handle_clone.state::<AppState>();
        let settings = load_settings(app_handle_clone.clone()).unwrap_or_default();

        let thumb_cache_dir = match resolve_thumbnail_cache_dir(&app_handle_clone) {
            Ok(dir) => dir,
            Err(e) => {
                log::warn!(
                    "Unable to initialize thumbnail cache directory for '{}': {}",
                    path_clone,
                    e
                );
                emit_thumbnail_cache_setup_error(&app_handle_clone, &path_clone, &e);
                increment_thumbnail_progress(&state, &app_handle_clone);
                return;
            }
        };

        let result = generate_single_thumbnail_and_cache(
            &path_clone,
            &thumb_cache_dir,
            gpu_context.as_ref(),
            preloaded_image_option.as_deref(),
            true,
            &app_handle_clone,
            &settings,
        );

        if let Some((small_path, medium_path, rating, is_edited)) = result {
            emit_thumbnail_generated(
                &app_handle_clone,
                &path_clone,
                &small_path,
                &medium_path,
                rating,
                is_edited,
            );
        }

        increment_thumbnail_progress(&state, &app_handle_clone);
    });
}

fn find_matching_xmp_sidecar(path: &str) -> Option<PathBuf> {
    let (source_path, _) = parse_virtual_path(path);
    resolve_xmp_path(&source_path)
}

fn find_matching_xmp_sidecars_recursive(
    folder: &Path,
) -> (Vec<(PathBuf, PathBuf)>, usize, Vec<String>) {
    let mut matches = Vec::new();
    let mut skipped = 0;
    let mut failures = Vec::new();

    for entry in WalkDir::new(folder) {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                failures.push(format!("Failed to inspect folder entry: {}", error));
                continue;
            }
        };

        let path = entry.path();
        if !entry.file_type().is_file() || !is_supported_image_file(path) {
            continue;
        }

        if let Some(xmp_path) = resolve_xmp_path(path) {
            matches.push((path.to_path_buf(), xmp_path));
        } else {
            skipped += 1;
        }
    }

    matches.sort_by(|(left, _), (right, _)| left.cmp(right));
    (matches, skipped, failures)
}

pub(crate) fn read_sidecar_report_snapshot(path: &Path) -> Result<ImageMetadata, String> {
    const MAX_REPORT_SIDECAR_BYTES: usize = 16 * 1024 * 1024;
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = match options.open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(ImageMetadata::default());
        }
        Err(_) => return Err("Could not read native edits for the import report".into()),
    };
    let metadata = file
        .metadata()
        .map_err(|_| "Could not inspect native edits for the import report")?;
    if !metadata.is_file() || metadata.len() > MAX_REPORT_SIDECAR_BYTES as u64 {
        return Err("Import reports require a regular native sidecar of at most 16 MiB".into());
    }
    let mut bytes = Vec::new();
    file.take(MAX_REPORT_SIDECAR_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "Could not read native edits for the import report")?;
    if bytes.len() > MAX_REPORT_SIDECAR_BYTES {
        return Err("Native sidecar exceeds the import report size limit".into());
    }
    // Older or hand-written sidecars may lack the bookkeeping fields the editor
    // fills in when it next saves; reading them must not require a write.
    let mut value: Value = serde_json::from_slice(&bytes)
        .map_err(|_| "Could not parse native edits for the import report".to_string())?;
    if let Some(object) = value.as_object_mut() {
        object.entry("version").or_insert(serde_json::json!(1));
        object.entry("rating").or_insert(serde_json::json!(0));
    }
    serde_json::from_value(value)
        .map_err(|_| "Could not parse native edits for the import report".into())
}

fn merge_imported_adjustments(existing: &mut Value, imported: Value) {
    if let (Some(target), Some(source)) = (existing.as_object_mut(), imported.as_object()) {
        for (key, value) in source {
            if let Some(current) = target.get_mut(key) {
                merge_imported_adjustments(current, value.clone());
            } else {
                target.insert(key.clone(), value.clone());
            }
        }
    } else {
        *existing = imported;
    }
}

#[cfg(test)]
fn import_xmp_adjustments_to_sidecar(
    path: &str,
    xmp_path: &Path,
    lens_db: Option<&crate::adjustments::lens_correction::LensDatabase>,
) -> Result<ImportedXmpSidecar, String> {
    import_xmp_adjustments_to_sidecar_with_draft(
        path,
        xmp_path,
        lens_db,
        None,
        &AppSettings::default(),
    )
}

fn import_xmp_adjustments_to_sidecar_with_draft(
    path: &str,
    xmp_path: &Path,
    lens_db: Option<&crate::adjustments::lens_correction::LensDatabase>,
    pending_adjustments: Option<&Value>,
    settings: &AppSettings,
) -> Result<ImportedXmpSidecar, String> {
    if !is_xmp_sidecar_path(xmp_path) {
        return Err("Selected file is not an XMP sidecar.".to_string());
    }

    let (source_path, sidecar_path) = parse_virtual_path(path);
    ensure_card_writable(&source_path)?;
    let xmp_content = crate::metadata::xmp_dom::read(xmp_path)
        .map_err(|error| format!("Failed to read XMP file: {}", error))?;
    let (converted_preset, mask_summary) =
        preset_converter::convert_xmp_sidecar_to_preset_for_image_with_mask_report(
            &xmp_content,
            &source_path,
        )?;
    let already_applied = preset_converter::adobe_camera_raw_already_applied(&xmp_content)?;

    let has_supported_adjustments = converted_preset
        .adjustments
        .as_object()
        .is_some_and(|adjustments| !adjustments.is_empty());
    let has_supported_metadata = extract_xmp_rating(&xmp_content).is_some()
        || extract_xmp_label(&xmp_content).is_some()
        || !extract_xmp_tags(&xmp_content).is_empty();
    let settings_report =
        crate::integrations::lightroom_report::settings_report(&xmp_content, &converted_preset);
    let unchanged = !has_supported_adjustments && !has_supported_metadata;
    let not_transferred = preset_converter::lightroom_settings_not_transferred_with_mask_summary(
        &xmp_content,
        &converted_preset,
        &mask_summary,
    );
    if unchanged
        && !already_applied
        && settings_report.settings.is_empty()
        && not_transferred.is_empty()
        && mask_summary.brush_table_refusals.is_empty()
        && mask_summary.failures.is_empty()
    {
        return Err(NO_SUPPORTED_XMP_CONTENT_ERROR.to_string());
    }
    if unchanged {
        let metadata = read_sidecar_report_snapshot(&sidecar_path)?;
        return Ok(ImportedXmpSidecar {
            sidecar_path,
            metadata,
            not_transferred,
            brush_table_refusals: mask_summary.brush_table_refusals,
            mask_failures: mask_summary.failures,
            adjustments_applied: false,
            metadata_applied: false,
            already_applied,
            draft_preserved: false,
            settings_report,
            unchanged,
            kept_stored_auto_profile: false,
        });
    }
    let mut metadata = crate::metadata::sidecar::load_sidecar(&sidecar_path);
    if let Some(pending) = pending_adjustments {
        if !pending.is_object() {
            return Err("Pending editor adjustments must be an object".to_string());
        }
        metadata.adjustments = pending.clone();
    }
    let mut kept_stored_auto_profile = false;
    if has_supported_adjustments {
        // Captured before fresh defaults invent a profile. A later Auto import
        // must not replace coefficients that were already resolved.
        let stored_auto = stored_auto_profile(&metadata.adjustments);
        apply_fresh_raw_defaults(
            &mut metadata,
            &source_path,
            &sidecar_path,
            settings,
            lens_db,
        );
        let before = metadata.adjustments.clone();
        let imported = converted_preset.adjustments;
        merge_imported_adjustments(&mut metadata.adjustments, imported.clone());
        normalize_lens_policy_version(&before, &imported, &mut metadata.adjustments, 100.0);
        let imported_exposure_without_policy = imported.get("exposure").is_some()
            && imported.get("cameraExposureCompensation").is_none();
        if imported_exposure_without_policy
            && metadata
                .adjustments
                .get("cameraExposureCompensation")
                .and_then(Value::as_bool)
                == Some(true)
        {
            metadata.adjustments["cameraExposureCompensation"] = Value::Bool(false);
        }
        let imported_auto = imported["lensCorrectionMode"].as_str() == Some("auto");
        if imported_auto {
            if let Some(stored) = stored_auto {
                restore_stored_auto_profile(&mut metadata.adjustments, &stored);
                kept_stored_auto_profile = true;
            } else {
                // Fresh defaults may have stored a profile before the source
                // EXIF was the one this import should resolve against.
                clear_lens_identity(&mut metadata.adjustments);
                resolve_unresolved_auto_lens(&mut metadata, &source_path, &sidecar_path, lens_db);
            }
        } else {
            resolve_lens_params_in_adjustments(
                &mut metadata.adjustments,
                &metadata.exif,
                lens_db,
                &source_path,
            );
        }
    }
    let draft_preserved = !has_supported_adjustments && pending_adjustments.is_some();
    let preserved_adjustments =
        (!has_supported_adjustments).then(|| std::mem::take(&mut metadata.adjustments));
    merge_xmp_metadata_fields(&xmp_content, &mut metadata);
    if let Some(preserved) = preserved_adjustments {
        metadata.adjustments = preserved;
    }

    if has_supported_adjustments || has_supported_metadata || draft_preserved {
        let json_string =
            serde_json::to_string_pretty(&metadata).map_err(|error| error.to_string())?;
        write_file_atomically(&sidecar_path, json_string).map_err(|error| error.to_string())?;
    }

    Ok(ImportedXmpSidecar {
        sidecar_path,
        metadata,
        not_transferred,
        brush_table_refusals: mask_summary.brush_table_refusals,
        mask_failures: mask_summary.failures,
        adjustments_applied: has_supported_adjustments,
        metadata_applied: has_supported_metadata,
        already_applied,
        draft_preserved,
        settings_report,
        unchanged,
        kept_stored_auto_profile,
    })
}

fn hydrate_imported_xmp_exif(
    path: &str,
    imported: &mut ImportedXmpSidecar,
    lens_db: Option<&crate::adjustments::lens_correction::LensDatabase>,
) -> Result<(), String> {
    if !imported.adjustments_applied {
        return Ok(());
    }
    // Keep the single-photo import's existing EXIF/lens resolution without
    // invoking ordinary autosave, which would sync into the incoming XMP.
    let (source_path, _) = parse_virtual_path(path);
    let mut metadata =
        crate::metadata::sidecar::load_sidecar_with_exif(&imported.sidecar_path, &source_path);
    // Rebuilding a restored profile replaces saved coefficients with a fresh
    // database lookup. EXIF is still attached above.
    if !imported.kept_stored_auto_profile {
        resolve_lens_params_in_adjustments(
            &mut metadata.adjustments,
            &metadata.exif,
            lens_db,
            &source_path,
        );
    }
    let json = serde_json::to_string_pretty(&metadata).map_err(|error| error.to_string())?;
    write_file_atomically(&imported.sidecar_path, json).map_err(|error| error.to_string())?;
    imported.metadata = metadata;
    Ok(())
}

#[tauri::command]
pub fn import_xmp_adjustments_for_image(
    path: String,
    xmp_path: Option<String>,
    pending_adjustments: Option<Value>,
    app_handle: AppHandle,
    state: tauri::State<AppState>,
) -> Result<XmpImageImportResult, String> {
    ensure_card_writable_for_paths(&[&path])?;
    let xmp_path = xmp_path
        .map(PathBuf::from)
        .or_else(|| find_matching_xmp_sidecar(&path))
        .ok_or_else(|| "No matching XMP sidecar was found next to this image.".to_string())?;
    let settings = load_settings(app_handle.clone()).unwrap_or_default();
    let lens_db = crate::adjustments::lens_correction::database();
    let mut imported = import_xmp_adjustments_to_sidecar_with_draft(
        &path,
        &xmp_path,
        lens_db,
        pending_adjustments.as_ref(),
        &settings,
    )?;
    hydrate_imported_xmp_exif(&path, &mut imported, lens_db)?;
    let sidecar_path = imported.sidecar_path.clone();
    let not_transferred = imported.not_transferred;
    let brush_table_refusals = imported.brush_table_refusals;
    let mask_failures = imported.mask_failures;
    let adjustments_applied = imported.adjustments_applied;
    let already_applied = imported.already_applied;
    let settings_report = imported.settings_report;
    let unchanged = imported.unchanged;

    let draft_preserved = imported.draft_preserved;
    if adjustments_applied || imported.metadata_applied || draft_preserved {
        queue_import_thumbnail_refresh(path, app_handle.clone(), &state);
    }

    log::info!(
        "Imported XMP adjustments from {} to {}",
        xmp_path.display(),
        sidecar_path.display()
    );

    Ok(XmpImageImportResult {
        metadata: imported.metadata,
        not_transferred,
        brush_table_refusals,
        mask_failures,
        adjustments_applied,
        already_applied,
        draft_preserved,
        settings_report,
        unchanged,
    })
}

#[tauri::command]
pub async fn import_matching_xmp_sidecars_in_folder(
    folder_path: String,
    pending_draft: Option<XmpEditorDraft>,
    app_handle: AppHandle,
) -> Result<XmpSidecarImportResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let folder = PathBuf::from(&folder_path);
        if !folder.is_dir() {
            return Err(format!("Folder not found: {}", folder.display()));
        }
        ensure_card_tree_writable(&folder)?;

        let (matches, skipped, traversal_failures) = find_matching_xmp_sidecars_recursive(&folder);
        let total = matches.len();
        let settings = load_settings(app_handle.clone()).unwrap_or_default();
        let lens_db = crate::adjustments::lens_correction::database();

        let mut result = XmpSidecarImportResult {
            matched: total,
            imported: 0,
            unchanged: 0,
            skipped,
            failed: traversal_failures.len(),
            failures: traversal_failures,
            imported_paths: Vec::new(),
            adjustments_imported_paths: Vec::new(),
            already_applied_paths: Vec::new(),
            preserved_draft_paths: Vec::new(),
            unchanged_paths: Vec::new(),
            not_transferred: Vec::new(),
        };

        let emit_progress = |current: usize, result: &XmpSidecarImportResult| {
            let _ = app_handle.emit(
                "xmp-sidecar-import-progress",
                serde_json::json!({
                    "folderPath": folder_path,
                    "current": current,
                    "total": total,
                    "imported": result.imported,
                    "unchanged": result.unchanged,
                    "failed": result.failed,
                }),
            );
        };
        emit_progress(0, &result);

        for (index, (path, xmp_path)) in matches.into_iter().enumerate() {
            let path_string = path.to_string_lossy().to_string();
            let pending = pending_draft
                .as_ref()
                .filter(|draft| draft.path == path_string)
                .map(|draft| &draft.adjustments);
            match import_xmp_adjustments_to_sidecar_with_draft(
                &path_string,
                &xmp_path,
                lens_db,
                pending,
                &settings,
            ) {
                Ok(imported) => {
                    if imported.already_applied {
                        result.already_applied_paths.push(path_string.clone());
                    }
                    if imported.draft_preserved {
                        result.preserved_draft_paths.push(path_string.clone());
                        let state = app_handle.state::<AppState>();
                        queue_import_thumbnail_refresh(
                            path_string.clone(),
                            app_handle.clone(),
                            &state,
                        );
                    }
                    if !imported.adjustments_applied && !imported.metadata_applied {
                        result.unchanged += 1;
                        result.unchanged_paths.push(path_string.clone());
                    } else {
                        result.imported += 1;
                        result.imported_paths.push(path_string.clone());
                        if imported.adjustments_applied {
                            result
                                .adjustments_imported_paths
                                .push(path.to_string_lossy().to_string());
                        }
                    }
                    if !imported.not_transferred.is_empty()
                        || !imported.settings_report.settings.is_empty()
                        || !imported.mask_failures.is_empty()
                    {
                        result.not_transferred.push(XmpNotTransferred {
                            path: path_string.clone(),
                            items: imported.not_transferred,
                            brush_table_refusals: imported.brush_table_refusals,
                            mask_failures: imported.mask_failures,
                            settings_report: imported.settings_report,
                        });
                    }
                }
                Err(error) if error == NO_SUPPORTED_XMP_CONTENT_ERROR => {
                    result.unchanged += 1;
                    result.unchanged_paths.push(path_string);
                    log::debug!(
                        "Skipping unchanged Lightroom XMP sidecar for {}",
                        path.display()
                    );
                }
                Err(error) => {
                    result.failed += 1;
                    log::warn!(
                        "Failed to import Lightroom XMP sidecar {} for {}: {}",
                        xmp_path.display(),
                        path.display(),
                        error
                    );
                    result
                        .failures
                        .push(format!("{}: {}", path.display(), error));
                }
            }
            emit_progress(index + 1, &result);
        }

        if !result.imported_paths.is_empty() {
            let imported_paths = result.imported_paths.clone();
            let app_handle_clone = app_handle.clone();
            let state = app_handle.state::<AppState>();
            add_to_thumbnail_queue(&state, imported_paths.len(), &app_handle);

            thread::spawn(move || {
                let state = app_handle_clone.state::<AppState>();
                let settings = load_settings(app_handle_clone.clone()).unwrap_or_default();
                let thumbnail_cache_dir = match resolve_thumbnail_cache_dir(&app_handle_clone) {
                    Ok(directory) => directory,
                    Err(error) => {
                        log::warn!("Unable to initialize thumbnail cache directory: {}", error);
                        for path in &imported_paths {
                            emit_thumbnail_cache_setup_error(&app_handle_clone, path, &error);
                            increment_thumbnail_progress(&state, &app_handle_clone);
                        }
                        return;
                    }
                };
                let gpu_context = get_or_init_gpu_context(&state, &app_handle_clone).ok();

                imported_paths.par_iter().for_each(|path| {
                    let generated = generate_single_thumbnail_and_cache(
                        path,
                        &thumbnail_cache_dir,
                        gpu_context.as_ref(),
                        None,
                        true,
                        &app_handle_clone,
                        &settings,
                    );

                    if let Some((small_path, medium_path, rating, is_edited)) = generated {
                        emit_thumbnail_generated(
                            &app_handle_clone,
                            path,
                            &small_path,
                            &medium_path,
                            rating,
                            is_edited,
                        );
                    }

                    increment_thumbnail_progress(&state, &app_handle_clone);
                });
            });
        }

        Ok(result)
    })
    .await
    .unwrap_or_else(|error| Err(format!("Task failed: {}", error)))
}

#[tauri::command]
pub async fn apply_adjustments_to_paths(
    paths: Vec<String>,
    adjustments: Value,
    app_handle: AppHandle,
) -> Result<(), String> {
    ensure_card_writable_for_paths(&paths)?;
    let state = app_handle.state::<AppState>();
    add_to_thumbnail_queue(&state, paths.len(), &app_handle);

    let regenerates_ai = crate::ai::jobs::has_ai_results(&adjustments);
    if regenerates_ai {
        crate::ai::jobs::reserve(&paths);
    }

    tauri::async_runtime::spawn_blocking(move || {
        let settings = load_settings(app_handle.clone()).unwrap_or_default();
        let enable_xmp_sync = settings.enable_xmp_sync.unwrap_or(false);
        let create_xmp_if_missing = settings.create_xmp_if_missing.unwrap_or(false);

        let lens_db = crate::adjustments::lens_correction::database();

        let ai_work = std::sync::Mutex::new(Vec::new());
        let thumbnails = stream_thumbnail_regeneration(&app_handle, &settings);
        paths
            .par_iter()
            .for_each_with(thumbnails, |thumbnails, path| {
                let (source_path, sidecar_path) = parse_virtual_path(path);

                let mut existing_metadata =
                    load_sidecar_with_raw_defaults(&sidecar_path, &source_path, &settings, lens_db);
                if existing_metadata.exif.is_none() {
                    existing_metadata.exif = crate::metadata::sidecar::load_sidecar_with_exif(
                        &sidecar_path,
                        &source_path,
                    )
                    .exif;
                }

                let mut new_adjustments = existing_metadata.adjustments;
                if new_adjustments.is_null() {
                    new_adjustments = default_adjustments(&source_path);
                }
                let before = new_adjustments.clone();

                // AI results pasted from another photo are dropped and regenerated for this one
                // by the AI job tracker (upstream).
                let mut pasted = adjustments.clone();
                let source_id = regenerates_ai
                    .then(|| crate::ai::jobs::source_id(&source_path))
                    .flatten();
                if let Some(source_id) = &source_id {
                    crate::ai::jobs::reconcile_ai_results(&mut pasted, &before, source_id, false);
                }

                if let (Some(new_map), Some(pasted_map)) =
                    (new_adjustments.as_object_mut(), pasted.as_object())
                {
                    // A pasted lens is a new choice of lens, so its values are
                    // resolved afresh instead of keeping the old evaluation.
                    if (pasted_map.contains_key("lensMaker")
                        || pasted_map.contains_key("lensModel"))
                        && !pasted_map.contains_key("lensDistortionParams")
                    {
                        new_map.remove("lensDistortionParams");
                    }
                    for (k, v) in pasted_map {
                        new_map.insert(k.clone(), v.clone());
                    }
                }

                normalize_lens_policy_version(&before, &adjustments, &mut new_adjustments, 100.0);
                resolve_lens_params_in_adjustments(
                    &mut new_adjustments,
                    &existing_metadata.exif,
                    lens_db,
                    &source_path,
                );

                if let Some(source_id) = &source_id
                    && crate::ai::jobs::has_pending_jobs(&new_adjustments, path, source_id)
                {
                    ai_work.lock().unwrap().push(path.to_string());
                }

                existing_metadata.adjustments = new_adjustments;

                if let Ok(json_string) = serde_json::to_string_pretty(&existing_metadata) {
                    let _ = write_file_atomically(&sidecar_path, json_string);
                }

                if enable_xmp_sync {
                    let source_path = parse_virtual_path(path).0;
                    sync_metadata_to_xmp(
                        &source_path,
                        &sidecar_path,
                        &existing_metadata,
                        create_xmp_if_missing,
                    );
                }
                let _ = thumbnails.send(path.clone());
            });

        if regenerates_ai {
            crate::ai::jobs::enqueue(&app_handle, &ai_work.into_inner().unwrap(), false);
            crate::ai::jobs::release(&paths);
        }
    })
    .await
    .map_err(|e| format!("Task failed: {}", e))
}

#[tauri::command]
pub async fn reset_adjustments_for_paths(
    paths: Vec<String>,
    to_neutral: Option<bool>,
    app_handle: AppHandle,
) -> Result<(), String> {
    ensure_card_writable_for_paths(&paths)?;
    let to_neutral = to_neutral.unwrap_or(false);
    let state = app_handle.state::<AppState>();
    add_to_thumbnail_queue(&state, paths.len(), &app_handle);

    tauri::async_runtime::spawn_blocking(move || {
        let settings = load_settings(app_handle.clone()).unwrap_or_default();
        let enable_xmp_sync = settings.enable_xmp_sync.unwrap_or(false);
        let create_xmp_if_missing = settings.create_xmp_if_missing.unwrap_or(false);

        let lens_db = crate::adjustments::lens_correction::database();
        let thumbnails = stream_thumbnail_regeneration(&app_handle, &settings);
        paths
            .par_iter()
            .for_each_with(thumbnails, |thumbnails, path| {
                let (source_path, sidecar_path) = parse_virtual_path(path);

                let mut existing_metadata = crate::metadata::sidecar::load_sidecar(&sidecar_path);

                if to_neutral {
                    existing_metadata.adjustments =
                        crate::render::adjustment_utils::neutral_adjustments();
                } else {
                    existing_metadata.adjustments = default_adjustments(&source_path);
                    apply_default_raw_lens_policy(
                        &mut existing_metadata,
                        &source_path,
                        &sidecar_path,
                        &settings,
                        lens_db,
                    );
                }

                if let Ok(json_string) = serde_json::to_string_pretty(&existing_metadata) {
                    let _ = write_file_atomically(&sidecar_path, json_string);
                }
                // Reset is an explicit removal of Styles, including on unopened photos.
                let _ = update_applied_preset(&sidecar_path, serde_json::Value::Null);

                if enable_xmp_sync {
                    let source_path = parse_virtual_path(path).0;
                    sync_metadata_to_xmp(
                        &source_path,
                        &sidecar_path,
                        &existing_metadata,
                        create_xmp_if_missing,
                    );
                }
                let _ = thumbnails.send(path.clone());
            });
        crate::ai::jobs::resolve(&app_handle, &paths);
    });

    Ok(())
}

const RAM_PER_BATCH_DECODE_BYTES: u64 = 2 * 1024 * 1024 * 1024;

pub fn run_batch_workers<T: Send>(items: impl Iterator<Item = T> + Send, work: impl Fn(T) + Sync) {
    static WORKERS: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    let workers = *WORKERS.get_or_init(|| {
        let mut sys = sysinfo::System::new();
        sys.refresh_memory();
        let ram_limit = (sys.total_memory() / RAM_PER_BATCH_DECODE_BYTES).max(1) as usize;
        rayon::current_num_threads().min(ram_limit).max(1)
    });

    let items = std::sync::Mutex::new(items);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let next = items.lock().unwrap_or_else(|e| e.into_inner()).next();
                    match next {
                        Some(item) => work(item),
                        None => break,
                    }
                }
            });
        }
    });
}

#[tauri::command]
pub async fn apply_auto_lens_correction_to_paths(
    paths: Vec<String>,
    app_handle: tauri::AppHandle,
) -> Result<(), String> {
    ensure_card_writable_for_paths(&paths)?;
    let settings = load_settings(app_handle.clone()).unwrap_or_default();
    let enable_xmp_sync = settings.enable_xmp_sync.unwrap_or(false);
    let create_xmp_if_missing = settings.create_xmp_if_missing.unwrap_or(false);
    let lens_db = crate::adjustments::lens_correction::database();

    add_to_thumbnail_queue(&app_handle.state::<AppState>(), paths.len(), &app_handle);
    let thumbnails = stream_thumbnail_regeneration(&app_handle, &settings);
    tauri::async_runtime::spawn_blocking(move || {
        paths
            .par_iter()
            .for_each_with(thumbnails, |thumbnails, path| {
                let (source_path, sidecar_path) = parse_virtual_path(path);
                let mut existing_metadata =
                    crate::metadata::sidecar::load_sidecar_with_exif(&sidecar_path, &source_path);

                if existing_metadata.adjustments.is_null() {
                    existing_metadata.adjustments = default_adjustments(&source_path);
                }

                if let Some(obj) = existing_metadata.adjustments.as_object_mut() {
                    for (key, value) in
                        crate::adjustments::develop_defaults::auto_lens_correction_adjustments()
                    {
                        obj.insert(key.to_string(), value);
                    }
                    obj.insert(
                        "cameraLensCorrectionVersion".to_string(),
                        serde_json::json!(1),
                    );
                    obj.remove("lensDistortionParams");
                }

                resolve_lens_params_in_adjustments(
                    &mut existing_metadata.adjustments,
                    &existing_metadata.exif,
                    lens_db,
                    &source_path,
                );

                if let Ok(json_string) = serde_json::to_string_pretty(&existing_metadata) {
                    let _ = write_file_atomically(&sidecar_path, json_string);
                }

                if enable_xmp_sync {
                    sync_metadata_to_xmp(
                        &source_path,
                        &sidecar_path,
                        &existing_metadata,
                        create_xmp_if_missing,
                    );
                }
                let _ = thumbnails.send(path.clone());
            });
    })
    .await
    .map_err(|e| e.to_string())?;

    Ok(())
}

const FULL_DECODE_WORKER_THREADS: usize = 2;

fn read_analysis_sidecar(path: &Path) -> Result<Value, String> {
    let value = match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| e.to_string())?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            serde_json::to_value(ImageMetadata::default()).map_err(|e| e.to_string())?
        }
        Err(error) => return Err(error.to_string()),
    };
    if !value.is_object() {
        return Err("Invalid photo metadata".into());
    }
    Ok(value)
}

fn snapshot_analysis_sidecar(path: &Path) -> Result<Value, String> {
    let _guard = lock_sidecar(path).map_err(|e| e.to_string())?;
    read_analysis_sidecar(path)
}

fn publish_analyzed_adjustments(
    sidecar: &Path,
    source: &Path,
    source_hash: blake3::Hash,
    snapshot: &Value,
    analyzed: ImageMetadata,
) -> Result<ImageMetadata, String> {
    let _guard = lock_sidecar(sidecar).map_err(|e| e.to_string())?;
    let mut latest = read_analysis_sidecar(sidecar)?;
    // Analysis runs without either lock. Recheck its inputs before publishing,
    // and change only adjustments in the latest document, never a stale copy.
    if ["adjustments", "exif", "denoise"]
        .iter()
        .any(|key| latest.get(*key) != snapshot.get(*key))
    {
        return Err("Skipped analysis because the photo recipe changed".into());
    }
    let mut file = fs::File::open(source).map_err(|e| e.to_string())?;
    let mut hasher = blake3::Hasher::new();
    let mut buffer = [0; 128 * 1024];
    loop {
        let count = file.read(&mut buffer).map_err(|e| e.to_string())?;
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
    }
    if hasher.finalize() != source_hash {
        return Err("Skipped analysis because the source image changed".into());
    }
    latest["adjustments"] = analyzed.adjustments;
    if latest.get("exif").is_none_or(Value::is_null)
        && let Some(exif) = analyzed.exif
    {
        latest["exif"] = serde_json::to_value(exif).map_err(|e| e.to_string())?;
    }
    let metadata = serde_json::from_value(latest.clone()).map_err(|e| e.to_string())?;
    let bytes = serde_json::to_vec_pretty(&latest).map_err(|e| e.to_string())?;
    write_file_atomically_unmerged(sidecar, bytes).map_err(|e| e.to_string())?;
    Ok(metadata)
}

async fn update_sidecars_from_images(
    paths: Vec<String>,
    app_handle: AppHandle,
    operation: &'static str,
    fast_decode: bool,
    update: impl Fn(&DynamicImage, &str, &AppSettings, &mut Value) + Send + Sync + 'static,
) -> Result<(), String> {
    ensure_card_writable_for_paths(&paths)?;
    let state = app_handle.state::<AppState>();
    add_to_thumbnail_queue(&state, paths.len(), &app_handle);

    tauri::async_runtime::spawn_blocking(move || {
        let settings = load_settings(app_handle.clone()).unwrap_or_default();
        let enable_xmp_sync = settings.enable_xmp_sync.unwrap_or(false);
        let create_xmp_if_missing = settings.create_xmp_if_missing.unwrap_or(false);

        let state = app_handle.state::<AppState>();
        let lens_db = crate::adjustments::lens_correction::database();
        let thumb_cache_dir = match resolve_thumbnail_cache_dir(&app_handle) {
            Ok(dir) => dir,
            Err(e) => {
                log::warn!("Unable to initialize thumbnail cache directory: {}", e);
                for path in &paths {
                    emit_thumbnail_cache_setup_error(&app_handle, path, &e);
                }
                for _ in 0..paths.len() {
                    increment_thumbnail_progress(&state, &app_handle);
                }
                return;
            }
        };

        let gpu_context = get_or_init_gpu_context(&state, &app_handle).ok();

        let process = |path: &String| {
            let loaded_image: Option<DynamicImage> =
                (|| -> Result<Option<DynamicImage>, String> {
                    let (source_path, sidecar_path) = parse_virtual_path(path);
                    let source_path_str = source_path.to_string_lossy().to_string();

                    let snapshot = snapshot_analysis_sidecar(&sidecar_path)?;
                    let file_bytes = fs::read(&source_path).map_err(|e| e.to_string())?;
                    let source_hash = blake3::hash(&file_bytes);
                    let image = image_loader::load_base_image_from_bytes(
                        &file_bytes,
                        &source_path_str,
                        fast_decode,
                        &settings,
                        None,
                    )
                    .map_err(|e| e.to_string())?;

                    let mut existing_metadata: ImageMetadata =
                        serde_json::from_value(snapshot.clone()).map_err(|e| e.to_string())?;

                    if existing_metadata.adjustments.is_null() {
                        existing_metadata.adjustments = default_adjustments(&source_path);
                        crate::decode::raw_processing::apply_camera_crop_default_from_path(
                            &mut existing_metadata.adjustments,
                            &source_path,
                        );
                        apply_default_raw_lens_policy(
                            &mut existing_metadata,
                            &source_path,
                            &sidecar_path,
                            &settings,
                            lens_db,
                        );
                    }

                    update(
                        &image,
                        &source_path_str,
                        &settings,
                        &mut existing_metadata.adjustments,
                    );

                    let existing_metadata = publish_analyzed_adjustments(
                        &sidecar_path,
                        &source_path,
                        source_hash,
                        &snapshot,
                        existing_metadata,
                    )?;

                    if enable_xmp_sync {
                        sync_metadata_to_xmp(
                            &source_path,
                            &sidecar_path,
                            &existing_metadata,
                            create_xmp_if_missing,
                        );
                    }
                    // A fast analysis base cannot stand in for native repair coordinates,
                    // which require a fresh full-resolution base for the thumbnail.
                    Ok(
                        (!fast_decode || !has_ai_patches(&existing_metadata.adjustments))
                            .then_some(image),
                    )
                })()
                .map_err(|e| eprintln!("Failed to apply {} to {}: {}", operation, path, e))
                .ok()
                .flatten();

            let result = generate_single_thumbnail_and_cache(
                path,
                &thumb_cache_dir,
                gpu_context.as_ref(),
                loaded_image.as_ref(),
                true,
                &app_handle,
                &settings,
            );

            if let Some((small_path, medium_path, rating, is_edited)) = result {
                emit_thumbnail_generated(
                    &app_handle,
                    path,
                    &small_path,
                    &medium_path,
                    rating,
                    is_edited,
                );
            }

            increment_thumbnail_progress(&state, &app_handle);
        };
        if fast_decode {
            run_batch_workers(paths.iter(), process);
        } else if let Ok(pool) = rayon::ThreadPoolBuilder::new()
            .num_threads(FULL_DECODE_WORKER_THREADS)
            .build()
        {
            pool.install(|| paths.par_iter().for_each(process));
        } else {
            paths.iter().for_each(process);
        }
    })
    .await
    .map_err(|e| e.to_string())
}

/// Serialize ordinary develop autosaves with JPEG culling Undo before reading
/// the sidecar, so a queued save merges into the restored culling state.
pub(crate) fn save_develop_metadata(
    source: &Path,
    sidecar: &Path,
    settings: &AppSettings,
    update: impl FnOnce(&mut ImageMetadata),
) -> Result<ImageMetadata, String> {
    let _guard = crate::library::jpeg_culling::action_guard()?;
    let metadata = update_sidecar(sidecar, update)?;
    if settings.enable_xmp_sync.unwrap_or(false) {
        sync_metadata_to_xmp(
            source,
            sidecar,
            &metadata,
            settings.create_xmp_if_missing.unwrap_or(false),
        );
    }
    Ok(metadata)
}

#[tauri::command]
pub async fn apply_auto_adjustments_to_paths(
    paths: Vec<String>,
    mode: Option<AutoAdjustMode>,
    app_handle: AppHandle,
) -> Result<(), String> {
    let mode = mode.unwrap_or_default();
    update_sidecars_from_images(
        paths,
        app_handle,
        "auto adjustments",
        true,
        move |image, source_path, settings, adjustments| {
            let auto_results = perform_auto_analysis(
                image,
                effective_baseline_exposure(
                    adjustments,
                    as_shot(source_path),
                    BaselineOptions::from_settings(settings),
                ),
            );
            let auto_adjustments_json = auto_results_to_json(&auto_results, mode);

            let mut active_tools = crate::render::adjustment_utils::active_tools(adjustments);

            if let (Some(existing_map), Some(auto_map)) = (
                adjustments.as_object_mut(),
                auto_adjustments_json.as_object(),
            ) {
                for (k, v) in auto_map {
                    if k == "activeTools" {
                        if let Some(auto_tools) = v.as_object() {
                            active_tools.extend(auto_tools.clone());
                        }
                        existing_map.insert(
                            k.clone(),
                            serde_json::Value::Object(std::mem::take(&mut active_tools)),
                        );
                    } else {
                        existing_map.insert(k.clone(), v.clone());
                    }
                }
            }
        },
    )
    .await
}

#[tauri::command]
pub async fn apply_auto_straighten_to_paths(
    paths: Vec<String>,
    app_handle: AppHandle,
) -> Result<(), String> {
    update_sidecars_from_images(
        paths,
        app_handle,
        "auto straighten",
        false,
        |image, source_path, _, adjustments| {
            crate::adjustments::auto_straighten::straighten_adjustments(
                image,
                source_path,
                adjustments,
            )
        },
    )
    .await
}

fn update_metadata_for_paths(
    paths: &[String],
    app_handle: &AppHandle,
    update: impl Fn(&mut ImageMetadata) + Sync,
) -> Result<(), String> {
    ensure_card_writable_for_paths(paths)?;
    let settings = load_settings(app_handle.clone()).unwrap_or_default();
    let xmp_sync = settings
        .enable_xmp_sync
        .unwrap_or(false)
        .then(|| settings.create_xmp_if_missing.unwrap_or(false));
    let _guard = crate::library::jpeg_culling::action_guard()?;
    let before = settings
        .write_jpeg_metadata
        .unwrap_or(false)
        .then(|| crate::library::jpeg_culling::capture(paths));
    update_metadata_with_jpeg(
        paths,
        xmp_sync,
        settings.write_jpeg_metadata.unwrap_or(false),
        update,
    )?;
    if let Some(before) = before {
        crate::library::jpeg_culling::sync(paths, before, app_handle, true);
    }
    Ok(())
}

/// `xmp_sync` is `Some(create_if_missing)` when XMP sync is on.
#[cfg(test)]
fn update_metadata(
    paths: &[String],
    xmp_sync: Option<bool>,
    update: impl Fn(&mut ImageMetadata) + Sync,
) -> Result<(), String> {
    update_metadata_with_jpeg(paths, xmp_sync, false, update)
}

fn update_metadata_with_jpeg(
    paths: &[String],
    xmp_sync: Option<bool>,
    embed_jpeg: bool,
    update: impl Fn(&mut ImageMetadata) + Sync,
) -> Result<(), String> {
    ensure_card_writable_for_paths(paths)?;
    paths.par_iter().try_for_each(|path| {
        let (source_path, sidecar_path) = parse_virtual_path(path);

        let metadata = update_sidecar(&sidecar_path, |metadata| {
            if embed_jpeg && crate::library::jpeg_culling::is_jpeg(&source_path) {
                // Preserve a camera rating before a reject replaces its embedded value with -1.
                metadata.rating =
                    crate::metadata::exif_processing::resolve_rating(&source_path, metadata);
            }
            update(metadata);
        })?;

        if let Some(create_xmp_if_missing) = xmp_sync {
            sync_metadata_to_xmp(
                &source_path,
                &sidecar_path,
                &metadata,
                create_xmp_if_missing,
            );
        }
        Ok(())
    })
}

#[tauri::command]
pub async fn set_color_label_for_paths(
    paths: Vec<String>,
    color: Option<String>,
    app_handle: AppHandle,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        update_metadata_for_paths(&paths, &app_handle, |metadata| {
            let mut tags = metadata.tags.take().unwrap_or_default();
            tags.retain(|tag| !tag.starts_with(COLOR_TAG_PREFIX));

            if let Some(c) = &color
                && !c.is_empty()
            {
                tags.push(format!("{}{}", COLOR_TAG_PREFIX, c));
            }

            if !tags.is_empty() {
                metadata.tags = Some(tags);
            }
        })
    })
    .await
    .map_err(|error| error.to_string())?
}

#[cfg(test)]
pub(crate) fn store_user_rating(sidecar_path: &Path, rating: u8) -> ImageMetadata {
    update_sidecar(sidecar_path, |metadata| apply_user_rating(metadata, rating)).unwrap()
}

#[tauri::command]
pub async fn set_rating_for_paths(
    paths: Vec<String>,
    rating: u8,
    apply_to_stack: Option<bool>,
    app_handle: AppHandle,
) -> Result<(), String> {
    if rating > 5 {
        return Err("Rating must be between 0 and 5".into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let paths = if apply_to_stack.unwrap_or(false) {
            crate::library::photo_stacks::metadata_paths(&paths)?
        } else {
            paths
        };
        update_metadata_for_paths(&paths, &app_handle, |metadata| {
            apply_user_rating(metadata, rating)
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn set_flag_for_paths(
    paths: Vec<String>,
    flag: Option<ImageFlag>,
    apply_to_stack: Option<bool>,
    app_handle: AppHandle,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let paths = if apply_to_stack.unwrap_or(false) {
            crate::library::photo_stacks::metadata_paths(&paths)?
        } else {
            paths
        };
        update_metadata_for_paths(&paths, &app_handle, |metadata| {
            apply_user_flag(metadata, flag)
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

pub(crate) fn normalize_lens_policy_version(
    target: &Value,
    source: &Value,
    merged: &mut Value,
    amount: f64,
) {
    let Some(map) = merged.as_object_mut() else {
        return;
    };
    let replacing = source
        .as_object()
        .is_some_and(|source| source.contains_key("lensCorrectionMode"))
        && amount >= 100.0;
    let version = if replacing { source } else { target }.get("cameraLensCorrectionVersion");
    if version.and_then(Value::as_u64) == Some(1) {
        map.insert("cameraLensCorrectionVersion".into(), serde_json::json!(1));
    } else if target.get("cameraLensCorrectionVersion").is_some() {
        map.insert("cameraLensCorrectionVersion".into(), serde_json::json!(0));
    } else {
        map.remove("cameraLensCorrectionVersion");
    }
}

pub(crate) fn apply_default_raw_lens_policy(
    metadata: &mut ImageMetadata,
    source_path: &Path,
    sidecar_path: &Path,
    settings: &AppSettings,
    lens_db: Option<&crate::adjustments::lens_correction::LensDatabase>,
) {
    if !crate::decode::formats::is_raw_file(source_path)
        || !settings.auto_lens_correction_on_new_raws.unwrap_or(true)
    {
        return;
    }
    if metadata.exif.is_none() {
        metadata.exif =
            crate::metadata::sidecar::load_sidecar_with_exif(sidecar_path, source_path).exif;
    }
    if !metadata.adjustments.is_object() {
        metadata.adjustments = default_adjustments(source_path);
    }
    metadata.adjustments["lensCorrectionMode"] = serde_json::json!("auto");
    metadata.adjustments["cameraLensCorrectionVersion"] = serde_json::json!(1);
    resolve_lens_params_in_adjustments(
        &mut metadata.adjustments,
        &metadata.exif,
        lens_db,
        source_path,
    );
}

pub(crate) fn apply_fresh_raw_defaults(
    metadata: &mut ImageMetadata,
    source_path: &Path,
    sidecar_path: &Path,
    settings: &AppSettings,
    lens_db: Option<&crate::adjustments::lens_correction::LensDatabase>,
) {
    if metadata.adjustments.is_null() {
        metadata.adjustments = default_adjustments(source_path);
        crate::decode::raw_processing::apply_camera_crop_default_from_path(
            &mut metadata.adjustments,
            source_path,
        );
        apply_default_raw_lens_policy(metadata, source_path, sidecar_path, settings, lens_db);
    }
}

fn stored_auto_profile(adjustments: &Value) -> Option<Value> {
    if adjustments["lensCorrectionMode"].as_str() != Some("auto")
        || !adjustments["lensDistortionParams"].is_object()
    {
        return None;
    }
    Some(serde_json::json!({
        "lensMaker": adjustments.get("lensMaker").cloned().unwrap_or(Value::Null),
        "lensModel": adjustments.get("lensModel").cloned().unwrap_or(Value::Null),
        "lensDistortionParams": adjustments["lensDistortionParams"].clone(),
        "cameraLensCorrectionVersion": adjustments
            .get("cameraLensCorrectionVersion")
            .cloned()
            .unwrap_or(Value::Null),
    }))
}

fn restore_stored_auto_profile(adjustments: &mut Value, stored: &Value) {
    let (Some(map), Some(stored)) = (adjustments.as_object_mut(), stored.as_object()) else {
        return;
    };
    for (key, value) in stored {
        if value.is_null() {
            map.remove(key);
        } else {
            map.insert(key.clone(), value.clone());
        }
    }
}

fn clear_lens_identity(adjustments: &mut Value) {
    let Some(map) = adjustments.as_object_mut() else {
        return;
    };
    map.remove("lensMaker");
    map.remove("lensModel");
    map.remove("lensDistortionParams");
}

fn auto_resolution_matched(adjustments: &Value) -> bool {
    if adjustments["lensMaker"]
        .as_str()
        .is_some_and(|maker| !maker.is_empty())
    {
        return true;
    }
    adjustments["lensDistortionParams"]["resolution"]["components"]
        .as_object()
        .is_some_and(|components| {
            components
                .values()
                .any(|component| !component["available_source"].is_null())
        })
}

/// Resolve Auto at import time when the sidecar has no stored profile.
/// Imported enable flags and amounts are left as they are. A lens the
/// database does not support, and that has no embedded camera correction,
/// stays without a maker, model, or parameter object. Open and export do not
/// call this: a version-absent or version-0 Auto recipe cannot be told apart
/// from a pre-fix Lightroom import, and those recipes must stay as saved.
fn resolve_unresolved_auto_lens(
    metadata: &mut ImageMetadata,
    source_path: &Path,
    sidecar_path: &Path,
    lens_db: Option<&crate::adjustments::lens_correction::LensDatabase>,
) {
    if metadata.adjustments["lensCorrectionMode"].as_str() != Some("auto")
        || metadata.adjustments["lensDistortionParams"].is_object()
    {
        return;
    }
    if metadata.exif.is_none() {
        metadata.exif =
            crate::metadata::exif_processing::read_exif_for_query(sidecar_path, source_path);
    }
    let mut resolved = metadata.adjustments.clone();
    resolved["cameraLensCorrectionVersion"] = serde_json::json!(1);
    resolve_lens_params_in_adjustments(&mut resolved, &metadata.exif, lens_db, source_path);
    if auto_resolution_matched(&resolved) {
        metadata.adjustments = resolved;
    }
}

pub(crate) fn apply_raw_defaults_and_resolve_auto_lens(
    metadata: &mut ImageMetadata,
    source_path: &Path,
    sidecar_path: &Path,
    settings: &AppSettings,
    lens_db: Option<&crate::adjustments::lens_correction::LensDatabase>,
) {
    apply_fresh_raw_defaults(metadata, source_path, sidecar_path, settings, lens_db);
    if metadata.adjustments["lensCorrectionMode"].as_str() == Some("auto")
        && metadata.adjustments["cameraLensCorrectionVersion"].as_u64() == Some(1)
    {
        if metadata.exif.is_none() {
            metadata.exif =
                crate::metadata::sidecar::load_sidecar_with_exif(sidecar_path, source_path).exif;
        }
        resolve_lens_params_in_adjustments(
            &mut metadata.adjustments,
            &metadata.exif,
            lens_db,
            source_path,
        );
    }
}

pub(crate) fn load_sidecar_with_raw_defaults(
    sidecar_path: &Path,
    source_path: &Path,
    settings: &AppSettings,
    lens_db: Option<&crate::adjustments::lens_correction::LensDatabase>,
) -> ImageMetadata {
    let mut metadata = crate::metadata::sidecar::load_sidecar(sidecar_path);
    apply_raw_defaults_and_resolve_auto_lens(
        &mut metadata,
        source_path,
        sidecar_path,
        settings,
        lens_db,
    );
    metadata
}

fn resolve_auto_lens_query(
    source_path: &Path,
    sidecar_path: &Path,
    lens_db: Option<&crate::adjustments::lens_correction::LensDatabase>,
    fresh_defaults: bool,
) -> ImageMetadata {
    let mut metadata = ImageMetadata {
        exif: crate::metadata::exif_processing::read_exif_for_query(sidecar_path, source_path),
        adjustments: if fresh_defaults {
            default_adjustments(source_path)
        } else {
            serde_json::json!({})
        },
        ..Default::default()
    };
    metadata.adjustments["lensCorrectionMode"] = serde_json::json!("auto");
    metadata.adjustments["cameraLensCorrectionVersion"] = serde_json::json!(1);
    resolve_lens_params_in_adjustments(
        &mut metadata.adjustments,
        &metadata.exif,
        lens_db,
        source_path,
    );
    metadata
}

#[tauri::command]
pub async fn get_default_raw_lens_adjustments(
    path: String,
    force_auto: Option<bool>,
    app_handle: AppHandle,
) -> Result<Value, String> {
    let settings = load_settings(app_handle.clone()).unwrap_or_default();
    let lens_db = crate::adjustments::lens_correction::database();
    tauri::async_runtime::spawn_blocking(move || {
        let (source_path, sidecar_path) = parse_virtual_path(&path);
        let mut metadata = if force_auto.unwrap_or(false) {
            // An explicit active-editor action resolves a patch without reading
            // or writing the saved recipe. The GUI retains its captured draft.
            resolve_auto_lens_query(&source_path, &sidecar_path, lens_db, false)
        } else if crate::decode::formats::is_raw_file(&source_path)
            && settings.auto_lens_correction_on_new_raws.unwrap_or(true)
        {
            resolve_auto_lens_query(&source_path, &sidecar_path, lens_db, true)
        } else {
            ImageMetadata::default()
        };
        if let Some(patch) = metadata.adjustments.as_object_mut() {
            patch.retain(|key, _| key.starts_with("lens") || key == "cameraLensCorrectionVersion");
            metadata.adjustments
        } else {
            serde_json::json!({})
        }
    })
    .await
    .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn load_metadata(path: String, app_handle: AppHandle) -> Result<ImageMetadata, String> {
    let (source_path, _) = parse_virtual_path(&path);
    crate::integrations::immich::fetch_edits(&app_handle, &source_path).await;

    tauri::async_runtime::spawn_blocking(move || {
        let settings = load_settings(app_handle.clone()).unwrap_or_default();
        let enable_xmp_sync = settings.enable_xmp_sync.unwrap_or(false);

        let (source_path, sidecar_path) = parse_virtual_path(&path);
        let lens_db = crate::adjustments::lens_correction::database();
        let mut metadata =
            load_sidecar_with_raw_defaults(&sidecar_path, &source_path, &settings, lens_db);

        if enable_xmp_sync
            && sync_metadata_from_xmp(&source_path, &sidecar_path, &mut metadata)
            && let Ok(json) = serde_json::to_string_pretty(&metadata)
        {
            let _ = write_file_atomically(&sidecar_path, json);
        }

        // AI results computed for another photo (for example after a copy) are dropped here
        // and regenerated by the AI job tracker (upstream).
        crate::adjustments::develop_defaults::resolve_in_place(
            &mut metadata.adjustments,
            &source_path,
        );
        if crate::ai::jobs::has_ai_results(&metadata.adjustments)
            && let Some(source_id) = crate::ai::jobs::source_id(&source_path)
        {
            crate::ai::jobs::reconcile_ai_results(
                &mut metadata.adjustments,
                &Value::Null,
                &source_id,
                true,
            );
        }

        Ok(metadata)
    })
    .await
    .map_err(|e| format!("Task failed: {}", e))?
}

/// Read a recipe without XMP synchronization, repair, or any filesystem write.
/// Missing sidecars receive the same read-only fresh RAW defaults as the editor;
/// malformed existing sidecars refuse comparison instead of being misrepresented as empty.
#[tauri::command]
pub fn read_compare_adjustments(
    path: String,
    app_handle: AppHandle,
) -> Result<serde_json::Value, String> {
    let settings = load_settings(app_handle.clone()).unwrap_or_default();
    let lens_db = crate::adjustments::lens_correction::database();
    let (source_path, sidecar_path) = parse_virtual_path(&path);
    let mut metadata = read_sidecar_report_snapshot(&sidecar_path)?;
    apply_compare_defaults(&mut metadata, &source_path, &settings, lens_db);
    serde_json::to_value(metadata.adjustments).map_err(|error| error.to_string())
}

fn apply_compare_defaults(
    metadata: &mut ImageMetadata,
    source_path: &Path,
    settings: &AppSettings,
    lens_db: Option<&crate::adjustments::lens_correction::LensDatabase>,
) {
    let fresh = metadata.adjustments.is_null();
    if fresh {
        metadata.adjustments = default_adjustments(source_path);
        crate::decode::raw_processing::apply_camera_crop_default_from_path(
            &mut metadata.adjustments,
            source_path,
        );
    }
    let saved_auto_recipe = metadata.adjustments["lensCorrectionMode"].as_str() == Some("auto")
        && metadata.adjustments["cameraLensCorrectionVersion"].as_u64() == Some(1);
    let auto_lens = crate::decode::formats::is_raw_file(source_path)
        && ((fresh && settings.auto_lens_correction_on_new_raws.unwrap_or(true))
            || saved_auto_recipe);
    if !auto_lens {
        return;
    }
    if metadata.exif.is_none() {
        let source = source_path.to_string_lossy();
        let exif = if let Ok(bytes) = read_file_mapped(source_path) {
            crate::metadata::exif_processing::read_exif_data_from_bytes(&source, &bytes)
        } else if let Ok(bytes) = fs::read(source_path) {
            crate::metadata::exif_processing::read_exif_data_from_bytes(&source, &bytes)
        } else {
            Default::default()
        };
        if !exif.is_empty() {
            metadata.exif = Some(exif);
        }
    }
    metadata.adjustments["lensCorrectionMode"] = serde_json::json!("auto");
    metadata.adjustments["cameraLensCorrectionVersion"] = serde_json::json!(1);
    resolve_lens_params_in_adjustments(
        &mut metadata.adjustments,
        &metadata.exif,
        lens_db,
        source_path,
    );
}

#[tauri::command]
pub fn clear_all_sidecars(root_path: String) -> Result<usize, String> {
    ensure_card_writable(Path::new(&root_path))?;
    if !Path::new(&root_path).exists() {
        return Err(format!("Root path does not exist: {}", root_path));
    }

    let mut deleted_count = 0;
    let walker = WalkDir::new(root_path).into_iter();

    for entry in walker.filter_map(|e| e.ok()) {
        let path = entry.path();
        if path.is_file()
            && let Some(extension) = path.extension()
            && (extension == "rrdata" || extension == "rrexif")
            && !is_card_read_only_path(path)
        {
            if fs::remove_file(path).is_ok() {
                deleted_count += 1;
            } else {
                eprintln!("Failed to delete sidecar file: {:?}", path);
            }
        }
    }

    Ok(deleted_count)
}

#[tauri::command]
pub fn create_virtual_copy(
    source_virtual_path: String,
    target_album_id: Option<String>,
    app_handle: AppHandle,
) -> Result<String, String> {
    let new_virtual_path = create_virtual_copy_on_disk(&source_virtual_path)?;

    if let Some(album_id) = target_album_id {
        let _ = add_to_album(album_id, vec![new_virtual_path.clone()], app_handle);
    }

    Ok(new_virtual_path)
}

/// Snapshot the active draft without flushing it over the source photo's sidecar.
/// Keep all other sidecar metadata, including fields introduced by newer versions.
#[cfg(feature = "mcp")]
pub(crate) fn create_virtual_copy_from_draft(
    path: &str,
    adjustments: Value,
) -> Result<String, String> {
    use std::io::Write;
    let (source, sidecar) = parse_virtual_path(path);
    ensure_card_writable(&source)?;
    if !source.is_file() {
        return Err("Virtual copy source is not a file".into());
    }
    let mut metadata = match fs::read(&sidecar) {
        Ok(bytes) => serde_json::from_slice::<Value>(&bytes).map_err(|e| e.to_string())?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            serde_json::to_value(ImageMetadata::default()).map_err(|e| e.to_string())?
        }
        Err(error) => return Err(error.to_string()),
    };
    let object = metadata
        .as_object_mut()
        .ok_or("Invalid source sidecar metadata")?;
    object.insert("adjustments".into(), adjustments);
    let bytes = serde_json::to_vec_pretty(&metadata).map_err(|e| e.to_string())?;
    for _ in 0..16 {
        let id = Uuid::new_v4().to_string()[..6].to_string();
        let copy = format!("{}?vc={id}", source.to_string_lossy());
        let (_, target) = parse_virtual_path(&copy);
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
        {
            Ok(mut file) => {
                if let Err(error) = file.write_all(&bytes).and_then(|()| file.sync_all()) {
                    let _ = fs::remove_file(&target);
                    return Err(error.to_string());
                }
                return Ok(copy);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.to_string()),
        }
    }
    Err("Could not allocate a unique virtual copy ID".into())
}

#[cfg(feature = "mcp")]
pub(crate) fn set_assistant_metadata(
    paths: &[String],
    changes: &Value,
    app: &AppHandle,
) -> Result<(), String> {
    update_metadata_for_paths(paths, app, |metadata| {
        if let Some(rating) = changes.get("rating").and_then(Value::as_u64) {
            apply_user_rating(metadata, rating as u8);
        }
        if let Some(flag) = changes.get("flag") {
            apply_user_flag(
                metadata,
                match flag.as_str() {
                    Some("pick") => Some(ImageFlag::Pick),
                    Some("reject") => Some(ImageFlag::Reject),
                    _ => None,
                },
            );
        }
        if let Some(color) = changes.get("colorLabel") {
            let mut tags = metadata.tags.take().unwrap_or_default();
            tags.retain(|tag| !tag.starts_with(COLOR_TAG_PREFIX));
            if let Some(color) = color.as_str() {
                tags.push(format!("{COLOR_TAG_PREFIX}{color}"));
            }
            metadata.tags = (!tags.is_empty()).then_some(tags);
        }
    })
}

pub(crate) fn create_virtual_copy_on_disk(source_virtual_path: &str) -> Result<String, String> {
    let (source_path, source_sidecar_path) = parse_virtual_path(source_virtual_path);
    ensure_card_writable(&source_path)?;

    let new_copy_id = Uuid::new_v4().to_string()[..6].to_string();
    let new_virtual_path = format!("{}?vc={}", source_path.to_string_lossy(), new_copy_id);
    let (_, new_sidecar_path) = parse_virtual_path(&new_virtual_path);

    let default_json =
        serde_json::to_string_pretty(&ImageMetadata::default()).map_err(|e| e.to_string())?;

    {
        let _layout = crate::metadata::sidecar::SIDECAR_LAYOUT_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        // A virtual copy takes one complete atomic snapshot and writes a new
        // destination; it does not modify or need a write lock on the source.
        let mut value = if source_sidecar_path.exists() {
            let bytes = fs::read(&source_sidecar_path).map_err(|e| e.to_string())?;
            serde_json::from_slice::<Value>(&bytes).map_err(|e| e.to_string())?
        } else {
            serde_json::to_value(ImageMetadata::default()).map_err(|e| e.to_string())?
        };
        value
            .as_object_mut()
            .ok_or("Virtual-copy sidecar must be an object")?
            .remove("stack");
        let json_string = serde_json::to_string_pretty(&value).map_err(|e| e.to_string())?;
        write_file_atomically(&new_sidecar_path, json_string).map_err(|e| e.to_string())?;

        // The library hides the original when only virtual copy sidecars exist.
        let primary_sidecar_path = crate::metadata::sidecar::get_primary_sidecar_path(&source_path);
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&primary_sidecar_path)
        {
            Ok(mut file) => {
                use std::io::Write;
                file.write_all(default_json.as_bytes())
                    .map_err(|e| e.to_string())?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.to_string()),
        }
    }

    Ok(new_virtual_path)
}

#[cfg(test)]
mod jpeg_rating_preservation_tests {
    use super::*;

    #[test]
    fn opt_in_reject_keeps_the_previous_embedded_star_rating_in_the_sidecar() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rated.jpg");
        let mut bytes = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut bytes)
            .encode(&[30; 12], 2, 2, image::ExtendedColorType::Rgb8)
            .unwrap();
        fs::write(&path, bytes).unwrap();
        crate::metadata::jpeg_metadata::write(&path, 3, None).unwrap();
        let name = path.to_string_lossy().into_owned();
        update_metadata_with_jpeg(std::slice::from_ref(&name), None, true, |metadata| {
            apply_user_flag(metadata, Some(ImageFlag::Reject))
        })
        .unwrap();
        let metadata = crate::metadata::sidecar::load_sidecar(&parse_virtual_path(&name).1);
        assert_eq!(metadata.rating, 3);
        assert_eq!(metadata.flag, Some(ImageFlag::Reject));
    }
}

#[cfg(test)]
mod batch_analysis_publication_tests {
    use super::*;
    use serde_json::json;
    use std::sync::mpsc;

    #[test]
    fn publication_preserves_metadata_written_during_analysis() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("photo.png");
        let sidecar = directory.path().join("photo.rrdata");
        fs::write(&source, b"source bytes").unwrap();
        let mut initial = serde_json::to_value(ImageMetadata::default()).unwrap();
        initial["adjustments"] = json!({"rotation": 0, "exposure": 0.5});
        initial["futureMetadata"] = json!({"preserve": true});
        write_file_atomically(&sidecar, serde_json::to_vec(&initial).unwrap()).unwrap();
        let (ready_tx, ready_rx) = mpsc::channel();
        let (publish_tx, publish_rx) = mpsc::channel();
        let source_copy = source.clone();
        let sidecar_copy = sidecar.clone();
        let worker = thread::spawn(move || {
            let snapshot = snapshot_analysis_sidecar(&sidecar_copy).unwrap();
            let source_hash = blake3::hash(&fs::read(&source_copy).unwrap());
            let mut analyzed: ImageMetadata = serde_json::from_value(snapshot.clone()).unwrap();
            analyzed.adjustments["rotation"] = json!(2);
            // Pause the actual publication boundary while a normal writer runs.
            ready_tx.send(()).unwrap();
            publish_rx.recv().unwrap();
            publish_analyzed_adjustments(
                &sidecar_copy,
                &source_copy,
                source_hash,
                &snapshot,
                analyzed,
            )
        });
        ready_rx.recv().unwrap();
        update_sidecar(&sidecar, |metadata| {
            metadata.rating = 4;
            metadata.rating_is_explicit = true;
            metadata.tags = Some(vec!["concurrent-tag".into()]);
        })
        .unwrap();
        // The ordinary writer intentionally serializes known fields only.
        // Insert an unrelated future field under the same shared guard.
        {
            let _guard = lock_sidecar(&sidecar).unwrap();
            let mut latest = read_analysis_sidecar(&sidecar).unwrap();
            latest["futureMetadata"] = json!({"preserve": "latest"});
            latest["exportFraming"] = json!({"aspect": "4:5"});
            write_file_atomically_unmerged(&sidecar, serde_json::to_vec(&latest).unwrap()).unwrap();
        }
        publish_tx.send(()).unwrap();
        let metadata = worker.join().unwrap().unwrap();
        assert_eq!(metadata.rating, 4);
        assert_eq!(metadata.tags, Some(vec!["concurrent-tag".into()]));
        let latest = read_analysis_sidecar(&sidecar).unwrap();
        assert_eq!(
            latest["adjustments"],
            json!({"rotation": 2, "exposure": 0.5})
        );
        assert_eq!(latest["futureMetadata"], json!({"preserve": "latest"}));
        assert_eq!(latest["exportFraming"], json!({"aspect": "4:5"}));
    }

    #[test]
    fn publication_refuses_concurrent_recipe_and_source_changes() {
        for change in ["adjustments", "source", "denoise", "exif"] {
            let directory = tempfile::tempdir().unwrap();
            let source = directory.path().join("photo.png");
            let sidecar = directory.path().join("photo.rrdata");
            fs::write(&source, b"original").unwrap();
            update_sidecar(&sidecar, |metadata| {
                metadata.adjustments = json!({"rotation": 0, "exposure": 0.5});
            })
            .unwrap();
            let snapshot = snapshot_analysis_sidecar(&sidecar).unwrap();
            let source_hash = blake3::hash(&fs::read(&source).unwrap());
            let mut analyzed: ImageMetadata = serde_json::from_value(snapshot.clone()).unwrap();
            analyzed.adjustments["rotation"] = json!(2);
            match change {
                "source" => fs::write(&source, b"replaced").unwrap(),
                _ => {
                    update_sidecar(&sidecar, |metadata| {
                        metadata.rating = 5;
                        metadata.tags = Some(vec!["keep-new-edit".into()]);
                        match change {
                            "adjustments" => metadata.adjustments["exposure"] = json!(1.25),
                            "denoise" => metadata.denoise = Some(json!({"marked": true})),
                            "exif" => {
                                metadata.exif =
                                    Some(HashMap::from([("Orientation".into(), "6".into())]))
                            }
                            _ => unreachable!(),
                        }
                    })
                    .unwrap();
                }
            }
            let before = fs::read(&sidecar).unwrap();
            assert!(
                publish_analyzed_adjustments(&sidecar, &source, source_hash, &snapshot, analyzed)
                    .is_err(),
                "{change}"
            );
            assert_eq!(fs::read(&sidecar).unwrap(), before, "{change}");
        }
    }
}

#[cfg(test)]
mod xmp_and_compare_tests {
    use super::*;
    use crate::library::file_ops::card_mode_test_support::CardMode;

    #[test]
    fn imports_crop_only_lightroom_xmp_to_sidecar() {
        let test_directory =
            std::env::temp_dir().join(format!("rapidraw-xmp-crop-{}", Uuid::new_v4()));
        fs::create_dir_all(&test_directory).unwrap();

        let source_path = test_directory.join("sample.jpg");
        let xmp_path = test_directory.join("sample.xmp");
        fs::write(
            &xmp_path,
            r#"<?xpacket begin="﻿"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description
   xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/"
   xmlns:tiff="http://ns.adobe.com/tiff/1.0/"
   xmlns:xmp="http://ns.adobe.com/xap/1.0/"
   xmlns:dc="http://purl.org/dc/elements/1.1/"
   crs:HasCrop="True"
   crs:AlreadyApplied="False"
   crs:CropTop="0.078"
   crs:CropLeft="0"
   crs:CropBottom="0.922"
   crs:CropRight="1"
   crs:CropAngle="0"
   tiff:ImageWidth="6000"
   tiff:ImageLength="4000"
   tiff:Orientation="1"
   xmp:Rating="4">
   <dc:subject><rdf:Bag><rdf:li>crop-test</rdf:li></rdf:Bag></dc:subject>
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>
<?xpacket end="w"?>"#,
        )
        .unwrap();

        let imported = import_xmp_adjustments_to_sidecar(
            source_path.to_string_lossy().as_ref(),
            &xmp_path,
            None,
        )
        .unwrap();

        assert_eq!(
            imported.metadata.adjustments["crop"],
            serde_json::json!({
                "x": 0.0,
                "y": 312.0,
                "width": 6000.0,
                "height": 3376.0
            })
        );
        assert_eq!(imported.metadata.rating, 4);
        assert_eq!(imported.metadata.tags, Some(vec!["crop-test".to_string()]));
        assert!(imported.sidecar_path.exists());

        let saved = crate::metadata::sidecar::load_sidecar(&imported.sidecar_path);
        assert_eq!(saved.adjustments, imported.metadata.adjustments);

        fs::remove_dir_all(test_directory).unwrap();
    }

    #[test]
    fn imports_metadata_only_lightroom_xmp_to_sidecar() {
        let test_directory =
            std::env::temp_dir().join(format!("rapidraw-xmp-metadata-{}", Uuid::new_v4()));
        fs::create_dir_all(&test_directory).unwrap();

        let source_path = test_directory.join("sample.jpg");
        let xmp_path = test_directory.join("sample.xmp");
        fs::write(
            &xmp_path,
            r#"<rdf:Description xmp:Rating="3" xmp:Label="Red">
                <dc:subject><rdf:Bag><rdf:li>portfolio</rdf:li></rdf:Bag></dc:subject>
            </rdf:Description>"#,
        )
        .unwrap();

        let imported = import_xmp_adjustments_to_sidecar(
            source_path.to_string_lossy().as_ref(),
            &xmp_path,
            None,
        )
        .unwrap();

        assert_eq!(imported.metadata.rating, 3);
        assert_eq!(
            imported.metadata.tags,
            Some(vec!["portfolio".to_string(), "color:red".to_string()])
        );
        assert_eq!(imported.metadata.adjustments, Value::Null);

        fs::remove_dir_all(test_directory).unwrap();
    }

    #[test]
    fn unsupported_only_import_reports_settings_without_writing_or_erasing_edits() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("sample.jpg");
        let sidecar = dir.path().join("sample.jpg.rrdata");
        let xmp = dir.path().join("sample.xmp");
        let existing = ImageMetadata {
            adjustments: serde_json::json!({"exposure":2,"aiPatches":[{"id":"keep"}]}),
            ..ImageMetadata::default()
        };
        let original = serde_json::to_string(&existing).unwrap();
        fs::write(&sidecar, &original).unwrap();
        fs::write(
            &xmp,
            r#"<root crs:SharpenRadius="0" crs:PerspectiveVertical="2"/>"#,
        )
        .unwrap();
        let imported =
            import_xmp_adjustments_to_sidecar(source.to_str().unwrap(), &xmp, None).unwrap();
        assert!(imported.unchanged);
        assert_eq!(imported.settings_report.ignored, 2);
        assert_eq!(fs::read_to_string(&sidecar).unwrap(), original);
        fs::remove_file(&sidecar).unwrap();
        assert!(
            import_xmp_adjustments_to_sidecar(source.to_str().unwrap(), &xmp, None)
                .unwrap()
                .unchanged
        );
        assert!(!sidecar.exists());
    }

    #[test]
    fn unsupported_only_mask_import_reuses_existing_report_without_writing() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("sample.jpg");
        let sidecar = dir.path().join("sample.jpg.rrdata");
        let xmp = dir.path().join("sample.xmp");
        fs::write(&xmp, r#"<root><crs:PaintBasedCorrections><rdf:Seq><rdf:li>unsupported</rdf:li></rdf:Seq></crs:PaintBasedCorrections></root>"#).unwrap();
        let imported =
            import_xmp_adjustments_to_sidecar(source.to_str().unwrap(), &xmp, None).unwrap();
        assert!(imported.unchanged);
        assert_eq!(imported.not_transferred, vec!["masks"]);
        assert!(imported.settings_report.settings.is_empty());
        assert!(!sidecar.exists());
    }

    #[test]
    fn report_only_import_does_not_heal_large_exif_or_rewrite_sidecar_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("sample.jpg");
        let sidecar = dir.path().join("sample.jpg.rrdata");
        let xmp = dir.path().join("sample.xmp");
        let metadata = ImageMetadata {
            exif: Some(HashMap::from([(
                "SyntheticLongExif".into(),
                "X".repeat(700),
            )])),
            adjustments: serde_json::json!({"exposure":2}),
            ..ImageMetadata::default()
        };
        let original = serde_json::to_string(&metadata).unwrap();
        fs::write(&sidecar, &original).unwrap();
        fs::write(&xmp, r#"<root crs:SharpenRadius="0"/>"#).unwrap();
        let imported =
            import_xmp_adjustments_to_sidecar(source.to_str().unwrap(), &xmp, None).unwrap();
        assert!(imported.unchanged);
        assert_eq!(
            imported.metadata.exif.as_ref().unwrap()["SyntheticLongExif"].len(),
            700
        );
        assert_eq!(fs::read_to_string(&sidecar).unwrap(), original);
        let snapshot = read_sidecar_report_snapshot(&sidecar).unwrap();
        assert_eq!(snapshot.exif.unwrap()["SyntheticLongExif"].len(), 700);
        assert_eq!(fs::read_to_string(&sidecar).unwrap(), original);
        fs::write(&sidecar, "invalid JSON").unwrap();
        assert!(read_sidecar_report_snapshot(&sidecar).is_err());
        assert_eq!(fs::read_to_string(&sidecar).unwrap(), "invalid JSON");
    }

    #[test]
    fn comparison_snapshot_never_heals_a_bloated_saved_sidecar() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("sample.jpg");
        let sidecar = dir.path().join("sample.jpg.rrdata");
        fs::write(&source, b"not a raw image").unwrap();
        let huge = "x".repeat(700);
        let original = format!(
            r#"{{"adjustments":{{"exposure":1}},"exif":{{"Comment":"{huge}"}},"unknown":"keep"}}"#
        );
        fs::write(&sidecar, &original).unwrap();
        let before = fs::metadata(&sidecar).unwrap().modified().unwrap();

        let mut metadata = read_sidecar_report_snapshot(&sidecar).unwrap();
        apply_compare_defaults(&mut metadata, &source, &AppSettings::default(), None);

        assert_eq!(metadata.adjustments["exposure"], 1);
        assert_eq!(fs::read_to_string(&sidecar).unwrap(), original);
        assert_eq!(fs::metadata(&sidecar).unwrap().modified().unwrap(), before);
    }

    #[test]
    fn comparison_snapshot_fresh_file_builds_defaults_without_creating_a_sidecar() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("fresh.NEF");
        let sidecar = dir.path().join("fresh.NEF.rrdata");
        let legacy_exif = crate::metadata::exif_processing::get_rrexif_path(&source);
        fs::write(&source, b"not a raw image").unwrap();

        let mut metadata = read_sidecar_report_snapshot(&sidecar).unwrap();
        apply_compare_defaults(&mut metadata, &source, &AppSettings::default(), None);

        assert!(metadata.adjustments.is_object());
        assert!(!sidecar.exists());
        assert!(!legacy_exif.exists());
    }

    #[test]
    fn comparison_snapshot_preserves_a_saved_empty_recipe_byte_for_byte() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("empty.jpg");
        let sidecar = dir.path().join("empty.jpg.rrdata");
        let original = r#"{ "adjustments": {}, "unknown": "keep" }"#;
        fs::write(&source, b"not a raw image").unwrap();
        fs::write(&sidecar, original).unwrap();
        let before = fs::metadata(&sidecar).unwrap().modified().unwrap();

        let mut metadata = read_sidecar_report_snapshot(&sidecar).unwrap();
        apply_compare_defaults(&mut metadata, &source, &AppSettings::default(), None);

        assert_eq!(metadata.adjustments, serde_json::json!({}));
        assert_eq!(fs::read_to_string(&sidecar).unwrap(), original);
        assert_eq!(fs::metadata(&sidecar).unwrap().modified().unwrap(), before);
    }

    #[test]
    fn comparison_snapshot_rejects_a_corrupt_recipe_without_touching_it() {
        let dir = tempfile::tempdir().unwrap();
        let sidecar = dir.path().join("corrupt.jpg.rrdata");
        let original = "{ invalid JSON";
        fs::write(&sidecar, original).unwrap();
        let before = fs::metadata(&sidecar).unwrap().modified().unwrap();

        assert!(read_sidecar_report_snapshot(&sidecar).is_err());
        assert_eq!(fs::read_to_string(&sidecar).unwrap(), original);
        assert_eq!(fs::metadata(&sidecar).unwrap().modified().unwrap(), before);
    }

    #[test]
    fn report_only_with_pending_draft_preserves_unknown_sidecar_bytes_and_does_not_consume_draft() {
        let _mode = CardMode::off();
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("photo.NEF");
        let sidecar = dir.path().join("photo.NEF.rrdata");
        let xmp = dir.path().join("photo.xmp");
        fs::write(&source, b"untouched raw").unwrap();
        let saved = ImageMetadata {
            adjustments: serde_json::json!({"exposure":2,"futureNativeControl":{"opaque":true}}),
            ..ImageMetadata::default()
        };
        let mut native = serde_json::to_value(&saved).unwrap();
        native["futureTopLevel"] = serde_json::json!({"mustSurvive":"unrecognized"});
        let original = serde_json::to_string_pretty(&native).unwrap();
        fs::write(&sidecar, &original).unwrap();
        let pending = serde_json::json!({"exposure":0.75,"contrast":12});
        for packet in [
            r#"<root crs:PerspectiveVertical="2"/>"#,
            r#"<root crs:AlreadyApplied="True" crs:Exposure2012="4"/>"#,
        ] {
            fs::write(&xmp, packet).unwrap();
            let imported = import_xmp_adjustments_to_sidecar_with_draft(
                source.to_str().unwrap(),
                &xmp,
                None,
                Some(&pending),
                &AppSettings::default(),
            )
            .unwrap();
            assert!(imported.unchanged);
            assert!(!imported.adjustments_applied);
            assert!(!imported.draft_preserved);
            assert_eq!(imported.metadata.adjustments, saved.adjustments);
            assert_eq!(fs::read_to_string(&sidecar).unwrap(), original);
            assert_eq!(fs::read_to_string(&xmp).unwrap(), packet);
            assert_eq!(fs::read(&source).unwrap(), b"untouched raw");
            assert_eq!(pending["exposure"], 0.75);
        }
    }

    #[test]
    fn partial_import_preserves_unrelated_native_and_nested_controls() {
        let mut existing = serde_json::json!({"exposure":2,"aiPatches":[{"id":"keep"}],"hsl":{"reds":{"hue":4,"saturation":8},"blues":{"hue":2}}});
        merge_imported_adjustments(
            &mut existing,
            serde_json::json!({"exposure":0,"hsl":{"reds":{"hue":10}}}),
        );
        assert_eq!(existing["exposure"], 0);
        assert_eq!(existing["hsl"]["reds"]["hue"], 10);
        assert_eq!(existing["hsl"]["reds"]["saturation"], 8);
        assert_eq!(existing["hsl"]["blues"]["hue"], 2);
        assert_eq!(existing["aiPatches"][0]["id"], "keep");
    }

    #[test]
    fn white_balance_reimport_replaces_stale_relative_and_absolute_controls() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("photo.ARW");
        let sidecar = dir.path().join("photo.ARW.rrdata");
        let xmp = dir.path().join("photo.xmp");
        fs::write(&source, b"untouched raw").unwrap();
        let existing = ImageMetadata {
            adjustments: serde_json::json!({
                "exposure": 0.5,
                "temperature": 15,
                "tint": -12,
                "whiteBalance": {"temperature": 4400, "tint": 7},
            }),
            ..ImageMetadata::default()
        };
        fs::write(&sidecar, serde_json::to_string(&existing).unwrap()).unwrap();
        fs::write(
            &xmp,
            r#"<rdf:Description crs:WhiteBalance="Custom"
                crs:Temperature="3771" crs:Tint="+20" />"#,
        )
        .unwrap();

        let absolute =
            import_xmp_adjustments_to_sidecar(source.to_str().unwrap(), &xmp, None).unwrap();
        assert_eq!(absolute.metadata.adjustments["temperature"], 0.0);
        assert_eq!(absolute.metadata.adjustments["tint"], 0.0);
        assert_eq!(
            absolute.metadata.adjustments["whiteBalance"],
            serde_json::json!({"temperature": 3771.0, "tint": 20.0})
        );
        assert_eq!(absolute.metadata.adjustments["exposure"], 0.5);
        assert!(!absolute.not_transferred.contains(&"whiteBalance"));

        fs::write(
            &xmp,
            r#"<rdf:Description crs:WhiteBalance="Custom"
                crs:Temperature="5068" crs:AsShotTemperature="4440"
                crs:Tint="-11" crs:AsShotTint="-5" />"#,
        )
        .unwrap();
        let relative =
            import_xmp_adjustments_to_sidecar(source.to_str().unwrap(), &xmp, None).unwrap();
        assert!(
            (relative.metadata.adjustments["temperature"]
                .as_f64()
                .unwrap()
                - 18.6)
                .abs()
                < 0.1
        );
        assert_eq!(relative.metadata.adjustments["tint"], -4.0);
        assert_eq!(relative.metadata.adjustments["whiteBalance"], Value::Null);
        assert!(!relative.not_transferred.contains(&"whiteBalance"));

        fs::write(&sidecar, serde_json::to_string(&existing).unwrap()).unwrap();
        fs::write(
            &xmp,
            r#"<rdf:Description crs:WhiteBalance="As Shot"
                crs:Temperature="6800" crs:Tint="+38" />"#,
        )
        .unwrap();
        let as_shot =
            import_xmp_adjustments_to_sidecar(source.to_str().unwrap(), &xmp, None).unwrap();
        assert_eq!(as_shot.metadata.adjustments["temperature"], 0.0);
        assert_eq!(as_shot.metadata.adjustments["tint"], 0.0);
        assert_eq!(as_shot.metadata.adjustments["whiteBalance"], Value::Null);
        assert_eq!(as_shot.metadata.adjustments["exposure"], 0.5);
        assert!(!as_shot.not_transferred.contains(&"whiteBalance"));
    }

    #[test]
    fn rendered_as_shot_reimport_replaces_stale_white_balance() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("photo.jpg");
        let sidecar = dir.path().join("photo.jpg.rrdata");
        let xmp = dir.path().join("photo.xmp");
        fs::write(&source, b"untouched jpeg").unwrap();
        let existing = ImageMetadata {
            adjustments: serde_json::json!({
                "exposure": 0.5,
                "temperature": 15,
                "tint": -12,
                "whiteBalance": {"temperature": 4400, "tint": 7},
            }),
            ..ImageMetadata::default()
        };
        fs::write(&sidecar, serde_json::to_string(&existing).unwrap()).unwrap();
        fs::write(
            &xmp,
            r#"<rdf:Description crs:WhiteBalance="As Shot"
                crs:Temperature="6800" crs:Tint="+38" />"#,
        )
        .unwrap();

        let imported =
            import_xmp_adjustments_to_sidecar(source.to_str().unwrap(), &xmp, None).unwrap();
        assert_eq!(imported.metadata.adjustments["temperature"], 0.0);
        assert_eq!(imported.metadata.adjustments["tint"], 0.0);
        assert_eq!(imported.metadata.adjustments["whiteBalance"], Value::Null);
        assert_eq!(imported.metadata.adjustments["exposure"], 0.5);
        assert!(!imported.not_transferred.contains(&"whiteBalance"));
    }

    #[test]
    fn treats_default_only_lightroom_xmp_as_unchanged() {
        let test_directory =
            std::env::temp_dir().join(format!("rapidraw-xmp-unchanged-{}", Uuid::new_v4()));
        fs::create_dir_all(&test_directory).unwrap();

        let source_path = test_directory.join("sample.cr2");
        let xmp_path = test_directory.join("sample.xmp");
        fs::write(
            &xmp_path,
            r#"<rdf:Description
                tiff:ImageWidth="4752"
                tiff:ImageLength="3168"
                crs:CropTop="0"
                crs:CropLeft="0"
                crs:CropBottom="1"
                crs:CropRight="1"
                crs:CropAngle="0" />"#,
        )
        .unwrap();

        let error = import_xmp_adjustments_to_sidecar(
            source_path.to_string_lossy().as_ref(),
            &xmp_path,
            None,
        )
        .unwrap_err();

        assert_eq!(error, NO_SUPPORTED_XMP_CONTENT_ERROR);
        assert!(
            !parse_virtual_path(source_path.to_string_lossy().as_ref())
                .1
                .exists()
        );

        fs::remove_dir_all(test_directory).unwrap();
    }

    #[test]
    fn finds_matching_xmp_sidecars_in_nested_folders() {
        let test_directory =
            std::env::temp_dir().join(format!("rapidraw-xmp-recursive-{}", Uuid::new_v4()));
        let first_directory = test_directory.join("2020").join("06");
        let second_directory = test_directory.join("2021").join("07");
        fs::create_dir_all(&first_directory).unwrap();
        fs::create_dir_all(&second_directory).unwrap();

        let first_image = first_directory.join("duplicate.jpg");
        let first_xmp = first_directory.join("duplicate.xmp");
        let second_image = second_directory.join("duplicate.jpg");
        let second_xmp = second_directory.join("duplicate.XmP");
        fs::write(&first_image, []).unwrap();
        fs::write(&first_xmp, []).unwrap();
        fs::write(&second_image, []).unwrap();
        fs::write(&second_xmp, []).unwrap();
        fs::write(second_directory.join("without-sidecar.jpg"), []).unwrap();
        fs::write(second_directory.join("ignored.txt"), []).unwrap();

        let (matches, skipped, failures) = find_matching_xmp_sidecars_recursive(&test_directory);

        assert_eq!(matches.len(), 2);
        for (image_path, xmp_path) in &matches {
            assert!(xmp_path.is_file());
            assert_eq!(image_path.parent(), xmp_path.parent());
            assert_eq!(image_path.file_stem(), xmp_path.file_stem());
        }
        assert!(
            matches
                .iter()
                .any(|(image_path, _)| image_path == &first_image)
        );
        assert!(
            matches
                .iter()
                .any(|(image_path, _)| image_path == &second_image)
        );
        assert_eq!(skipped, 1);
        assert!(failures.is_empty());

        fs::remove_dir_all(test_directory).unwrap();
    }
}

#[cfg(test)]
mod lightroom_xmp_import_tests {
    use super::*;
    use crate::library::file_ops::CARD_READ_ONLY_ERROR;
    use crate::library::file_ops::card_mode_test_support::{CardMode, folders, path_str, snapshot};
    use crate::library::listing::resolve_image_metadata;

    #[test]
    fn refused_table_only_import_reports_groups_without_replacing_edits() {
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("sample.ARW");
        let xmp = raw.with_extension("xmp");
        let (_, sidecar) = parse_virtual_path(raw.to_str().unwrap());
        let existing = ImageMetadata {
            adjustments: serde_json::json!({"exposure":1.25}),
            ..Default::default()
        };
        let original = serde_json::to_vec_pretty(&existing).unwrap();
        fs::write(&sidecar, &original).unwrap();
        let source = r#"<rdf:Description xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
          xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/" xmlns:tiff="http://ns.adobe.com/tiff/1.0/"
          tiff:ImageWidth="6000" tiff:ImageLength="4000">
          <crs:MaskGroupBasedCorrections><rdf:Seq><rdf:li rdf:parseType="Resource">
          <crs:CorrectionMasks><rdf:Seq><rdf:li rdf:parseType="Resource"
            crs:What="Mask/Aggregate" crs:MaskName="Brush group"
            crs:MaskBrushTable="00000000000000000000000000000000" crs:MaskBrushUncompressedBytes="185" />
          </rdf:Seq></crs:CorrectionMasks></rdf:li></rdf:Seq></crs:MaskGroupBasedCorrections>
          </rdf:Description>"#;
        fs::write(&xmp, source).unwrap();
        let imported =
            import_xmp_adjustments_to_sidecar(raw.to_str().unwrap(), &xmp, None).unwrap();
        assert!(imported.unchanged);
        assert_eq!(imported.metadata.adjustments, existing.adjustments);
        assert_eq!(fs::read(&sidecar).unwrap(), original);
        assert_eq!(fs::read_to_string(&xmp).unwrap(), source);
        let report = serde_json::to_value(XmpNotTransferred {
            path: raw.to_string_lossy().to_string(),
            items: imported.not_transferred,
            brush_table_refusals: imported.brush_table_refusals,
            mask_failures: imported.mask_failures,
            settings_report: imported.settings_report,
        })
        .unwrap();
        assert_eq!(
            report["items"],
            serde_json::json!(["masks", "maskBrushTable"])
        );
        assert_eq!(report["brushTableRefusals"][0]["name"], "Brush group");
    }

    fn lightroom_xmp(attributes: &str) -> String {
        format!(
            r#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about=""
   xmlns:xmp="http://ns.adobe.com/xap/1.0/"
   xmlns:tiff="http://ns.adobe.com/tiff/1.0/"
   xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/"
   {attributes}>
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>
<?xpacket end="w"?>"#
        )
    }

    fn adjustment(metadata: &ImageMetadata, key: &str) -> f64 {
        metadata.adjustments[key]
            .as_f64()
            .unwrap_or_else(|| panic!("{key} missing from {}", metadata.adjustments))
    }

    fn leftover_temp_files(folder: &Path) -> Vec<PathBuf> {
        fs::read_dir(folder)
            .unwrap()
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| {
                path.file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with(".rapidraw-"))
            })
            .collect()
    }

    #[test]
    fn single_photo_import_retains_source_exif_without_syncing_input() {
        let _mode = CardMode::off();
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("photo.NEF");
        let xmp = dir.path().join("photo.xmp");
        fs::write(&raw, b"raw bytes").unwrap();
        fs::write(
            crate::metadata::exif_processing::get_rrexif_path(&raw),
            r#"{"Make":"Nikon","Model":"Synthetic cached camera"}"#,
        )
        .unwrap();
        let xml = lightroom_xmp(r#"crs:Exposure2012="1.25""#);
        fs::write(&xmp, &xml).unwrap();
        let mut imported = import_xmp_adjustments_to_sidecar(&path_str(&raw), &xmp, None).unwrap();
        hydrate_imported_xmp_exif(&path_str(&raw), &mut imported, None).unwrap();
        assert_eq!(
            imported
                .metadata
                .exif
                .as_ref()
                .unwrap()
                .get("Model")
                .unwrap(),
            "Synthetic cached camera"
        );
        assert_eq!(imported.metadata.adjustments["exposure"], 1.25);
        assert_eq!(
            crate::metadata::sidecar::load_sidecar(&imported.sidecar_path).exif,
            imported.metadata.exif
        );
        assert_eq!(fs::read_to_string(&xmp).unwrap(), xml);
        assert_eq!(fs::read(&raw).unwrap(), b"raw bytes");
    }

    #[test]
    fn metadata_only_import_persists_the_live_draft_without_rewriting_input() {
        let _mode = CardMode::off();
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("photo.NEF");
        let sidecar = dir.path().join("photo.NEF.rrdata");
        let xmp = dir.path().join("photo.xmp");
        fs::write(&raw, b"raw bytes").unwrap();
        let pending = serde_json::json!({"exposure": 0.75, "lensDistortion": 12,
            "curves": {"luma": [{"x":0,"y":0},{"x":255,"y":220}]},
            "masks": [{"id":"pending-mask","subMasks":[]}]});
        for flag in ["", "crs:AlreadyApplied=\"True\" crs:Exposure2012=\"4\""] {
            let xml = lightroom_xmp(&format!("xmp:Rating=\"5\" {flag}"));
            fs::write(&xmp, &xml).unwrap();
            let imported = import_xmp_adjustments_to_sidecar_with_draft(
                &path_str(&raw),
                &xmp,
                None,
                Some(&pending),
                &AppSettings::default(),
            )
            .unwrap();
            assert!(imported.draft_preserved);
            assert!(!imported.adjustments_applied);
            assert_eq!(imported.metadata.adjustments, pending);
            assert_eq!(imported.metadata.rating, 5);
            assert_eq!(
                crate::metadata::sidecar::load_sidecar(&sidecar).adjustments,
                pending
            );
            assert_eq!(fs::read_to_string(&xmp).unwrap(), xml);
            assert_eq!(fs::read(&raw).unwrap(), b"raw bytes");
        }
    }

    #[test]
    fn partial_photo_import_merges_live_controls_and_reports_unsupported_fields_read_only() {
        let _mode = CardMode::off();
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("photo.NEF");
        let sidecar = dir.path().join("photo.NEF.rrdata");
        let xmp = dir.path().join("photo.xmp");
        fs::write(&raw, b"raw bytes").unwrap();
        let pending = serde_json::json!({"exposure": 0.75, "contrast": 12,
            "aiPatches": [{"id":"live-repair"}], "hsl": {"reds": {"hue": 4}}});
        let xml = lightroom_xmp(r#"crs:Exposure2012="1.25" crs:PerspectiveVertical="2""#);
        fs::write(&xmp, &xml).unwrap();
        let imported = import_xmp_adjustments_to_sidecar_with_draft(
            &path_str(&raw),
            &xmp,
            None,
            Some(&pending),
            &AppSettings::default(),
        )
        .unwrap();
        let mut expected = pending;
        expected["exposure"] = serde_json::json!(1.25);
        assert!(imported.adjustments_applied);
        assert!(!imported.unchanged);
        assert_eq!(imported.metadata.adjustments, expected);
        assert_eq!(
            crate::metadata::sidecar::load_sidecar(&sidecar).adjustments,
            expected
        );
        assert!(
            imported
                .settings_report
                .settings
                .iter()
                .any(|setting| setting.field == "PerspectiveVertical"
                    && setting.reason == "perspective")
        );
        assert_eq!(fs::read_to_string(&xmp).unwrap(), xml);
        assert_eq!(fs::read(&raw).unwrap(), b"raw bytes");
    }

    #[test]
    fn metadata_only_xmp_import_preserves_saved_adjustments() {
        let _mode = CardMode::off();
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("photo.NEF");
        let sidecar = dir.path().join("photo.NEF.rrdata");
        let xmp = dir.path().join("photo.xmp");
        let metadata = ImageMetadata {
            adjustments: serde_json::json!({
                "exposure": 0.75,
                "baselineExposure": true,
                "cameraExposureCompensation": true,
                "curves": {"luma": [{"x": 0, "y": 0}, {"x": 255, "y": 220}]},
                "masks": [{"id": "kept-mask", "subMasks": []}],
                "lensCorrectionMode": "manual",
                "lensDistortion": 12
            }),
            ..Default::default()
        };
        fs::write(&sidecar, serde_json::to_string(&metadata).unwrap()).unwrap();
        fs::write(&raw, b"untouched raw bytes").unwrap();
        let xml = lightroom_xmp(r#"xmp:Rating="5""#);
        fs::write(&xmp, &xml).unwrap();

        let imported = import_xmp_adjustments_to_sidecar(&path_str(&raw), &xmp, None).unwrap();
        assert_eq!(imported.metadata.adjustments, metadata.adjustments);
        assert_eq!(imported.metadata.rating, 5);
        assert_eq!(
            crate::metadata::sidecar::load_sidecar(&sidecar).adjustments,
            metadata.adjustments
        );
        assert_eq!(fs::read(&raw).unwrap(), b"untouched raw bytes");
        assert_eq!(fs::read_to_string(&xmp).unwrap(), xml);
        assert!(leftover_temp_files(dir.path()).is_empty());
    }

    #[test]
    fn already_applied_photo_without_metadata_keeps_sidecar_bytes() {
        let _mode = CardMode::off();
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("photo.NEF");
        let sidecar = dir.path().join("photo.NEF.rrdata");
        let xmp = dir.path().join("photo.xmp");
        let metadata = ImageMetadata {
            adjustments: serde_json::json!({"exposure": 0.75, "contrast": 12}),
            ..Default::default()
        };
        let original = serde_json::to_string(&metadata).unwrap();
        fs::write(&sidecar, &original).unwrap();
        fs::write(&raw, b"untouched raw bytes").unwrap();
        let xml = lightroom_xmp(r#"crs:AlreadyApplied="True" crs:Exposure2012="4""#);
        fs::write(&xmp, &xml).unwrap();

        let imported = import_xmp_adjustments_to_sidecar(&path_str(&raw), &xmp, None).unwrap();
        assert!(imported.already_applied);
        assert!(!imported.adjustments_applied);
        assert!(!imported.metadata_applied);
        assert!(imported.not_transferred.is_empty());
        assert_eq!(imported.metadata.adjustments, metadata.adjustments);
        assert_eq!(fs::read_to_string(&sidecar).unwrap(), original);
        assert_eq!(fs::read(&raw).unwrap(), b"untouched raw bytes");
        assert_eq!(fs::read_to_string(&xmp).unwrap(), xml);
    }

    #[test]
    fn imports_pv2012_basic_adjustments_into_the_sidecar() {
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("DSC_0042.NEF");
        let xmp = dir.path().join("DSC_0042.xmp");
        fs::write(&raw, b"raw bytes").unwrap();
        fs::write(
            &xmp,
            lightroom_xmp(
                r#"crs:Version="9.12"
   crs:ProcessVersion="6.7"
   crs:WhiteBalance="As Shot"
   crs:Exposure2012="+0.65"
   crs:Contrast2012="+12"
   crs:Highlights2012="-48"
   crs:Shadows2012="+35"
   crs:Whites2012="+8"
   crs:Blacks2012="-14"
   crs:Clarity2012="+10"
   crs:Dehaze="+5"
   crs:Vibrance="+18"
   crs:Saturation="-6"
   crs:HasCrop="False"
   crs:AlreadyApplied="False""#,
            ),
        )
        .unwrap();

        let imported = import_xmp_adjustments_to_sidecar(&path_str(&raw), &xmp, None).unwrap();

        for (key, expected) in [
            ("exposure", 0.65),
            ("contrast", 12.0),
            ("highlights", -48.0),
            ("shadows", 35.0),
            ("whites", 8.0),
            ("blacks", -14.0),
            ("clarity", 10.0),
            ("dehaze", 5.0),
            ("vibrance", 18.0),
            ("saturation", -6.0),
        ] {
            assert_eq!(adjustment(&imported.metadata, key), expected, "{key}");
        }
        assert!(imported.metadata.adjustments.get("crop").is_none());
        assert_eq!(imported.metadata.adjustments["temperature"], 0.0);
        assert_eq!(imported.metadata.adjustments["tint"], 0.0);
        assert_eq!(imported.metadata.adjustments["whiteBalance"], Value::Null);

        assert_eq!(
            imported.sidecar_path,
            dir.path().join("DSC_0042.NEF.rrdata")
        );
        let saved = crate::metadata::sidecar::load_sidecar(&imported.sidecar_path);
        assert_eq!(saved.adjustments, imported.metadata.adjustments);
        assert!(leftover_temp_files(dir.path()).is_empty());
        assert_eq!(fs::read(&raw).unwrap(), b"raw bytes");
    }

    #[test]
    fn explicit_xmp_exposure_opts_out_of_a_fresh_camera_baseline_including_zero() {
        let _mode = CardMode::off();
        for exposure in ["0", "1.25"] {
            let dir = tempfile::tempdir().unwrap();
            let raw = dir.path().join("photo.ARW");
            let sidecar = dir.path().join("photo.ARW.rrdata");
            let xmp = dir.path().join("photo.xmp");
            fs::write(&raw, b"untouched raw bytes").unwrap();
            let metadata = ImageMetadata {
                adjustments: default_adjustments(&raw),
                ..Default::default()
            };
            fs::write(&sidecar, serde_json::to_string(&metadata).unwrap()).unwrap();
            let xml = lightroom_xmp(&format!(r#"crs:Exposure2012="{exposure}""#));
            fs::write(&xmp, &xml).unwrap();
            let imported = import_xmp_adjustments_to_sidecar(&path_str(&raw), &xmp, None).unwrap();
            assert_eq!(
                adjustment(&imported.metadata, "exposure"),
                exposure.parse::<f64>().unwrap()
            );
            assert_eq!(
                imported.metadata.adjustments["cameraExposureCompensation"],
                false
            );
            assert_eq!(
                crate::metadata::sidecar::load_sidecar(&sidecar).adjustments,
                imported.metadata.adjustments
            );
            assert_eq!(fs::read_to_string(&xmp).unwrap(), xml);
            assert_eq!(fs::read(&raw).unwrap(), b"untouched raw bytes");
        }
    }

    #[test]
    fn imports_a_rotated_crop_in_post_rotation_pixels() {
        // A 4800x3200 crop at (600, 400), straightened by 2.5 degrees. Lightroom
        // stores the crop corners in the unrotated image, normalised.
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("IMG_1234.CR2");
        let xmp = dir.path().join("IMG_1234.xmp");
        fs::write(
            &xmp,
            lightroom_xmp(
                r#"crs:ProcessVersion="11.0"
   tiff:ImageWidth="6000"
   tiff:ImageLength="4000"
   tiff:Orientation="1"
   crs:HasCrop="True"
   crs:AlreadyApplied="False"
   crs:CropLeft="0.112013"
   crs:CropTop="0.074209"
   crs:CropRight="0.887987"
   crs:CropBottom="0.925791"
   crs:CropAngle="2.5"
   crs:CropConstrainToWarp="0""#,
            ),
        )
        .unwrap();

        let imported = import_xmp_adjustments_to_sidecar(&path_str(&raw), &xmp, None).unwrap();

        assert_eq!(
            imported.metadata.adjustments["crop"],
            serde_json::json!({ "x": 600.0, "y": 400.0, "width": 4800.0, "height": 3200.0 })
        );
        assert_eq!(adjustment(&imported.metadata, "rotation"), -2.5);
        assert_eq!(adjustment(&imported.metadata, "aspectRatio"), 1.5);

        let saved = crate::metadata::sidecar::load_sidecar(&imported.sidecar_path);
        assert_eq!(
            saved.adjustments["crop"],
            imported.metadata.adjustments["crop"]
        );
        assert_eq!(saved.adjustments["rotation"], serde_json::json!(-2.5));
    }

    #[test]
    fn imported_lightroom_rating_wins_over_the_camera_rating() {
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("DSC00001.ARW");
        let sidecar = dir.path().join("DSC00001.ARW.rrdata");
        let xmp = dir.path().join("DSC00001.xmp");
        fs::write(
            &raw,
            crate::metadata::exif_processing::rating_samples::sony_arw(true, Some("4"), None),
        )
        .unwrap();
        let shown = |xmp_sync: bool| {
            resolve_image_metadata(&raw, &sidecar, true, xmp_sync, &AppSettings::default()).rating
        };
        let import = |attributes: &str| {
            fs::write(&xmp, lightroom_xmp(attributes)).unwrap();
            import_xmp_adjustments_to_sidecar(&path_str(&raw), &xmp, None).unwrap()
        };
        assert_eq!(shown(false), 4);

        let imported = import(r#"crs:Exposure2012="+0.30""#);
        assert!(!imported.metadata.rating_is_explicit);
        assert_eq!(shown(false), 4, "no xmp:Rating keeps the camera rating");

        let imported = import(r#"xmp:Rating="0" crs:Exposure2012="+0.30""#);
        assert!(imported.metadata.rating_is_explicit);
        assert_eq!(
            shown(false),
            0,
            "a rating cleared in Lightroom stays cleared"
        );
        assert_eq!(shown(true), 0);

        import(r#"xmp:Rating="2" crs:Exposure2012="+0.30""#);
        assert_eq!(shown(false), 2);
        assert_eq!(shown(true), 2);
    }

    #[test]
    fn import_into_a_read_only_card_folder_is_refused() {
        let f = folders();
        let edited = lightroom_xmp(r#"crs:Exposure2012="+1.00" crs:Contrast2012="+20""#);
        fs::write(f.dcim.join("IMG_0001.xmp"), &edited).unwrap();
        fs::write(f.dcim.join("IMG_0002.jpg"), b"jpeg bytes").unwrap();
        fs::write(f.dcim.join("IMG_0002.xmp"), &edited).unwrap();
        fs::write(f.library.join("IMG_0001.xmp"), &edited).unwrap();
        let outside = tempfile::tempdir().unwrap();
        let picked_xmp = outside.path().join("picked.xmp");
        fs::write(&picked_xmp, &edited).unwrap();

        let _mode = CardMode::on(&f.card);
        let before = snapshot(&f.card);

        for (image, xmp) in [
            (f.dcim.join("IMG_0001.jpg"), f.dcim.join("IMG_0001.xmp")),
            (f.dcim.join("IMG_0002.jpg"), f.dcim.join("IMG_0002.xmp")),
            (f.dcim.join("IMG_0002.jpg"), picked_xmp.clone()),
        ] {
            let error = import_xmp_adjustments_to_sidecar(&path_str(&image), &xmp, None)
                .expect_err("import onto the card must be refused");
            assert_eq!(error, CARD_READ_ONLY_ERROR);
        }
        let virtual_copy = format!("{}?vc=abc123", path_str(&f.dcim.join("IMG_0001.jpg")));
        assert_eq!(
            import_xmp_adjustments_to_sidecar(&virtual_copy, &picked_xmp, None).unwrap_err(),
            CARD_READ_ONLY_ERROR
        );

        // The folder import runs every match through the same function.
        let (matches, _, _) = find_matching_xmp_sidecars_recursive(f.card.parent().unwrap());
        let mut imported = Vec::new();
        for (image, xmp) in &matches {
            match import_xmp_adjustments_to_sidecar(&path_str(image), xmp, None) {
                Ok(_) => imported.push(image.clone()),
                Err(error) => {
                    assert!(image.starts_with(&f.card), "{}: {error}", image.display());
                    assert_eq!(error, CARD_READ_ONLY_ERROR);
                }
            }
        }
        assert_eq!(imported, vec![f.library.join("IMG_0001.jpg")]);
        assert_eq!(snapshot(&f.card), before);

        let library_sidecar =
            crate::metadata::sidecar::load_sidecar(&f.library.join("IMG_0001.jpg.rrdata"));
        assert!(library_sidecar.adjustments.get("contrast").is_some());
        assert_eq!(library_sidecar.rating, 2);
        assert!(
            library_sidecar
                .tags
                .is_some_and(|tags| tags.contains(&"user:keep".to_string()))
        );
    }

    #[test]
    fn imports_lightroom_masks_atomically_and_never_onto_the_card() {
        let with_masks = crate::integrations::lightroom_masks::tests::sidecar_with_corrections(
            "",
            r#"<rdf:li>
      <rdf:Description crs:What="Correction" crs:CorrectionName="Sky" crs:LocalExposure2012="-0.125">
      <crs:CorrectionMasks>
       <rdf:Seq>
        <rdf:li crs:What="Mask/Gradient" crs:MaskValue="1"
         crs:ZeroX="0.5" crs:ZeroY="0.6" crs:FullX="0.5" crs:FullY="0.2"/>
       </rdf:Seq>
      </crs:CorrectionMasks>
      </rdf:Description>
     </rdf:li>"#,
        );
        let f = folders();
        fs::write(f.library.join("IMG_0001.xmp"), &with_masks).unwrap();
        fs::write(f.dcim.join("IMG_0001.xmp"), &with_masks).unwrap();

        let _mode = CardMode::on(&f.card);
        let before = snapshot(&f.card);
        assert_eq!(
            import_xmp_adjustments_to_sidecar(
                &path_str(&f.dcim.join("IMG_0001.jpg")),
                &f.dcim.join("IMG_0001.xmp"),
                None,
            )
            .unwrap_err(),
            CARD_READ_ONLY_ERROR
        );
        assert_eq!(snapshot(&f.card), before);

        let imported = import_xmp_adjustments_to_sidecar(
            &path_str(&f.library.join("IMG_0001.jpg")),
            &f.library.join("IMG_0001.xmp"),
            None,
        )
        .unwrap();
        assert!(imported.not_transferred.is_empty());
        assert!(leftover_temp_files(&f.library).is_empty());

        let sidecar =
            crate::metadata::sidecar::load_sidecar(&f.library.join("IMG_0001.jpg.rrdata"));
        let masks = sidecar.adjustments["masks"].as_array().unwrap();
        assert_eq!(masks.len(), 1);
        assert_eq!(masks[0]["name"], "Sky");
        assert_eq!(masks[0]["adjustments"]["exposure"], -0.5);
        assert_eq!(masks[0]["subMasks"][0]["type"], "linear");
        // RapidRAW's renderer must accept every imported mask, or it drops them all.
        assert_eq!(
            crate::masks::generation::parse_mask_definitions(&sidecar.adjustments).len(),
            1
        );
    }
}

#[cfg(test)]
mod lens_params_tests {
    use super::*;
    use crate::adjustments::lens_correction::{Lens, LensDatabase};

    fn canon_db() -> LensDatabase {
        let mut db = LensDatabase {
            cameras: Vec::new(),
            lenses: Vec::new(),
        };
        for file in ["slr-canon.xml", "mil-canon.xml"] {
            let path = format!("{}/lensfun_db/{}", env!("CARGO_MANIFEST_DIR"), file);
            let xml = fs::read_to_string(path).expect("part of the bundled database");
            let mut part: LensDatabase = quick_xml::de::from_str(&xml).expect("parses");
            db.cameras.append(&mut part.cameras);
            db.lenses.append(&mut part.lenses);
        }
        db
    }

    /// The name the lens picker shows for the full frame entry of the
    /// Canon EF 50mm f/1.8 STM.
    fn ef_50_name(db: &LensDatabase) -> String {
        let canon: Vec<&Lens> = db
            .lenses
            .iter()
            .filter(|l| l.get_maker() == "Canon")
            .collect();
        canon
            .iter()
            .find(|l| {
                l.get_canonical_model_name() == "Canon EF 50mm f/1.8 STM"
                    && l.cropfactor == Some(1.0)
            })
            .expect("full frame entry")
            .get_display_name(&canon)
    }

    fn exif() -> Option<HashMap<String, String>> {
        Some(HashMap::from([
            ("Make".to_string(), "Canon".to_string()),
            ("Model".to_string(), "Canon EOS M6 Mark II".to_string()),
            ("FocalLength".to_string(), "50.0 mm".to_string()),
            ("FNumber".to_string(), "1.8".to_string()),
        ]))
    }

    fn resolve(db: &LensDatabase, params: Option<Value>) -> Value {
        let mut adjustments = serde_json::json!({
            "lensCorrectionMode": "manual",
            "lensMaker": "Canon",
            "lensModel": ef_50_name(db),
        });
        if let Some(params) = params {
            adjustments["lensDistortionParams"] = params;
        }
        resolve_lens_params_in_adjustments(
            &mut adjustments,
            &exif(),
            Some(db),
            Path::new("test.ARW"),
        );
        adjustments["lensDistortionParams"].clone()
    }

    #[test]
    fn saving_an_old_edit_keeps_the_old_values() {
        let db = canon_db();
        // As an older version wrote it: the raw ptlens terms, no radius scale.
        let old = serde_json::json!({
            "k1": 0.0061844f32 as f64, "k2": -0.0313122f32 as f64, "k3": 0.0314815f32 as f64,
            "model": 1, "tca_vr": 1.0000409f32 as f64, "tca_vb": 0.9999893f32 as f64,
            "vig_k1": -1.5829f32 as f64, "vig_k2": 1.2949f32 as f64, "vig_k3": -0.5012f32 as f64,
        });
        let resolved = resolve(&db, Some(old.clone()));
        assert_eq!(resolved, old);
    }

    #[test]
    fn polynomial_tca_saved_marker_survives_the_real_sidecar_resolver() {
        let db: LensDatabase = quick_xml::de::from_str(include_str!(
            "../../../rapidroom/validation/lensfun-tca/fixture.xml"
        ))
        .unwrap();
        let base = serde_json::json!({"lensCorrectionMode":"manual","lensMaker":"RapidRoom test fixture","lensModel":"Polynomial TCA reference (synthetic)"});
        let exif = Some(HashMap::from([(
            "FocalLength".to_string(),
            "35 mm".to_string(),
        )]));
        let mut fresh = base.clone();
        resolve_lens_params_in_adjustments(&mut fresh, &exif, Some(&db), Path::new("test.ARW"));
        assert!(fresh["lensDistortionParams"]["tca_poly3"].is_object());
        let snapshot = fresh.clone();
        resolve_lens_params_in_adjustments(&mut fresh, &exif, Some(&db), Path::new("test.ARW"));
        assert_eq!(fresh, snapshot);
        let mut unresolved = base.clone();
        unresolved["lensDistortionParams"] = serde_json::Value::Null;
        resolve_lens_params_in_adjustments(
            &mut unresolved,
            &exif,
            Some(&db),
            Path::new("test.ARW"),
        );
        assert_eq!(unresolved, snapshot);
        let mut from_exif = snapshot.clone();
        from_exif["lensProfileFromExif"] = serde_json::json!(true);
        resolve_lens_params_in_adjustments(&mut from_exif, &exif, Some(&db), Path::new("test.ARW"));
        assert!(from_exif.get("lensDistortionParams").is_none());
        for radius in [false, true] {
            let mut old = base.clone();
            old["lensDistortionParams"] = serde_json::json!({"tca_vr":1.003,"tca_vb":0.998});
            if radius {
                old["lensDistortionParams"]["radius_scale"] = serde_json::json!(1.8);
            }
            resolve_lens_params_in_adjustments(&mut old, &exif, Some(&db), Path::new("test.ARW"));
            assert!(old["lensDistortionParams"].get("tca_poly3").is_none());
            assert_eq!(old["lensDistortionParams"]["tca_vr"], 1.003);
            assert_eq!(old["lensDistortionParams"]["tca_vb"], 0.998);
        }
    }

    #[test]
    fn a_new_edit_gets_the_lensfun_evaluation() {
        let db = canon_db();
        for existing in [
            None,
            Some(serde_json::json!({"k1": 0.1, "radius_scale": 1.0})),
        ] {
            let resolved = resolve(&db, existing);
            let scale = resolved["radius_scale"].as_f64().expect("radius scale");
            assert!((scale - 1.5f64.hypot(1.0) / (1.613f32 as f64)).abs() < 1e-9);
            // The rescaled ptlens term, c / d^2, not the raw a.
            assert!((resolved["k1"].as_f64().unwrap() - 0.0061844).abs() > 1e-3);
        }
    }

    fn ascii_tag(text: &str) -> Vec<u8> {
        let mut bytes = text.as_bytes().to_vec();
        bytes.push(0);
        bytes
    }

    fn rational_tag(numerator: u32, denominator: u32) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(8);
        bytes.extend(numerator.to_le_bytes());
        bytes.extend(denominator.to_le_bytes());
        bytes
    }

    /// A synthetic TIFF named like a raw file. IFD0 has the camera, and the
    /// Exif IFD has the lens. No private photo bytes.
    fn synthetic_raw(
        make: &str,
        model: &str,
        lens: &str,
        focal: u32,
        aperture_numerator: u32,
        aperture_denominator: u32,
    ) -> Vec<u8> {
        let lens_bytes = ascii_tag(lens);
        let sub = crate::metadata::exif_processing::rating_samples::tiff(
            true,
            &[
                (0xa434, 2, lens_bytes.len() as u32, lens_bytes),
                (0x920a, 5, 1, rational_tag(focal, 1)),
                (
                    0x829d,
                    5,
                    1,
                    rational_tag(aperture_numerator, aperture_denominator),
                ),
            ],
        );
        let make_bytes = ascii_tag(make);
        let model_bytes = ascii_tag(model);
        let mut main = crate::metadata::exif_processing::rating_samples::tiff(
            true,
            &[
                (0x010f, 2, make_bytes.len() as u32, make_bytes),
                (0x0110, 2, model_bytes.len() as u32, model_bytes),
                (0x8769, 4, 1, vec![0, 0, 0, 0]),
            ],
        );
        let base = main.len() as u32;
        let pointer_at = 10 + 2 * 12 + 8;
        main[pointer_at..pointer_at + 4].copy_from_slice(&base.to_le_bytes());
        let mut body = sub[8..].to_vec();
        let count = u16::from_le_bytes([body[0], body[1]]) as usize;
        for index in 0..count {
            let entry = 2 + index * 12;
            let kind = u16::from_le_bytes([body[entry + 2], body[entry + 3]]);
            let value_count = u32::from_le_bytes(body[entry + 4..entry + 8].try_into().unwrap());
            let width = match kind {
                1 | 2 | 6 | 7 => 1,
                3 => 2,
                4 | 9 => 4,
                5 | 10 => 8,
                _ => 1,
            };
            if value_count as usize * width > 4 {
                let offset = u32::from_le_bytes(body[entry + 8..entry + 12].try_into().unwrap());
                body[entry + 8..entry + 12].copy_from_slice(&(offset + base - 8).to_le_bytes());
            }
        }
        main.extend(body);
        main
    }

    fn lens_xmp(distortion: i32, vignette: i32, lateral_ca: bool) -> String {
        format!(
            r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/" crs:LensProfileEnable="1" crs:LensProfileDistortionScale="{distortion}" crs:LensProfileVignettingScale="{vignette}" crs:AutoLateralCA="{ca}"/></rdf:RDF></x:xmpmeta>"#,
            ca = if lateral_ca { "1" } else { "0" }
        )
    }

    fn assert_matches_explicit_auto(actual: &Value, explicit: &Value, expects_vignetting: bool) {
        assert_eq!(actual["lensMaker"], explicit["lensMaker"]);
        assert_eq!(actual["lensModel"], explicit["lensModel"]);
        assert_eq!(
            actual["lensDistortionParams"],
            explicit["lensDistortionParams"]
        );
        assert_eq!(
            actual["cameraLensCorrectionVersion"],
            explicit["cameraLensCorrectionVersion"]
        );
        assert_eq!(actual["cameraLensCorrectionVersion"], 1);
        let components = &actual["lensDistortionParams"]["resolution"]["components"];
        assert!(
            components["distortion"]["available_source"]
                .as_str()
                .is_some()
        );
        if expects_vignetting {
            assert!(
                components["vignetting"]["available_source"]
                    .as_str()
                    .is_some()
            );
        } else {
            assert!(components["vignetting"]["available_source"].is_null());
            assert!(components["vignetting"]["payload"].is_null());
            for key in ["vig_k1", "vig_k2", "vig_k3"] {
                assert!(
                    actual["lensDistortionParams"][key].as_f64().unwrap().abs() < 1e-9,
                    "{key}"
                );
            }
        }
    }

    #[test]
    fn fresh_sidecar_import_then_open_matches_explicit_auto_resolution() {
        let db = crate::adjustments::lens_correction::load_bundled_db();
        let settings = AppSettings::default();
        let supported = [
            (
                "canon.ARW",
                "Canon",
                "Canon EOS M6 Mark II",
                "Canon EF 50mm f/1.8 STM",
                50,
                9,
                5,
                true,
            ),
            (
                "gm35.ARW",
                "SONY",
                "ILCE-7M4",
                "FE 35mm f/1.4 GM (SEL35F14GM)",
                35,
                7,
                5,
                false,
            ),
        ];
        for (
            name,
            make,
            model,
            lens,
            focal,
            aperture_numerator,
            aperture_denominator,
            expects_vignetting,
        ) in supported
        {
            let dir = tempfile::tempdir().unwrap();
            let source = dir.path().join(name);
            let xmp_name = name.replace(".ARW", ".xmp");
            let xmp = dir.path().join(xmp_name);
            fs::write(
                &source,
                synthetic_raw(
                    make,
                    model,
                    lens,
                    focal,
                    aperture_numerator,
                    aperture_denominator,
                ),
            )
            .unwrap();
            fs::write(&xmp, lens_xmp(40, 80, false)).unwrap();
            let imported = super::import_xmp_adjustments_to_sidecar_with_draft(
                source.to_str().unwrap(),
                &xmp,
                Some(&db),
                None,
                &settings,
            )
            .unwrap();
            let explicit =
                super::resolve_auto_lens_query(&source, &imported.sidecar_path, Some(&db), false);
            assert_matches_explicit_auto(
                &imported.metadata.adjustments,
                &explicit.adjustments,
                expects_vignetting,
            );
            assert_eq!(imported.metadata.adjustments["lensDistortionAmount"], 40.0);
            assert_eq!(imported.metadata.adjustments["lensVignetteAmount"], 80.0);
            assert_eq!(imported.metadata.adjustments["lensDistortionEnabled"], true);
            assert_eq!(imported.metadata.adjustments["lensVignetteEnabled"], true);
            assert_eq!(imported.metadata.adjustments["lensTcaEnabled"], false);

            let opened = super::load_sidecar_with_raw_defaults(
                &imported.sidecar_path,
                &source,
                &settings,
                Some(&db),
            );
            assert_matches_explicit_auto(
                &opened.adjustments,
                &explicit.adjustments,
                expects_vignetting,
            );
            assert_eq!(opened.adjustments["lensDistortionAmount"], 40.0);
            assert_eq!(opened.adjustments["lensVignetteAmount"], 80.0);
            assert_eq!(opened.adjustments["lensTcaEnabled"], false);
        }

        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("unknown.ARW");
        let xmp = dir.path().join("unknown.xmp");
        fs::write(
            &source,
            synthetic_raw(
                "Canon",
                "Canon EOS M6 Mark II",
                "Not A Real Lens 999",
                50,
                2,
                1,
            ),
        )
        .unwrap();
        fs::write(&xmp, lens_xmp(100, 70, true)).unwrap();
        let imported = super::import_xmp_adjustments_to_sidecar_with_draft(
            source.to_str().unwrap(),
            &xmp,
            Some(&db),
            None,
            &settings,
        )
        .unwrap();
        assert!(
            imported.metadata.adjustments["lensMaker"].is_null(),
            "unsupported lenses stay unresolved"
        );
        assert!(imported.metadata.adjustments["lensModel"].is_null());
        assert!(imported.metadata.adjustments["lensDistortionParams"].is_null());
        assert_eq!(imported.metadata.adjustments["lensVignetteAmount"], 70.0);
        assert_eq!(imported.metadata.adjustments["lensTcaEnabled"], true);
        let opened = super::load_sidecar_with_raw_defaults(
            &imported.sidecar_path,
            &source,
            &settings,
            Some(&db),
        );
        assert!(opened.adjustments["lensMaker"].is_null());
        assert!(opened.adjustments["lensDistortionParams"].is_null());
        assert_eq!(opened.adjustments["lensVignetteAmount"], 70.0);
        assert_eq!(opened.adjustments["lensTcaEnabled"], true);
    }

    #[test]
    fn reimporting_auto_keeps_resolved_coefficients_and_takes_the_new_amount() {
        let db = crate::adjustments::lens_correction::load_bundled_db();
        let settings = AppSettings::default();
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("canon.ARW");
        let xmp = dir.path().join("canon.xmp");
        fs::write(
            &source,
            synthetic_raw(
                "Canon",
                "Canon EOS M6 Mark II",
                "Canon EF 50mm f/1.8 STM",
                50,
                9,
                5,
            ),
        )
        .unwrap();
        fs::write(&xmp, lens_xmp(40, 80, false)).unwrap();
        let first = super::import_xmp_adjustments_to_sidecar_with_draft(
            source.to_str().unwrap(),
            &xmp,
            Some(&db),
            None,
            &settings,
        )
        .unwrap();
        let params = first.metadata.adjustments["lensDistortionParams"].clone();
        fs::write(&xmp, lens_xmp(40, 25, false)).unwrap();
        let second = super::import_xmp_adjustments_to_sidecar_with_draft(
            source.to_str().unwrap(),
            &xmp,
            Some(&db),
            None,
            &settings,
        )
        .unwrap();
        assert_eq!(second.metadata.adjustments["lensDistortionParams"], params);
        assert_eq!(second.metadata.adjustments["lensVignetteAmount"], 25.0);
        assert_eq!(second.metadata.adjustments["lensDistortionAmount"], 40.0);
        assert_eq!(second.metadata.adjustments["lensDistortionEnabled"], true);
        assert_eq!(second.metadata.adjustments["lensTcaEnabled"], false);
        assert_eq!(
            second.metadata.adjustments["cameraLensCorrectionVersion"],
            1
        );
    }

    /// Version-absent and deliberate version-0 Auto recipes have no sidecar
    /// marker that separates them from a pre-fix Lightroom import. Opening
    /// must leave both unchanged even when the file's lens would resolve.
    #[test]
    fn legacy_auto_recipes_stay_byte_identical_on_open() {
        let db = crate::adjustments::lens_correction::load_bundled_db();
        let settings = AppSettings::default();
        for version in [None, Some(0)] {
            let dir = tempfile::tempdir().unwrap();
            let source = dir.path().join("canon.ARW");
            let sidecar = dir.path().join("canon.ARW.rrdata");
            fs::write(
                &source,
                synthetic_raw(
                    "Canon",
                    "Canon EOS M6 Mark II",
                    "Canon EF 50mm f/1.8 STM",
                    50,
                    9,
                    5,
                ),
            )
            .unwrap();
            let mut adjustments = serde_json::json!({
                "exposure": 0.5,
                "lensCorrectionMode": "auto",
                "lensDistortionEnabled": true,
                "lensDistortionAmount": 100.0,
                "lensVignetteEnabled": true,
                "lensVignetteAmount": 100.0,
                "lensTcaEnabled": false
            });
            if let Some(version) = version {
                adjustments["cameraLensCorrectionVersion"] = serde_json::json!(version);
            }
            fs::write(
                &sidecar,
                serde_json::to_string_pretty(&serde_json::json!({
                    "version": 1,
                    "rating": 0,
                    "adjustments": adjustments
                }))
                .unwrap(),
            )
            .unwrap();

            let loaded = crate::metadata::sidecar::load_sidecar(&sidecar);
            let before = fs::read(&sidecar).unwrap();
            let mut probe = loaded.clone();
            super::resolve_unresolved_auto_lens(&mut probe, &source, &sidecar, Some(&db));
            assert!(
                super::auto_resolution_matched(&probe.adjustments),
                "the fixture lens must be resolvable, or this check proves nothing"
            );
            assert_ne!(
                serde_json::to_value(&probe.adjustments).unwrap(),
                serde_json::to_value(&loaded.adjustments).unwrap()
            );

            let opened =
                super::load_sidecar_with_raw_defaults(&sidecar, &source, &settings, Some(&db));
            assert_eq!(
                serde_json::to_value(&opened).unwrap(),
                serde_json::to_value(&loaded).unwrap()
            );
            assert_eq!(fs::read(&sidecar).unwrap(), before);
        }
    }

    /// The single-photo command hydrates EXIF after the folder import path.
    /// A stored profile must survive that second pass with its coefficients.
    #[test]
    fn reimporting_auto_on_the_single_photo_path_keeps_the_stored_coefficients() {
        let db = crate::adjustments::lens_correction::load_bundled_db();
        let settings = AppSettings::default();
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("canon.ARW");
        let xmp = dir.path().join("canon.xmp");
        fs::write(
            &source,
            synthetic_raw(
                "Canon",
                "Canon EOS M6 Mark II",
                "Canon EF 50mm f/1.8 STM",
                50,
                9,
                5,
            ),
        )
        .unwrap();
        fs::write(&xmp, lens_xmp(40, 80, false)).unwrap();
        super::import_xmp_adjustments_to_sidecar_with_draft(
            source.to_str().unwrap(),
            &xmp,
            Some(&db),
            None,
            &settings,
        )
        .unwrap();

        let sidecar = dir.path().join("canon.ARW.rrdata");
        let rewrite = |edit: fn(&mut serde_json::Value), vignette: i32| {
            let mut value: serde_json::Value =
                serde_json::from_str(&fs::read_to_string(&sidecar).unwrap()).unwrap();
            edit(&mut value["adjustments"]);
            fs::write(&sidecar, serde_json::to_string_pretty(&value).unwrap()).unwrap();
            fs::write(&xmp, lens_xmp(40, vignette, false)).unwrap();
            let mut imported = super::import_xmp_adjustments_to_sidecar_with_draft(
                source.to_str().unwrap(),
                &xmp,
                Some(&db),
                None,
                &settings,
            )
            .unwrap();
            super::hydrate_imported_xmp_exif(source.to_str().unwrap(), &mut imported, Some(&db))
                .unwrap();
            imported.metadata.adjustments
        };

        let modern = rewrite(
            |adjustments| {
                adjustments["lensDistortionParams"]["k1"] = serde_json::json!(1.25);
            },
            25,
        );
        assert_eq!(modern["lensDistortionParams"]["k1"], 1.25);
        assert_eq!(modern["lensVignetteAmount"], 25.0);
        assert_eq!(modern["cameraLensCorrectionVersion"], 1);
        assert_eq!(modern["lensDistortionAmount"], 40.0);

        let legacy = rewrite(
            |adjustments| {
                adjustments
                    .as_object_mut()
                    .unwrap()
                    .remove("cameraLensCorrectionVersion");
                adjustments["lensDistortionParams"]["k1"] = serde_json::json!(2.5);
                adjustments["lensDistortionParams"]
                    .as_object_mut()
                    .unwrap()
                    .remove("radius_scale");
            },
            10,
        );
        assert_eq!(legacy["lensDistortionParams"]["k1"], 2.5);
        assert!(legacy["lensDistortionParams"].get("radius_scale").is_none());
        assert!(legacy.get("cameraLensCorrectionVersion").is_none());
        assert_eq!(legacy["lensVignetteAmount"], 10.0);
    }
}

#[cfg(test)]
mod flag_tests {
    use super::{
        apply_user_flag, apply_user_rating, import_xmp_adjustments_to_sidecar, update_metadata,
    };
    use crate::app::settings::AppSettings;
    use crate::library::file_ops::CARD_READ_ONLY_ERROR;
    use crate::library::file_ops::card_mode_test_support::{CardMode, folders, path_str, snapshot};
    use crate::library::listing::resolve_image_metadata;
    use crate::metadata::exif_processing::rating_samples::{sony_arw, xmp_packet};
    use crate::metadata::sidecar::{ImageFlag, ImageMetadata, load_sidecar};
    use crate::metadata::xmp::extract_xmp_rating;
    use std::fs;
    use std::path::{Path, PathBuf};

    struct Shot {
        dir: tempfile::TempDir,
        raw: PathBuf,
        sidecar: PathBuf,
        xmp: PathBuf,
    }

    fn camera_rated(stars: &str) -> Shot {
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("DSC00001.ARW");
        fs::write(&raw, sony_arw(true, Some(stars), None)).unwrap();
        Shot {
            sidecar: dir.path().join("DSC00001.ARW.rrdata"),
            xmp: dir.path().join("DSC00001.xmp"),
            raw,
            dir,
        }
    }

    fn set_flag(path: &Path, flag: Option<ImageFlag>, xmp_sync: Option<bool>) {
        update_metadata(&[path_str(path)], xmp_sync, |m| apply_user_flag(m, flag)).unwrap();
    }

    fn set_rating(path: &Path, rating: u8, xmp_sync: Option<bool>) {
        update_metadata(&[path_str(path)], xmp_sync, |m| {
            apply_user_rating(m, rating)
        })
        .unwrap();
    }

    fn shown(raw: &Path, sidecar: &Path, xmp_sync: bool) -> (u8, Option<ImageFlag>) {
        let metadata =
            resolve_image_metadata(raw, sidecar, true, xmp_sync, &AppSettings::default());
        (metadata.rating, metadata.flag)
    }

    fn xmp_rating(xmp: &Path) -> String {
        let content = fs::read_to_string(xmp).unwrap();
        extract_xmp_rating(&content).unwrap().to_string()
    }

    #[test]
    fn a_failed_sidecar_write_returns_an_error_without_syncing_xmp() {
        let shot = camera_rated("4");
        fs::create_dir(&shot.sidecar).unwrap();
        fs::write(&shot.xmp, xmp_packet("3")).unwrap();
        let before = fs::read(&shot.xmp).unwrap();

        let error = update_metadata(&[path_str(&shot.raw)], Some(true), |metadata| {
            apply_user_flag(metadata, Some(ImageFlag::Reject));
        })
        .unwrap_err();

        assert!(error.contains("Failed to save metadata"), "{error}");
        assert!(error.contains(&path_str(&shot.sidecar)), "{error}");
        assert!(shot.sidecar.is_dir());
        assert_eq!(fs::read(&shot.xmp).unwrap(), before);
    }

    #[test]
    fn flag_is_stored_next_to_the_rating() {
        let shot = camera_rated("4");
        set_rating(&shot.raw, 3, None);
        set_flag(&shot.raw, Some(ImageFlag::Pick), None);

        let json = fs::read_to_string(&shot.sidecar).unwrap();
        assert!(json.contains(r#""flag": "pick""#), "{json}");
        let saved = load_sidecar(&shot.sidecar);
        assert_eq!(saved.rating, 3);
        assert_eq!(saved.flag, Some(ImageFlag::Pick));
        assert_eq!(
            shown(&shot.raw, &shot.sidecar, false),
            (3, Some(ImageFlag::Pick))
        );

        set_flag(&shot.raw, Some(ImageFlag::Reject), None);
        assert_eq!(load_sidecar(&shot.sidecar).flag, Some(ImageFlag::Reject));
        assert_eq!(
            load_sidecar(&shot.sidecar).rating,
            3,
            "a reject keeps the stars"
        );

        set_flag(&shot.raw, None, None);
        let json = fs::read_to_string(&shot.sidecar).unwrap();
        assert!(!json.contains(r#""flag":"#), "{json}");
        assert!(json.contains(r#""flag_is_explicit": true"#), "{json}");
        assert_eq!(shown(&shot.raw, &shot.sidecar, false), (3, None));
    }

    #[test]
    fn untouched_sidecars_get_no_flag_fields() {
        let json = serde_json::to_string(&ImageMetadata::default()).unwrap();
        assert!(!json.contains("flag"), "{json}");

        // Tags and ratings written by other commands don't add them either.
        let shot = camera_rated("4");
        set_rating(&shot.raw, 2, None);
        assert!(!fs::read_to_string(&shot.sidecar).unwrap().contains("flag"));
    }

    #[test]
    fn unknown_flag_values_read_as_unflagged() {
        let shot = camera_rated("4");
        for flag in [r#""maybe""#, "7", "null", r#"{"a":1}"#, r#""PICK""#] {
            fs::write(
                &shot.sidecar,
                format!(
                    r#"{{"version":1,"rating":2,"flag":{flag},"adjustments":{{"exposure":0.5}}}}"#
                ),
            )
            .unwrap();
            let saved = load_sidecar(&shot.sidecar);
            assert_eq!(saved.flag, None, "{flag}");
            assert_eq!(
                saved.rating, 2,
                "{flag}: the rest of the sidecar still loads"
            );
            assert_eq!(saved.adjustments["exposure"], serde_json::json!(0.5));
        }
    }

    #[test]
    fn flag_writes_keep_the_rest_of_the_sidecar() {
        let shot = camera_rated("4");
        fs::write(
            &shot.sidecar,
            r#"{"version":1,"rating":5,"adjustments":{"exposure":1.25},"tags":["user:keep"]}"#,
        )
        .unwrap();
        set_flag(&shot.raw, Some(ImageFlag::Pick), None);

        let saved = load_sidecar(&shot.sidecar);
        assert_eq!(saved.adjustments["exposure"], serde_json::json!(1.25));
        assert_eq!(saved.tags, Some(vec!["user:keep".to_string()]));
        assert_eq!(saved.rating, 5);
        let leftovers: Vec<_> = fs::read_dir(shot.dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    #[test]
    fn card_mode_refuses_flag_writes() {
        let f = folders();
        let _mode = CardMode::on(&f.card);
        let before = snapshot(&f.card);

        let card_image = f.dcim.join("IMG_0001.jpg");
        for paths in [
            vec![path_str(&card_image)],
            vec![format!("{}?vc=abc123", path_str(&card_image))],
            // One card path refuses the whole batch, so a selection is never half-flagged.
            vec![
                path_str(&f.library.join("IMG_0001.jpg")),
                path_str(&card_image),
            ],
        ] {
            let error = update_metadata(&paths, Some(true), |m| {
                apply_user_flag(m, Some(ImageFlag::Reject))
            })
            .unwrap_err();
            assert_eq!(error, CARD_READ_ONLY_ERROR);
        }
        assert_eq!(snapshot(&f.card), before);
        assert_eq!(
            load_sidecar(&f.library.join("IMG_0001.jpg.rrdata")).flag,
            None
        );

        set_flag(
            &f.library.join("IMG_0001.jpg"),
            Some(ImageFlag::Pick),
            Some(true),
        );
        assert_eq!(
            load_sidecar(&f.library.join("IMG_0001.jpg.rrdata")).flag,
            Some(ImageFlag::Pick)
        );
    }

    #[test]
    fn reject_round_trips_through_xmp_rating() {
        let shot = camera_rated("4");
        set_rating(&shot.raw, 3, Some(true));
        assert_eq!(xmp_rating(&shot.xmp), "3");

        set_flag(&shot.raw, Some(ImageFlag::Reject), Some(true));
        assert_eq!(xmp_rating(&shot.xmp), "-1");
        assert_eq!(load_sidecar(&shot.sidecar).rating, 3);

        // A pick is RapidRoom-only; the .xmp keeps the stars.
        set_flag(&shot.raw, Some(ImageFlag::Pick), Some(true));
        assert_eq!(xmp_rating(&shot.xmp), "3");

        set_flag(&shot.raw, Some(ImageFlag::Reject), Some(true));
        set_flag(&shot.raw, None, Some(true));
        assert_eq!(xmp_rating(&shot.xmp), "3", "unflagging restores the stars");
    }

    #[test]
    fn reject_from_another_app_is_read_from_xmp() {
        let shot = camera_rated("4");
        fs::write(&shot.xmp, xmp_packet("-1")).unwrap();

        assert_eq!(
            shown(&shot.raw, &shot.sidecar, false),
            (4, None),
            "XMP sync off"
        );
        assert_eq!(
            shown(&shot.raw, &shot.sidecar, true),
            (4, Some(ImageFlag::Reject)),
            "the camera's stars still show; -1 is not a star rating"
        );
        assert_eq!(load_sidecar(&shot.sidecar).flag, Some(ImageFlag::Reject));
    }

    #[test]
    fn removed_reject_does_not_come_back_from_xmp() {
        let shot = camera_rated("4");
        fs::write(&shot.xmp, xmp_packet("-1")).unwrap();
        assert_eq!(
            shown(&shot.raw, &shot.sidecar, true).1,
            Some(ImageFlag::Reject)
        );

        // Unflagged with XMP sync off, so the .xmp still says -1.
        set_flag(&shot.raw, None, None);
        assert_eq!(xmp_rating(&shot.xmp), "-1");
        assert_eq!(shown(&shot.raw, &shot.sidecar, true), (4, None));

        // Same for a reject cleared by giving the photo stars.
        let shot = camera_rated("4");
        fs::write(&shot.xmp, xmp_packet("-1")).unwrap();
        assert_eq!(
            shown(&shot.raw, &shot.sidecar, true).1,
            Some(ImageFlag::Reject)
        );
        set_rating(&shot.raw, 2, None);
        assert_eq!(shown(&shot.raw, &shot.sidecar, true), (2, None));
    }

    #[test]
    fn stars_clear_a_reject_but_zero_stars_do_not() {
        let shot = camera_rated("4");
        set_flag(&shot.raw, Some(ImageFlag::Reject), Some(true));
        set_rating(&shot.raw, 0, Some(true));
        assert_eq!(
            shown(&shot.raw, &shot.sidecar, true),
            (0, Some(ImageFlag::Reject))
        );
        assert_eq!(xmp_rating(&shot.xmp), "-1");

        set_rating(&shot.raw, 5, Some(true));
        assert_eq!(shown(&shot.raw, &shot.sidecar, true), (5, None));
        assert_eq!(xmp_rating(&shot.xmp), "5");
    }

    #[test]
    fn a_virtual_copy_never_rejects_the_original() {
        let shot = camera_rated("4");
        let copy = format!("{}?vc=abc123", path_str(&shot.raw));
        let copy_sidecar = shot.dir.path().join("DSC00001.ARW.abc123.rrdata");

        update_metadata(std::slice::from_ref(&copy), Some(true), |m| {
            apply_user_flag(m, Some(ImageFlag::Reject))
        })
        .unwrap();
        assert_eq!(load_sidecar(&copy_sidecar).flag, Some(ImageFlag::Reject));
        assert!(!shot.xmp.exists());
        assert_eq!(shown(&shot.raw, &shot.sidecar, true).1, None);

        // The original's reject isn't undone by writes from the copy...
        set_flag(&shot.raw, Some(ImageFlag::Reject), Some(true));
        update_metadata(std::slice::from_ref(&copy), Some(true), |m| {
            apply_user_flag(m, None);
            apply_user_rating(m, 3);
        })
        .unwrap();
        assert_eq!(xmp_rating(&shot.xmp), "-1");
        assert_eq!(
            shown(&shot.raw, &shot.sidecar, true).1,
            Some(ImageFlag::Reject)
        );

        // ...and isn't copied onto a copy that was never flagged.
        let fresh_copy_sidecar = shot.dir.path().join("DSC00001.ARW.def456.rrdata");
        assert_eq!(shown(&shot.raw, &fresh_copy_sidecar, true).1, None);
        assert!(load_sidecar(&fresh_copy_sidecar).flag.is_none());
    }

    #[test]
    fn lightroom_reject_imports_as_a_reject_flag() {
        let shot = camera_rated("4");
        let lr_xmp = shot.dir.path().join("lightroom.xmp");
        fs::write(
            &lr_xmp,
            r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmp:Rating="-1"/></rdf:RDF></x:xmpmeta>"#,
        )
        .unwrap();

        let imported =
            import_xmp_adjustments_to_sidecar(&path_str(&shot.raw), &lr_xmp, None).unwrap();
        assert_eq!(imported.metadata.flag, Some(ImageFlag::Reject));
        assert!(
            !imported.metadata.rating_is_explicit,
            "-1 is not a star rating"
        );
        assert_eq!(
            shown(&shot.raw, &shot.sidecar, false),
            (4, Some(ImageFlag::Reject))
        );
    }
}

#[cfg(test)]
mod lens_policy_version_tests {
    use super::{import_xmp_adjustments_to_sidecar_with_draft, normalize_lens_policy_version};
    use crate::app::settings::AppSettings;
    use crate::metadata::sidecar::ImageMetadata;
    use serde_json::Value;

    #[test]
    fn first_tone_import_uses_fresh_policy_but_saved_and_explicit_lens_recipes_keep_their_policy() {
        for (enabled, saved, explicit_lens) in [
            (true, false, false),
            (false, false, false),
            (true, true, false),
            (true, false, true),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let raw = dir.path().join("photo.ARW");
            let sidecar = dir.path().join("photo.ARW.rrdata");
            let xmp = dir.path().join("photo.xmp");
            let bytes =
                crate::metadata::exif_processing::rating_samples::sony_arw(true, Some("4"), None);
            std::fs::write(&raw, &bytes).unwrap();
            if saved {
                let saved_recipe = ImageMetadata {
                    adjustments: serde_json::json!({"lensCorrectionMode":"manual","contrast":20}),
                    ..Default::default()
                };
                std::fs::write(&sidecar, serde_json::to_vec(&saved_recipe).unwrap()).unwrap();
                let restored = crate::metadata::sidecar::load_sidecar(&sidecar);
                assert_eq!(restored.adjustments, saved_recipe.adjustments);
            }
            let lens = if explicit_lens {
                r#"crs:LensProfileEnable="1""#
            } else {
                ""
            };
            std::fs::write(&xmp, format!(r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/" crs:Exposure2012="+1.25" {lens}/></rdf:RDF></x:xmpmeta>"#)).unwrap();
            let settings = AppSettings {
                auto_lens_correction_on_new_raws: Some(enabled),
                ..Default::default()
            };
            let result = import_xmp_adjustments_to_sidecar_with_draft(
                raw.to_str().unwrap(),
                &xmp,
                None,
                None,
                &settings,
            )
            .unwrap();
            assert_eq!(std::fs::read(&raw).unwrap(), bytes);
            let recipe = result.metadata.adjustments;
            if saved {
                assert_eq!(recipe["lensCorrectionMode"], "manual");
                assert_eq!(recipe["contrast"], 20);
                assert!(recipe.get("cameraLensCorrectionVersion").is_none());
            } else if explicit_lens {
                assert_eq!(recipe["lensCorrectionMode"], "auto");
                assert_eq!(recipe["cameraLensCorrectionVersion"], 0);
            } else if enabled {
                assert_eq!(recipe["lensCorrectionMode"], "auto");
                assert_eq!(recipe["cameraLensCorrectionVersion"], 1);
            } else {
                assert!(recipe.get("lensCorrectionMode").is_none());
                assert!(recipe.get("cameraLensCorrectionVersion").is_none());
            }
        }
    }

    #[test]
    fn batch_merge_matches_the_shared_legacy_camera_policy_contract() {
        let contract: Value = serde_json::from_str(include_str!(
            "../../../rapidroom/validation/lens-policy-version-cases.json"
        ))
        .unwrap();
        for case in contract["cases"].as_array().unwrap() {
            let mut merged = case["target"].clone();
            merged
                .as_object_mut()
                .unwrap()
                .extend(case["source"].as_object().unwrap().clone());
            let mut ordinary = merged.clone();
            ordinary
                .as_object_mut()
                .unwrap()
                .remove("cameraLensCorrectionVersion");
            normalize_lens_policy_version(
                &case["target"],
                &case["source"],
                &mut merged,
                case["amount"].as_f64().unwrap(),
            );
            if case["expected_version"].is_null() {
                assert!(
                    merged.get("cameraLensCorrectionVersion").is_none(),
                    "{}",
                    case["name"]
                );
            } else {
                assert_eq!(
                    merged["cameraLensCorrectionVersion"], case["expected_version"],
                    "{}",
                    case["name"]
                );
            }
            merged
                .as_object_mut()
                .unwrap()
                .remove("cameraLensCorrectionVersion");
            assert_eq!(
                merged, ordinary,
                "Version normalization changed numeric/control payload: {}",
                case["name"]
            );
        }
    }
}

#[cfg(test)]
mod photo_stack_virtual_copy_tests {
    use super::*;
    use crate::library::file_ops::card_mode_test_support::{CardMode, folders};
    use crate::library::file_ops::duplicate_file_on_disk;

    #[test]
    fn duplicate_copies_edits_but_never_joins_the_source_stack() {
        let _mode = CardMode::off();
        let f = folders();
        let a = f.library.join("one.jpg");
        let b = f.library.join("two.jpg");
        fs::write(&a, b"fixture").unwrap();
        fs::write(&b, b"fixture").unwrap();
        crate::library::photo_stacks::edit_photo_stack_on_disk(
            vec![
                a.to_string_lossy().into_owned(),
                b.to_string_lossy().into_owned(),
            ],
            crate::library::photo_stacks::StackAction::Stack,
        )
        .unwrap();
        let (_, sidecar) = parse_virtual_path(&a.to_string_lossy());
        update_sidecar(&sidecar, |m| {
            m.rating = 4;
            m.adjustments = serde_json::json!({"exposure":1.25});
        })
        .unwrap();
        let before = fs::read(&sidecar).unwrap();
        let copy = duplicate_file_on_disk(a.to_str().unwrap()).unwrap();
        let (_, destination) = parse_virtual_path(&copy);
        let value: Value = serde_json::from_slice(&fs::read(destination).unwrap()).unwrap();
        assert!(value.get("stack").is_none());
        assert_eq!(value["rating"], 4);
        assert_eq!(value["adjustments"]["exposure"], 1.25);
        assert_eq!(fs::read(sidecar).unwrap(), before);
        assert_eq!(fs::read(copy).unwrap(), b"fixture");
    }

    #[test]
    fn creating_virtual_copy_clears_stack_but_preserves_other_metadata() {
        let _mode = CardMode::off();
        let f = folders();
        let a = f.library.join("one.jpg");
        let b = f.library.join("two.jpg");
        fs::write(&a, b"fixture").unwrap();
        fs::write(&b, b"fixture").unwrap();
        let paths: Vec<String> = [&a, &b]
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        crate::library::photo_stacks::edit_photo_stack_on_disk(
            paths.clone(),
            crate::library::photo_stacks::StackAction::Stack,
        )
        .unwrap();
        let (_, source_sidecar) = parse_virtual_path(&paths[0]);
        let mut value: Value =
            serde_json::from_str(&fs::read_to_string(&source_sidecar).unwrap()).unwrap();
        value["adjustments"] = serde_json::json!({"exposure":1.25});
        value["futureField"] = serde_json::json!({"preserved":true});
        fs::write(&source_sidecar, serde_json::to_vec(&value).unwrap()).unwrap();
        let copy = create_virtual_copy_on_disk(&paths[0]).unwrap();
        let (_, copied_sidecar) = parse_virtual_path(&copy);
        let copied: Value =
            serde_json::from_str(&fs::read_to_string(&copied_sidecar).unwrap()).unwrap();
        assert!(copied.get("stack").is_none());
        assert_eq!(copied["adjustments"], value["adjustments"]);
        assert_eq!(copied["futureField"], value["futureField"]);
        assert!(
            crate::metadata::sidecar::load_sidecar(&source_sidecar)
                .stack
                .is_some()
        );
    }

    #[test]
    fn whole_stack_metadata_keeps_virtual_paths_in_single_and_mixed_selections() {
        let _mode = CardMode::off();
        let f = folders();
        let a = f.library.join("one.jpg");
        let b = f.library.join("two.jpg");
        fs::write(&a, b"fixture").unwrap();
        fs::write(&b, b"fixture").unwrap();
        let paths: Vec<String> = [&a, &b]
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        crate::library::photo_stacks::edit_photo_stack_on_disk(
            paths.clone(),
            crate::library::photo_stacks::StackAction::Stack,
        )
        .unwrap();
        let copy = create_virtual_copy_on_disk(&paths[0]).unwrap();
        let only_copy =
            crate::library::photo_stacks::metadata_paths(std::slice::from_ref(&copy)).unwrap();
        assert_eq!(only_copy, vec![copy.clone()]);
        update_metadata(&only_copy, None, |meta| apply_user_rating(meta, 3)).unwrap();
        update_metadata(&only_copy, None, |meta| {
            apply_user_flag(meta, Some(ImageFlag::Pick))
        })
        .unwrap();
        let (_, sidecar) = parse_virtual_path(&copy);
        let saved = crate::metadata::sidecar::load_sidecar(&sidecar);
        assert_eq!(saved.rating, 3);
        assert_eq!(saved.flag, Some(ImageFlag::Pick));
        let mixed = crate::library::photo_stacks::metadata_paths(&[copy.clone(), paths[0].clone()])
            .unwrap();
        assert_eq!(mixed.len(), 3);
        assert!(mixed.contains(&copy));
        assert!(mixed.contains(&paths[1]));
        update_metadata(&mixed, None, |meta| apply_user_rating(meta, 4)).unwrap();
        update_metadata(&mixed, None, |meta| {
            apply_user_flag(meta, Some(ImageFlag::Reject))
        })
        .unwrap();
        for path in mixed {
            let (_, sidecar) = parse_virtual_path(&path);
            let meta = crate::metadata::sidecar::load_sidecar(&sidecar);
            assert_eq!(meta.rating, 4);
            assert_eq!(meta.flag, Some(ImageFlag::Reject));
        }
    }
}

#[cfg(test)]
mod explicit_auto_lens_readonly_tests {
    use super::*;

    #[test]
    fn explicit_lens_resolution_never_writes_the_saved_recipe_or_source() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("photo.png");
        image::RgbImage::from_pixel(2, 1, image::Rgb([30, 60, 90]))
            .save(&source)
            .unwrap();
        let (_, sidecar) = parse_virtual_path(source.to_str().unwrap());
        let metadata = ImageMetadata {
            adjustments: serde_json::json!({"exposure":0.7,"lensDistortionAmount":37}),
            ..Default::default()
        };
        std::fs::write(&sidecar, serde_json::to_vec(&metadata).unwrap()).unwrap();
        let source_bytes = std::fs::read(&source).unwrap();
        let saved = std::fs::read(&sidecar).unwrap();
        let source_modified = source.metadata().unwrap().modified().unwrap();
        let sidecar_modified = sidecar.metadata().unwrap().modified().unwrap();
        let patch = resolve_auto_lens_query(&source, &sidecar, None, false).adjustments;
        assert_eq!(patch["lensCorrectionMode"], "auto");
        assert_eq!(patch["cameraLensCorrectionVersion"], 1);
        assert!(patch.get("exposure").is_none());
        assert!(patch.get("lensDistortionAmount").is_none());
        assert_eq!(std::fs::read(&source).unwrap(), source_bytes);
        assert_eq!(std::fs::read(&sidecar).unwrap(), saved);
        assert_eq!(
            source.metadata().unwrap().modified().unwrap(),
            source_modified
        );
        assert_eq!(
            sidecar.metadata().unwrap().modified().unwrap(),
            sidecar_modified
        );
    }

    #[test]
    fn query_default_lens_output_matches_existing_policy_without_healing_its_input() {
        let directory = tempfile::tempdir().unwrap();
        for exif in [
            serde_json::json!({"Make":"Canon","LensModel":"test","LongField":"z".repeat(900)}),
            Value::Null,
        ] {
            let old = directory.path().join("old.ARW");
            let new = directory.path().join("new.ARW");
            std::fs::write(&old, b"fixture").unwrap();
            std::fs::write(&new, b"fixture").unwrap();
            let (_, old_side) = parse_virtual_path(old.to_str().unwrap());
            let (_, new_side) = parse_virtual_path(new.to_str().unwrap());
            let bytes = serde_json::to_vec(&serde_json::json!({"version":1,"rating":0,"adjustments":{"exposure":0.7},"exif":exif,"future":"preserve"})).unwrap();
            serde_json::from_slice::<ImageMetadata>(&bytes).unwrap();
            std::fs::write(&old_side, &bytes).unwrap();
            std::fs::write(&new_side, &bytes).unwrap();
            let legacy = crate::metadata::exif_processing::get_rrexif_path(&new);
            std::fs::write(&legacy, r#"{"Make":"Legacy"}"#).unwrap();
            let old_legacy = crate::metadata::exif_processing::get_rrexif_path(&old);
            std::fs::write(&old_legacy, r#"{"Make":"Legacy"}"#).unwrap();
            let modified = new_side.metadata().unwrap().modified().unwrap();
            let legacy_modified = legacy.metadata().unwrap().modified().unwrap();
            let mut expected = ImageMetadata::default();
            apply_default_raw_lens_policy(
                &mut expected,
                &old,
                &old_side,
                &AppSettings {
                    auto_lens_correction_on_new_raws: Some(true),
                    ..Default::default()
                },
                None,
            );
            let actual = resolve_auto_lens_query(&new, &new_side, None, true);
            assert_eq!(actual.adjustments, expected.adjustments);
            assert_eq!(std::fs::read(&new_side).unwrap(), bytes);
            assert_eq!(new_side.metadata().unwrap().modified().unwrap(), modified);
            assert_eq!(std::fs::read(&legacy).unwrap(), br#"{"Make":"Legacy"}"#);
            assert_eq!(
                legacy.metadata().unwrap().modified().unwrap(),
                legacy_modified
            );
        }
    }
}

#[cfg(test)]
mod unreadable_sidecar_tests {
    use super::*;

    fn photo(dir: &Path) -> (PathBuf, PathBuf) {
        let source = dir.join("photo.jpg");
        fs::write(&source, b"not a real image").unwrap();
        let (_, sidecar) = parse_virtual_path(source.to_str().unwrap());
        (source, sidecar)
    }

    #[test]
    fn legacy_sidecar_without_version_or_rating_keeps_its_recipe_through_open_and_exif_refresh() {
        let dir = tempfile::tempdir().unwrap();
        let (source, sidecar) = photo(dir.path());
        fs::write(
            &sidecar,
            r#"{"adjustments":{"exposure":0.4,"contrast":12},"unknown":{"keep":true}}"#,
        )
        .unwrap();
        let before = fs::read(&sidecar).unwrap();
        let opened = crate::metadata::sidecar::load_sidecar_with_exif(&sidecar, &source);
        assert_eq!(opened.adjustments["exposure"], 0.4);
        assert_eq!(fs::read(&sidecar).unwrap(), before, "opening never writes");
        let exif = std::collections::HashMap::from([("Make".to_string(), "SONY".to_string())]);
        update_sidecar(&sidecar, |metadata| metadata.exif = Some(exif.clone())).unwrap();
        let saved: Value = serde_json::from_slice(&fs::read(&sidecar).unwrap()).unwrap();
        assert_eq!(saved["adjustments"]["exposure"], 0.4);
        assert_eq!(saved["adjustments"]["contrast"], 12);
        assert_eq!(saved["exif"]["Make"], "SONY");
        assert_eq!(saved["version"], 1);
        assert_eq!(saved["rating"], 0);
        assert_eq!(saved["unknown"], serde_json::json!({"keep":true}));
    }

    #[test]
    fn write_before_first_read_preserves_unreadable_sidecars() {
        let dir = tempfile::tempdir().unwrap();
        for (index, bytes) in [
            br#"{"adjustments":{"exposure":1},"exif":{"Make":5}}"#.as_slice(),
            br#"{"adjustments": {"exposure": 1}, "#.as_slice(),
            b"[1,2,3]".as_slice(),
            &[0xff, 0xfe, 0x7b],
        ]
        .into_iter()
        .enumerate()
        {
            let sidecar = dir.path().join(format!("unopened-{index}.jpg.rrdata"));
            fs::write(&sidecar, bytes).unwrap();
            assert!(set_sidecar_flag_for_test(&sidecar).is_err());
            assert_eq!(fs::read(&sidecar).unwrap(), bytes);
        }
    }

    #[test]
    fn unreadable_sidecar_is_never_overwritten_until_its_bytes_change() {
        let dir = tempfile::tempdir().unwrap();
        let (source, sidecar) = photo(dir.path());
        for bytes in [
            br#"{"adjustments":{"exposure":1},"exif":{"Make":5}}"#.as_slice(),
            br#"{ "adjustments": {"exposure": 1}, "#.as_slice(),
            b"[1,2,3]".as_slice(),
            &[0xff, 0xfe, 0x7b],
        ] {
            fs::write(&sidecar, bytes).unwrap();
            let loaded = crate::metadata::sidecar::load_sidecar_with_exif(&sidecar, &source);
            assert!(loaded.adjustments.is_null(), "reads fall back to defaults");
            assert!(update_sidecar(&sidecar, |m| m.rating = 3).is_err());
            assert!(set_sidecar_flag_for_test(&sidecar).is_err());
            assert_eq!(fs::read(&sidecar).unwrap(), bytes, "original bytes kept");
            fs::write(
                &sidecar,
                r#"{"version":1,"rating":0,"adjustments":{"exposure":2}}"#,
            )
            .unwrap();
            assert!(update_sidecar(&sidecar, |m| m.rating = 3).is_ok());
            assert_eq!(crate::metadata::sidecar::load_sidecar(&sidecar).rating, 3);
        }
    }

    fn set_sidecar_flag_for_test(sidecar: &Path) -> std::io::Result<()> {
        let _guard = lock_sidecar(sidecar)?;
        write_file_atomically_unmerged(sidecar, b"{}")
    }

    #[test]
    fn a_blank_sidecar_is_ordinary_defaults_and_stays_writable() {
        let dir = tempfile::tempdir().unwrap();
        let (_, sidecar) = photo(dir.path());
        fs::write(&sidecar, "  \n").unwrap();
        assert!(
            crate::metadata::sidecar::load_sidecar(&sidecar)
                .adjustments
                .is_null()
        );
        assert!(update_sidecar(&sidecar, |m| m.rating = 2).is_ok());
    }
}
