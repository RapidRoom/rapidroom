//! RapidRoom-only sidecar features, split out of upstream's `library::sidecars`: XMP sidecar
//! import, raw lens-default policy, compare recipes, develop/JPEG metadata saves, batch-analysis
//! publication and draft virtual copies. `library::sidecars` re-exports everything here, so
//! callers and command registrations keep using `library::sidecars::*`.

use super::*;
use crate::decode::formats::{is_supported_image_file, is_video_file};
use crate::library::file_ops::{ensure_card_tree_writable, write_file_atomic_unmerged};
use crate::library::preset_application::without_overwritten_styles;
use crate::library::preset_converter;
use crate::library::rapidroom_arrived_saves::{AutoCommand, ImportCommand, note_given, note_newer};
use crate::library::rapidroom_batch_undo::in_import;
use crate::library::rapidroom_copy_numbers::{COPY_NUMBER_KEY, number_new_copies};
use crate::library::rapidroom_history::{append_saved_step, write_requested_history};
use crate::library::rapidroom_moved_photos::{self as moved_photos, Since};
use crate::metadata::sidecar::{
    lock_sidecar, sidecar_document, update_sidecar_file as update_sidecar,
};
use crate::metadata::xmp::{
    extract_xmp_label, extract_xmp_rating, extract_xmp_tags, is_xmp_sidecar_path,
    merge_xmp_metadata_fields, resolve_xmp_path,
};
use crate::render::rapidroom_color_fit::{COLOR_FIT_KEY, mark_unedited};
use serde::{Deserialize, Serialize};
use serde_json::Map;
use std::collections::HashMap;
use std::io::Read;
use tauri::Emitter;

#[derive(Debug)]
pub(super) struct ImportedXmpSidecar {
    pub(super) sidecar_path: PathBuf,
    pub(super) metadata: ImageMetadata,
    pub(super) not_transferred: Vec<&'static str>,
    pub(super) adjustments_applied: bool,
    pub(super) metadata_applied: bool,
    pub(super) already_applied: bool,
    pub(super) draft_preserved: bool,
    pub(super) settings_report: crate::integrations::lightroom_report::Report,
    pub(super) unchanged: bool,
    pub(super) brush_table_refusals: Vec<crate::integrations::lightroom_masks::BrushTableRefusal>,
    pub(super) mask_failures: Vec<crate::integrations::lightroom_masks::MaskFailure>,
    /// The sidecar already had an Auto parameter object, and this import put
    /// that object back. A later EXIF hydrate must not rebuild it.
    pub(super) kept_stored_auto_profile: bool,
    /// The edit that the import changed, for its History step.
    pub(super) adjustments_before: Value,
}

pub(super) const NO_SUPPORTED_XMP_CONTENT_ERROR: &str =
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
    unsaved: Option<UnsavedDraft>,
}

/// Comes with an Editor draft that is not in the photo's file yet.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnsavedDraft {
    pub(super) history: Option<Value>,
    pub(super) batches: Option<Vec<BatchMark>>,
}

/// What the Editor shows of a photo when an import begins.
pub(super) struct ImportDraft<'a> {
    pub(super) adjustments: &'a Value,
    pub(super) unsaved: Option<&'a UnsavedDraft>,
}

impl ImportDraft<'_> {
    /// The draft is saved as an edit of its own, so that Undo of the import (#1184) ends there. Not
    /// synced: that would write into the `.xmp` that is read here.
    fn save(&self, path: &str, sidecar: &Path) -> Result<Option<String>, String> {
        let Some(unsaved) = self.unsaved else {
            return Ok(None);
        };
        let marks = unsaved.batches.as_deref().unwrap_or_default();
        let history = unsaved.history.clone();
        let history = history.map(|history| (self.adjustments.clone(), history));
        in_batch(marks, path, || {
            update_sidecar_file_with(
                sidecar,
                |metadata| metadata.adjustments = self.adjustments.clone(),
                |metadata| write_requested_history(sidecar, metadata, history),
            )
        })
        .map(|(_, warning)| warning)
    }
}

/// A virtual copy id in `IMG.ARW.<id>.rrdata`: six lowercase hex characters
/// from RapidRoom, or a full UUID from the Lightroom catalog importer.
pub fn is_virtual_copy_id(id: &str) -> bool {
    (id.len() == 6 && id.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')))
        || (id.len() == 36 && Uuid::parse_str(id).is_ok())
}

pub fn resolve_lens_params_in_adjustments(
    adjustments: &mut Value,
    exif_data: &Option<HashMap<String, String>>,
    exif_stamp: &Option<(u128, u64)>,
    lens_db: Option<&crate::adjustments::lens_correction::LensDatabase>,
    source_path: &Path,
) {
    if adjustments["lensCorrectionMode"] == "auto"
        && let (Some(db), Some(stored)) = (lens_db, exif_data)
    {
        // Data stored before the file changed can name the old lens.
        let exif = crate::metadata::exif_processing::current_exif(source_path, stored, exif_stamp);
        let exif = exif.as_deref().unwrap_or(stored);
        if let Some((maker, model)) =
            crate::adjustments::lens_correction::lens_identity_from_exif(db, exif, adjustments)
        {
            adjustments["lensMaker"] = serde_json::json!(maker);
            adjustments["lensModel"] = serde_json::json!(model);
        }
    }
}

pub(super) fn find_matching_xmp_sidecar(path: &str) -> Option<PathBuf> {
    let (source_path, _) = parse_virtual_path(path);
    resolve_xmp_path(&source_path)
}

pub(super) fn find_matching_xmp_sidecars_recursive(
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

pub(super) fn merge_imported_adjustments(existing: &mut Value, imported: Value) {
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
pub(super) fn import_xmp_adjustments_to_sidecar(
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

/// With a draft that is not saved yet and has no History.
#[cfg(test)]
pub(super) fn import_xmp_adjustments_to_sidecar_with_draft(
    path: &str,
    xmp_path: &Path,
    lens_db: Option<&crate::adjustments::lens_correction::LensDatabase>,
    pending_adjustments: Option<&Value>,
    settings: &AppSettings,
) -> Result<ImportedXmpSidecar, String> {
    let unsaved = UnsavedDraft::default();
    let draft = pending_adjustments.map(|adjustments| ImportDraft {
        adjustments,
        unsaved: Some(&unsaved),
    });
    import_xmp_edit(path, xmp_path, lens_db, draft.as_ref(), settings, &[])
        .map(|(imported, _)| imported)
}

/// Writes the edit of an `.xmp` into the photo's file as part of `batches`, which can undo it. Also
/// returns a warning when the draft was saved without its History.
pub(super) fn import_xmp_edit(
    path: &str,
    xmp_path: &Path,
    lens_db: Option<&crate::adjustments::lens_correction::LensDatabase>,
    draft: Option<&ImportDraft>,
    settings: &AppSettings,
    batches: &[BatchMark],
) -> Result<(ImportedXmpSidecar, Option<String>), String> {
    let pending_adjustments = draft.map(|draft| draft.adjustments);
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
    let settings_report = crate::integrations::lightroom_report::settings_report_for_image(
        &xmp_content,
        &converted_preset,
        &source_path,
    );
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
        let imported = ImportedXmpSidecar {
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
            adjustments_before: Value::Null,
        };
        return Ok((imported, None));
    }
    if let Some(pending) = pending_adjustments
        && !pending.is_object()
    {
        return Err("Pending editor adjustments must be an object".to_string());
    }
    let draft_preserved = !has_supported_adjustments && pending_adjustments.is_some();
    let will_write = has_supported_adjustments || has_supported_metadata || draft_preserved;
    let fallback_exif = has_supported_adjustments
        .then(|| crate::metadata::exif_processing::read_exif_for_query(&sidecar_path, &source_path))
        .flatten();
    let mut kept_stored_auto_profile = false;

    let mut adjustments_before = Value::Null;
    let warning = match draft.filter(|_| will_write) {
        Some(draft) => draft.save(path, &sidecar_path)?,
        None => None,
    };

    let mut apply_xmp_import = |metadata: &mut ImageMetadata| {
        if has_supported_adjustments {
            if metadata.exif.is_none() {
                metadata.exif = fallback_exif.clone();
            }
            let mut saved = metadata.clone();
            apply_fresh_raw_defaults(&mut saved, &source_path, &sidecar_path, settings, lens_db);
            adjustments_before = saved.adjustments;
            if let Some(pending) = pending_adjustments {
                metadata.adjustments = pending.clone();
            }
            // Captured before fresh defaults invent a profile. A later Auto import
            // must not replace coefficients that were already resolved.
            let stored_auto = stored_auto_profile(&metadata.adjustments);
            apply_fresh_raw_defaults(metadata, &source_path, &sidecar_path, settings, lens_db);
            let before = metadata.adjustments.clone();
            let imported = converted_preset.adjustments.clone();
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
                // The camera match already contains the camera's compensation, so a raw that was
                // never edited must not get it back through its default match.
                if imported.get("cameraMatch").is_none() {
                    metadata.adjustments["cameraMatch"] = Value::Bool(false);
                }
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
                    resolve_unresolved_auto_lens(metadata, &source_path, &sidecar_path, lens_db);
                }
            } else {
                resolve_lens_params_in_adjustments(
                    &mut metadata.adjustments,
                    &metadata.exif,
                    &metadata.exif_stamp,
                    lens_db,
                    &source_path,
                );
            }
        }
        let preserved_adjustments =
            (!has_supported_adjustments).then(|| std::mem::take(&mut metadata.adjustments));
        let before = metadata.clone();
        merge_xmp_metadata_fields(&xmp_content, metadata);
        given_values::keep(path, &before, metadata);
        if let Some(preserved) = preserved_adjustments {
            metadata.adjustments = preserved;
        }
    };

    let metadata = if will_write {
        let imported = &converted_preset.adjustments;
        let edit_styles = |record: &Value, saved: &ImageMetadata| {
            without_overwritten_styles(record, imported, &saved.adjustments)
        };
        in_import(batches, path, || {
            update_sidecar_file_and_styles_with(
                &sidecar_path,
                edit_styles,
                apply_xmp_import,
                |_| (),
            )
        })?
        .0
    } else {
        let mut metadata = crate::metadata::sidecar::try_load_sidecar(&sidecar_path)
            .map_err(|error| error.to_string())?;
        apply_xmp_import(&mut metadata);
        metadata
    };

    let imported = ImportedXmpSidecar {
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
        adjustments_before,
    };
    Ok((imported, warning))
}

/// The import as one step of the photo's saved History.
pub(super) fn record_xmp_import(path: &str, imported: &ImportedXmpSidecar) -> Option<String> {
    if !imported.adjustments_applied {
        return None;
    }
    let (before, after) = (&imported.adjustments_before, &imported.metadata.adjustments);
    append_saved_step(path, before, after, "Import XMP Adjustments", Actor::User).err()
}

/// Completes an import that is written, and records its History step also when that fails: the
/// file then holds the import as it was first written. The second result is the step's warning.
pub(super) fn finish_xmp_import(
    path: &str,
    imported: &mut ImportedXmpSidecar,
    lens_db: Option<&crate::adjustments::lens_correction::LensDatabase>,
    batches: &[BatchMark],
) -> (Result<(), String>, Option<String>) {
    let hydrated = hydrate_imported_xmp_exif(path, imported, lens_db, batches);
    (hydrated, record_xmp_import(path, imported))
}

pub(super) fn hydrate_imported_xmp_exif(
    path: &str,
    imported: &mut ImportedXmpSidecar,
    lens_db: Option<&crate::adjustments::lens_correction::LensDatabase>,
    batches: &[BatchMark],
) -> Result<(), String> {
    if !imported.adjustments_applied {
        return Ok(());
    }
    // Keep the single-photo import's existing EXIF/lens resolution without
    // invoking ordinary autosave, which would sync into the incoming XMP.
    let (source_path, _) = parse_virtual_path(path);
    let saved = crate::metadata::sidecar::load_to_write(&imported.sidecar_path)
        .map_err(|error| error.to_string())?;
    let exif = crate::metadata::sidecar::with_exif(saved, &source_path).exif;
    let kept_stored_auto_profile = imported.kept_stored_auto_profile;
    let hydrate = |metadata: &mut ImageMetadata| {
        if metadata.exif.is_none() {
            metadata.exif = exif;
        }
        // Rebuilding a restored profile replaces saved coefficients with a fresh
        // database lookup. EXIF is still attached above.
        if !kept_stored_auto_profile {
            resolve_lens_params_in_adjustments(
                &mut metadata.adjustments,
                &metadata.exif,
                &metadata.exif_stamp,
                lens_db,
                &source_path,
            );
        }
    };
    imported.metadata = in_import(batches, path, || {
        update_sidecar(&imported.sidecar_path, hydrate)
    })?;
    Ok(())
}

#[tauri::command]
pub async fn import_xmp_adjustments_for_image(
    path: String,
    xmp_path: Option<String>,
    pending_adjustments: Option<Value>,
    unsaved_draft: Option<UnsavedDraft>,
    batches: Option<Vec<BatchMark>>,
    app_handle: AppHandle,
) -> Result<XmpImageImportResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app_handle.state::<AppState>();
        import_xmp_adjustments_for_image_blocking(
            path,
            xmp_path,
            pending_adjustments,
            unsaved_draft,
            &batches.unwrap_or_default(),
            app_handle.clone(),
            &state,
        )
    })
    .await
    .map_err(|error| error.to_string())?
}

fn import_xmp_adjustments_for_image_blocking(
    path: String,
    xmp_path: Option<String>,
    pending_adjustments: Option<Value>,
    unsaved_draft: Option<UnsavedDraft>,
    batches: &[BatchMark],
    app_handle: AppHandle,
    state: &tauri::State<'_, AppState>,
) -> Result<XmpImageImportResult, String> {
    let since = moved_photos::now();
    let _import = given_values::import_begins();
    let _order = ImportCommand::new();
    ensure_card_writable_for_paths(&[&path])?;
    let settings = load_settings(app_handle.clone()).unwrap_or_default();
    let lens_db = crate::adjustments::lens_correction::database();
    let draft = pending_adjustments.as_ref().map(|adjustments| ImportDraft {
        adjustments,
        unsaved: unsaved_draft.as_ref(),
    });
    let (imported, xmp_path) = since
        .write(&path, |path| {
            let xmp_path = xmp_path
                .map(PathBuf::from)
                .or_else(|| find_matching_xmp_sidecar(path))
                .ok_or_else(|| {
                    "No matching XMP sidecar was found next to this image.".to_string()
                })?;
            let (mut imported, warning) =
                import_xmp_edit(path, &xmp_path, lens_db, draft.as_ref(), &settings, batches)?;
            emit_warning(&app_handle, path, warning);
            let (finished, warning) = finish_xmp_import(path, &mut imported, lens_db, batches);
            emit_warning(&app_handle, path, warning);
            finished.map(|()| (imported, xmp_path))
        })?
        .ok_or(PHOTO_GONE)?;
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
        queue_import_thumbnail_refresh(path, app_handle.clone(), state);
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

const PHOTO_GONE: &str = "The photo was moved or deleted meanwhile";

/// One photo of a folder import, under the name it has now. A rename, move or delete goes in between
/// two photos: waiting for thousands of them could take minutes. `listed` is its XMP file at the start.
/// It is only looked up again when needed: for a JPEG, that reads the whole folder after each save.
pub(super) fn import_in_turn<R>(
    since: Since,
    path: &str,
    listed: &Path,
    import: impl FnOnce(&str, &Path) -> Result<R, String>,
) -> Result<R, String> {
    let imported = since.write(path, |now| {
        if now == path && listed.is_file() {
            return import(now, listed);
        }
        let xmp_path = resolve_xmp_path(Path::new(now)).ok_or("The XMP sidecar is gone")?;
        import(now, &xmp_path)
    })?;
    imported.ok_or_else(|| PHOTO_GONE.into())
}

#[tauri::command]
pub async fn import_matching_xmp_sidecars_in_folder(
    folder_path: String,
    pending_draft: Option<XmpEditorDraft>,
    batches: Option<Vec<BatchMark>>,
    app_handle: AppHandle,
) -> Result<XmpSidecarImportResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let folder = PathBuf::from(&folder_path);
        if !folder.is_dir() {
            return Err(format!("Folder not found: {}", folder.display()));
        }
        ensure_card_tree_writable(&folder)?;

        let _import = given_values::import_begins();
        let _order = ImportCommand::new();
        let listing = crate::library::rapidroom_file_actions::begin(&[&folder])?;
        let (matches, skipped, traversal_failures) = find_matching_xmp_sidecars_recursive(&folder);
        let since = moved_photos::now();
        drop(listing);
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
        let batches = batches.unwrap_or_default();

        for (index, (path, xmp_path)) in matches.into_iter().enumerate() {
            let path_string = path.to_string_lossy().to_string();
            let pending = pending_draft
                .as_ref()
                .filter(|draft| draft.path == path_string)
                .map(|draft| ImportDraft {
                    adjustments: &draft.adjustments,
                    unsaved: draft.unsaved.as_ref(),
                });
            let import = |path: &str, xmp: &Path| {
                let (imported, warning) =
                    import_xmp_edit(path, xmp, lens_db, pending.as_ref(), &settings, &batches)?;
                emit_warning(&app_handle, path, warning);
                let warning = record_xmp_import(path, &imported);
                emit_warning(&app_handle, path, warning);
                Ok((imported, path.to_string()))
            };
            match import_in_turn(since, &path_string, &xmp_path, import) {
                Ok((imported, path_now)) => {
                    if imported.already_applied {
                        result.already_applied_paths.push(path_string.clone());
                    }
                    if imported.draft_preserved {
                        result.preserved_draft_paths.push(path_string.clone());
                        let state = app_handle.state::<AppState>();
                        queue_import_thumbnail_refresh(path_now, app_handle.clone(), &state);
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
                        "Failed to import the Lightroom XMP sidecar of {}: {}",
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
        // For the window, which has the names of now.
        for paths in [
            &mut result.imported_paths,
            &mut result.adjustments_imported_paths,
            &mut result.already_applied_paths,
            &mut result.preserved_draft_paths,
            &mut result.unchanged_paths,
        ] {
            *paths = since.paths_now(paths);
        }
        for photo in &mut result.not_transferred {
            photo.path = since.path_now(&photo.path);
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

                run_batch_workers(imported_paths.iter(), |path| {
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

pub(super) fn read_analysis_sidecar(path: &Path) -> Result<Value, String> {
    let value = sidecar_document(path).map_err(|e| e.to_string())?;
    if !value.is_object() {
        return Err("Invalid photo metadata".into());
    }
    Ok(value)
}

pub(super) fn snapshot_analysis_sidecar(path: &Path) -> Result<Value, String> {
    let _guard = lock_sidecar(path).map_err(|e| e.to_string())?;
    read_analysis_sidecar(path)
}

/// The bytes of a photo and the hash that `publish_analyzed_adjustments` compares. A video stays
/// unread, because ffmpeg opens it itself: its size and time stand for it.
pub(super) fn read_for_analysis(source: &Path) -> std::io::Result<(Vec<u8>, blake3::Hash)> {
    if is_video_file(source) {
        return Ok((Vec::new(), video_hash(source)));
    }
    let bytes = fs::read(source)?;
    let hash = blake3::hash(&bytes);
    Ok((bytes, hash))
}

fn video_hash(source: &Path) -> blake3::Hash {
    let stamp = crate::metadata::exif_cache::get_file_stamp(source);
    blake3::hash(format!("{stamp:?}").as_bytes())
}

fn photo_hash(source: &Path) -> std::io::Result<blake3::Hash> {
    let mut file = fs::File::open(source)?;
    let mut hasher = blake3::Hasher::new();
    let mut buffer = [0; 128 * 1024];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            return Ok(hasher.finalize());
        }
        hasher.update(&buffer[..count]);
    }
}

/// `None` when a Reset that was asked for later is in the file already.
#[allow(clippy::too_many_arguments)]
pub(super) fn publish_analyzed_adjustments(
    sidecar: &Path,
    source: &Path,
    source_hash: blake3::Hash,
    snapshot: &Value,
    before: &Value,
    mut analyzed: ImageMetadata,
    auto: &AutoCommand,
    shown: impl Fn(&Value) -> Value,
) -> Result<Option<ImageMetadata>, String> {
    let stamp_before = crate::metadata::exif_cache::get_file_stamp(source);
    let hash = match is_video_file(source) {
        true => video_hash(source),
        false => photo_hash(source).map_err(|e| e.to_string())?,
    };
    let stamp_after = crate::metadata::exif_cache::get_file_stamp(source);
    if hash != source_hash || stamp_before != stamp_after {
        return Err("Skipped analysis because the source image changed".into());
    }

    let _guard = lock_sidecar(sidecar).map_err(|e| e.to_string())?;
    note_newer(sidecar, Some(auto)).map_err(|e| e.to_string())?;
    let mut noted = crate::library::rapidroom_batch_undo::note_batch_write(sidecar)
        .map_err(|e| e.to_string())?;
    let mut latest = read_analysis_sidecar(sidecar)?;
    let next = &mut analyzed.adjustments;
    if !auto.leave_newer(sidecar, &latest["adjustments"], next, shown) {
        return Ok(None);
    }
    // Analysis runs without either lock. Recheck its inputs before publishing,
    // and change only adjustments in the latest document, never a stale copy.
    if ["adjustments", "exif", "denoise"]
        .iter()
        .any(|key| latest.get(*key) != snapshot.get(*key))
    {
        return Err("Skipped analysis because the photo recipe changed".into());
    }
    if crate::metadata::exif_cache::get_file_stamp(source) != stamp_after {
        return Err("Skipped analysis because the source image changed".into());
    }
    latest["adjustments"] = analyzed.adjustments;
    if latest.get("exif").is_none_or(Value::is_null)
        && let Some(exif) = analyzed.exif
    {
        latest["exif"] = serde_json::to_value(exif).map_err(|e| e.to_string())?;
    }
    let metadata: ImageMetadata =
        serde_json::from_value(latest.clone()).map_err(|e| e.to_string())?;
    let bytes = serde_json::to_vec_pretty(&latest).map_err(|e| e.to_string())?;
    write_file_atomic_unmerged(sidecar, &bytes).map_err(|e| e.to_string())?;
    noted.wrote(&bytes);
    crate::library::rapidroom_arrived_saves::note_written(sidecar, before, &metadata.adjustments);
    crate::metadata::sidecar::note_rapidroom_sidecar_written(sidecar, &metadata);
    Ok(Some(metadata))
}

/// Serialize ordinary develop autosaves with JPEG culling Undo before reading
/// the sidecar, so a queued save merges into the restored culling state.
#[cfg(test)]
pub(crate) fn save_develop_metadata(
    source: &Path,
    sidecar: &Path,
    settings: &AppSettings,
    update: impl FnOnce(&mut ImageMetadata),
) -> Result<ImageMetadata, String> {
    save_develop_metadata_with_history(source, sidecar, settings, None, None, update)
        .map(|(metadata, _)| metadata)
}

/// `history` is the Editor's requested adjustments and its History document (#306); the
/// returned warning means the edit was saved but the `.rrhistory` companion was not.
pub(crate) fn save_develop_metadata_with_history(
    source: &Path,
    sidecar: &Path,
    settings: &AppSettings,
    history: Option<(Value, Value)>,
    record: Option<crate::metadata::history::Record>,
    update: impl FnOnce(&mut ImageMetadata),
) -> Result<(ImageMetadata, Option<String>), String> {
    let _guard = crate::library::jpeg_culling::action_guard()?;
    let before = std::cell::RefCell::new(None);
    let (metadata, warning) = crate::metadata::sidecar::update_sidecar_file_with(
        sidecar,
        |metadata| {
            if record.is_some() {
                before.replace(Some(metadata.adjustments.clone()));
            }
            update(metadata);
        },
        |metadata| {
            if let (Some(record), Some(previous)) = (record.as_ref(), before.take())
                && previous != metadata.adjustments
            {
                crate::metadata::history::record(
                    source,
                    sidecar,
                    &previous,
                    &metadata.adjustments,
                    record,
                );
            }
            crate::library::rapidroom_history::write_requested_history(sidecar, metadata, history)
        },
    )?;
    if settings.enable_xmp_sync.unwrap_or(false) {
        sync_metadata_to_xmp(
            source,
            sidecar,
            &metadata,
            settings.create_xmp_if_missing.unwrap_or(false),
        );
    }
    Ok((metadata, warning))
}

/// `xmp_sync` is `Some(create_if_missing)` when XMP sync is on.
#[cfg(test)]
pub(crate) fn update_metadata(
    paths: &[String],
    xmp_sync: Option<bool>,
    update: impl Fn(&mut ImageMetadata) + Sync,
) -> Result<(), String> {
    update_metadata_with_jpeg(
        paths,
        xmp_sync.map(|create| (create, XmpCullingUpdate::All)),
        false,
        update,
    )
    .and_then(|unsaved| all_saved(&unsaved, paths.len()))
}

/// A photo that could not be saved, while others of the same action were (#1194).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct UnsavedPhoto {
    pub path: String,
    pub reason: String,
}

/// Saves (or reads) every photo that it can and answers with the others. An error when none worked.
pub(crate) fn save_each(
    paths: &[String],
    save: impl Fn(&String) -> Result<(), String> + Sync,
) -> Result<Vec<UnsavedPhoto>, String> {
    // A drive that is gone would make every photo wait for its own error. A damaged or read-only
    // `.rrdata` says nothing about the next photo, so only photos that can't be reached count.
    const GIVE_UP_AFTER: usize = 32;
    let away_in_a_row = std::sync::Mutex::new((0, String::new()));
    let lock = || {
        away_in_a_row
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    };
    let unsaved: Vec<UnsavedPhoto> = paths
        .par_iter()
        .filter_map(|path| {
            let given_up = {
                let (count, reason) = &*lock();
                (*count >= GIVE_UP_AFTER).then(|| reason.clone())
            };
            let reason = match given_up {
                Some(reason) => reason,
                None => match save(path) {
                    Ok(()) => {
                        lock().0 = 0;
                        return None;
                    }
                    Err(reason) => {
                        if fs::metadata(parse_virtual_path(path).0).is_err() {
                            let mut away = lock();
                            *away = (away.0 + 1, reason.clone());
                        }
                        reason
                    }
                },
            };
            Some(UnsavedPhoto {
                path: path.clone(),
                reason,
            })
        })
        .collect();
    match unsaved.first() {
        Some(first) if unsaved.len() == paths.len() => Err(first.reason.clone()),
        _ => Ok(unsaved),
    }
}

/// For the assistant, which only knows done or failed.
#[cfg(any(test, feature = "mcp"))]
pub(crate) fn all_saved(unsaved: &[UnsavedPhoto], total: usize) -> Result<(), String> {
    match unsaved.first() {
        Some(first) => Err(format!(
            "Not saved: {} of {total} photos. {}",
            unsaved.len(),
            first.reason
        )),
        None => Ok(()),
    }
}

pub(super) fn update_metadata_with_jpeg(
    paths: &[String],
    xmp_sync: Option<(bool, XmpCullingUpdate)>,
    embed_jpeg: bool,
    update: impl Fn(&mut ImageMetadata) + Sync,
) -> Result<Vec<UnsavedPhoto>, String> {
    ensure_card_writable_for_paths(paths)?;
    save_each(paths, |path| {
        let (source_path, sidecar_path) = parse_virtual_path(path);
        if xmp_sync.is_some() {
            crate::metadata::xmp::adopt_changes(&source_path, &sidecar_path);
        }

        let metadata = update_sidecar(&sidecar_path, |metadata| {
            if embed_jpeg && crate::library::jpeg_culling::is_jpeg(&source_path) {
                // Preserve a camera rating before a reject replaces its embedded value with -1.
                metadata.rating =
                    crate::metadata::exif_processing::resolve_rating(&source_path, metadata);
            }
            update(metadata);
        })?;

        if let Some((create_xmp_if_missing, culling)) = xmp_sync {
            crate::metadata::xmp::rapidroom::sync_xmp_retaining_subjects(
                &source_path,
                &sidecar_path,
                &metadata,
                create_xmp_if_missing,
                culling,
                |_| true,
            );
        }
        Ok(())
    })
}

#[cfg(test)]
pub(crate) fn store_user_rating(sidecar_path: &Path, rating: u8) -> ImageMetadata {
    update_sidecar(sidecar_path, |metadata| apply_user_rating(metadata, rating)).unwrap()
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
    // A photo from 2.7 or later never goes back to an older policy with an older preset or copied edit.
    let kept = crate::adjustments::rapidroom_lens::lens_policy_version(target);
    let version = if replacing {
        let own = crate::adjustments::rapidroom_lens::lens_policy_version(source);
        if kept < 2 { own } else { own.max(kept) }
    } else {
        kept
    };
    if version > 0 {
        map.insert(
            "cameraLensCorrectionVersion".into(),
            serde_json::json!(version),
        );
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
        || !settings.develop_defaults.auto_lens_correction
    {
        return;
    }
    if metadata.exif.is_none() {
        metadata.exif =
            crate::metadata::exif_processing::read_exif_for_query(sidecar_path, source_path);
    }
    if !metadata.adjustments.is_object() {
        metadata.adjustments = default_adjustments(source_path);
    }
    metadata.adjustments["lensCorrectionMode"] = serde_json::json!("auto");
    metadata.adjustments["cameraLensCorrectionVersion"] =
        serde_json::json!(crate::adjustments::rapidroom_lens::LENS_POLICY_VERSION);
    resolve_lens_params_in_adjustments(
        &mut metadata.adjustments,
        &metadata.exif,
        &metadata.exif_stamp,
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
    } else if crate::render::adjustment_utils::is_unedited(&metadata.adjustments) {
        // Start values that an older version saved: nothing is edited, and the thumbnail shows it so.
        mark_unedited(&mut metadata.adjustments, source_path);
    }
}

pub(super) fn stored_auto_profile(adjustments: &Value) -> Option<Value> {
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

pub(super) fn restore_stored_auto_profile(adjustments: &mut Value, stored: &Value) {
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

pub(super) fn clear_lens_identity(adjustments: &mut Value) {
    let Some(map) = adjustments.as_object_mut() else {
        return;
    };
    map.remove("lensMaker");
    map.remove("lensModel");
    map.remove("lensDistortionParams");
}

pub(super) fn auto_resolution_matched(adjustments: &Value) -> bool {
    adjustments["lensMaker"]
        .as_str()
        .is_some_and(|maker| !maker.is_empty())
}

/// Resolve Auto at import time when the sidecar has no stored profile.
/// Imported enable flags and amounts are left as they are. A lens the
/// database does not support, and that has no embedded camera correction,
/// stays without a maker, model, or parameter object. Open and export do not
/// call this: a version-absent or version-0 Auto recipe cannot be told apart
/// from a pre-fix Lightroom import, and those recipes must stay as saved.
pub(super) fn resolve_unresolved_auto_lens(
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
    resolved["cameraLensCorrectionVersion"] =
        serde_json::json!(crate::adjustments::rapidroom_lens::LENS_POLICY_VERSION);
    resolve_lens_params_in_adjustments(
        &mut resolved,
        &metadata.exif,
        &metadata.exif_stamp,
        lens_db,
        source_path,
    );
    if auto_resolution_matched(&resolved)
        || metadata.exif.as_ref().is_some_and(|exif| {
            crate::adjustments::rapidroom_lens::validated_distortion(source_path, exif).is_some()
        })
        || crate::adjustments::lens_correction::has_embedded_profile(&source_path.to_string_lossy())
    {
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
    if crate::adjustments::rapidroom_lens::auto_policy_version(&metadata.adjustments) > 0 {
        if metadata.exif.is_none() {
            metadata.exif =
                crate::metadata::exif_processing::read_exif_for_query(sidecar_path, source_path);
        }
        resolve_lens_params_in_adjustments(
            &mut metadata.adjustments,
            &metadata.exif,
            &metadata.exif_stamp,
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

pub(super) fn resolve_auto_lens_query(
    source_path: &Path,
    sidecar_path: &Path,
    lens_db: Option<&crate::adjustments::lens_correction::LensDatabase>,
    fresh_defaults: bool,
) -> ImageMetadata {
    let mut metadata = ImageMetadata {
        exif: crate::metadata::exif_processing::read_exif_for_query(sidecar_path, source_path),
        // Read just now, so it is not read a second time.
        exif_stamp: crate::metadata::exif_cache::get_file_stamp(source_path),
        adjustments: if fresh_defaults {
            default_adjustments(source_path)
        } else {
            serde_json::json!({})
        },
        ..Default::default()
    };
    metadata.adjustments["lensCorrectionMode"] = serde_json::json!("auto");
    metadata.adjustments["cameraLensCorrectionVersion"] =
        serde_json::json!(crate::adjustments::rapidroom_lens::LENS_POLICY_VERSION);
    resolve_lens_params_in_adjustments(
        &mut metadata.adjustments,
        &metadata.exif,
        &metadata.exif_stamp,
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
            && settings.develop_defaults.auto_lens_correction
        {
            resolve_auto_lens_query(&source_path, &sidecar_path, lens_db, true)
        } else {
            ImageMetadata::default()
        };
        if let Some(patch) = metadata.adjustments.as_object_mut() {
            // Send the reset path the same selection and controls as the renderer.
            patch.retain(|key, _| {
                matches!(
                    key.as_str(),
                    "lensCorrectionMode"
                        | "lensMaker"
                        | "lensModel"
                        | "lensDistortionEnabled"
                        | "lensTcaEnabled"
                        | "lensVignetteEnabled"
                        | "lensDistortionAmount"
                        | "lensTcaAmount"
                        | "lensVignetteAmount"
                        | "cameraLensCorrectionVersion"
                )
            });
            metadata.adjustments
        } else {
            serde_json::json!({})
        }
    })
    .await
    .map_err(|error| error.to_string())
}

/// Read a recipe without XMP synchronization, repair, or any filesystem write.
/// Missing sidecars receive the same read-only fresh RAW defaults as the editor;
/// malformed existing sidecars refuse comparison instead of being misrepresented as empty.
#[tauri::command]
pub async fn read_compare_adjustments(
    path: String,
    app_handle: AppHandle,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let settings = load_settings(app_handle.clone()).unwrap_or_default();
        let lens_db = crate::adjustments::lens_correction::database();
        let (source_path, sidecar_path) = parse_virtual_path(&path);
        let mut metadata = read_sidecar_report_snapshot(&sidecar_path)?;
        apply_compare_defaults(&mut metadata, &source_path, &settings, lens_db);
        serde_json::to_value(metadata.adjustments).map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| error.to_string())?
}

pub(super) fn apply_compare_defaults(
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
    let saved_auto_recipe =
        crate::adjustments::rapidroom_lens::auto_policy_version(&metadata.adjustments) > 0;
    let auto_lens = crate::decode::formats::is_raw_file(source_path)
        && ((fresh && settings.develop_defaults.auto_lens_correction) || saved_auto_recipe);
    if !auto_lens {
        return;
    }
    if metadata.exif.is_none() {
        let source = source_path.to_string_lossy();
        let exif = if let Ok(file) =
            crate::decode::rapidroom_image_loader::RawFile::open_or_read(source_path)
        {
            crate::metadata::exif_processing::read_exif_data_in(&source, &file)
        } else {
            Default::default()
        };
        if !exif.is_empty() {
            metadata.exif = Some(exif);
            metadata.exif_stamp = crate::metadata::exif_cache::get_file_stamp(source_path);
        }
    }
    if !saved_auto_recipe {
        metadata.adjustments["lensCorrectionMode"] = serde_json::json!("auto");
        metadata.adjustments["cameraLensCorrectionVersion"] =
            serde_json::json!(crate::adjustments::rapidroom_lens::LENS_POLICY_VERSION);
    }
    resolve_lens_params_in_adjustments(
        &mut metadata.adjustments,
        &metadata.exif,
        &metadata.exif_stamp,
        lens_db,
        source_path,
    );
}

/// Writes a `.rrdata` that is not there yet. A full disk leaves no cut-off file behind: every
/// later edit of the photo would be refused because of it (#1195).
pub(super) fn create_sidecar(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    fill_or_remove(path, file, bytes)
}

pub(super) fn fill_or_remove(path: &Path, mut file: fs::File, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    written.inspect_err(|_| {
        let _ = fs::remove_file(path);
    })
}

/// Snapshot the active draft without flushing it over the source photo's sidecar.
/// Keep all other sidecar metadata, including fields introduced by newer versions.
pub(crate) fn create_virtual_copy_from_draft(
    path: &str,
    adjustments: Value,
) -> Result<String, String> {
    let (source, sidecar) = parse_virtual_path(path);
    ensure_card_writable(&source)?;
    if !source.is_file() {
        return Err("Virtual copy source is not a file".into());
    }
    let mut metadata = sidecar_document(&sidecar).map_err(|e| e.to_string())?;
    let object = metadata
        .as_object_mut()
        .ok_or("Invalid source sidecar metadata")?;
    object.insert("adjustments".into(), adjustments);
    object.remove(COPY_NUMBER_KEY);
    let bytes = serde_json::to_vec_pretty(&metadata).map_err(|e| e.to_string())?;
    for _ in 0..16 {
        let id = Uuid::new_v4().to_string()[..6].to_string();
        let copy = format!("{}?vc={id}", source.to_string_lossy());
        let (_, target) = parse_virtual_path(&copy);
        if crate::library::rapidroom_history::history_path(&target).exists() {
            continue;
        }
        match create_sidecar(&target, &bytes) {
            Ok(()) => {
                number_new_copies(&source, &[id]);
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
    let culling = if changes.get("colorLabel").is_some() {
        XmpCullingUpdate::AllWithLabelEdit
    } else {
        XmpCullingUpdate::All
    };
    for (key, value) in [
        ("rating", given_values::Value::Rating),
        ("flag", given_values::Value::Flag),
        ("colorLabel", given_values::Value::Label),
    ] {
        if changes.get(key).is_some() {
            given_values::note(value, paths);
        }
    }
    let unsaved = update_metadata_for_paths(paths, app, culling, |metadata| {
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
            let mut tags = metadata.legacy_tags().unwrap_or_default();
            tags.retain(|tag| !tag.starts_with(COLOR_TAG_PREFIX));
            if let Some(color) = color.as_str() {
                tags.push(format!("{COLOR_TAG_PREFIX}{color}"));
            }
            metadata.set_legacy_tags(tags);
        }
    })?;
    all_saved(&unsaved, paths.len())
}

pub(crate) fn save_metadata_and_update_thumbnail_blocking(
    path: String,
    adjustments: Value,
    history: Option<(Value, Value)>,
    record: crate::metadata::history::Record,
    arrived: &crate::library::rapidroom_arrived_saves::ArrivedSave,
    app_handle: AppHandle,
) -> Result<(ImageMetadata, Option<String>), String> {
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
    let mut dropped_ai_bases = Vec::new();
    let update = |current: &mut ImageMetadata| {
        if current.exif.is_none() {
            current.exif = exif;
        }
        had_ai_work = crate::ai::jobs::needs_generation(&current.adjustments, &source_path);
        let mut final_adjustments = adjustments;
        arrived.take_written(&mut final_adjustments);
        let dropped = crate::video::ai_maps::drop_clip_maps(&mut final_adjustments, &source_path);
        stripped_ai_results = source_id.as_ref().is_some_and(|source_id| {
            crate::ai::jobs::reconcile_ai_results(
                &mut final_adjustments,
                &current.adjustments,
                source_id,
                true,
            )
        }) || (dropped
            && crate::ai::jobs::has_ai_results(&final_adjustments));
        resolve_lens_params_in_adjustments(
            &mut final_adjustments,
            &current.exif,
            &current.exif_stamp,
            lens_db,
            &source_path,
        );
        dropped_ai_bases =
            crate::ai::jobs::dropped_bases(&path, &current.adjustments, &final_adjustments);
        current.adjustments = final_adjustments;
    };
    let (metadata, history_warning) = save_develop_metadata_with_history(
        &source_path,
        &sidecar_path,
        &settings,
        history,
        Some(record),
        update,
    )?;

    crate::ai::jobs::cancel_dropped(&path, &dropped_ai_bases);

    if stripped_ai_results {
        crate::ai::jobs::enqueue(&app_handle, std::slice::from_ref(&path), true);
    } else if had_ai_work && !crate::ai::jobs::needs_generation(&metadata.adjustments, &source_path)
    {
        crate::ai::jobs::resolve(&app_handle, std::slice::from_ref(&path));
    }

    queue_import_thumbnail_refresh(path, app_handle.clone(), &state);
    Ok((metadata, history_warning))
}
pub(super) fn queue_import_thumbnail_refresh(
    path: String,
    app_handle: AppHandle,
    state: &tauri::State<'_, AppState>,
) {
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
            // Import can run while the editor still holds pixels from an earlier file.
            None,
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
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchSidecarFailure {
    pub path: String,
    pub error: String,
}
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchSidecarResult {
    pub succeeded: Vec<String>,
    pub failed: Vec<BatchSidecarFailure>,
}
/// How a batch apply names its History step; a paste or sync sends nothing.
#[derive(Default)]
pub(crate) struct StepName {
    record: Option<crate::metadata::history::Record>,
    title: Option<String>,
    /// For a paste: a Style of which it wrote over every value leaves the photo's list.
    pub(crate) drops_styles: bool,
}

impl StepName {
    pub(crate) fn new(
        kind: Option<crate::metadata::history::Kind>,
        label: Option<String>,
        title: Option<String>,
    ) -> Self {
        Self {
            record: kind.map(|kind| crate::metadata::history::Record { kind, label }),
            title,
            drops_styles: false,
        }
    }
}

/// Switches the tools on or off that come with pasted values (#1340); those of other tools stay. The
/// sender decides which these are (`mergeEyes` in sectionEyes.ts does the same for the open photo).
fn merge_eyes(adjustments: &mut Value, eyes: &Map<String, Value>) {
    let is_on = |tool: &str| crate::render::adjustment_utils::is_tool_active(adjustments, tool);
    let changed: Map<String, Value> = (eyes.iter())
        .filter(|(tool, on)| on.as_bool().is_some_and(|on| on != is_on(tool)))
        .map(|(tool, on)| (tool.clone(), on.clone()))
        .collect();
    if changed.is_empty() {
        return;
    }
    let mut tools = crate::render::adjustment_utils::active_tools(adjustments);
    if !adjustments["activeTools"].is_object() {
        tools.retain(|_, on| *on == false);
    }
    tools.extend(changed);
    adjustments["activeTools"] = tools.into();
}

/// Pastes into `metadata` without saving it; returns the adjustments from before.
pub(crate) fn paste_adjustments(
    metadata: &mut ImageMetadata,
    adjustments: &Value,
    (source_path, sidecar_path): (&Path, &Path),
    source_id: Option<&str>,
    settings: &AppSettings,
    lens_db: Option<&crate::adjustments::lens_correction::LensDatabase>,
) -> Value {
    apply_raw_defaults_and_resolve_auto_lens(
        metadata,
        source_path,
        sidecar_path,
        settings,
        lens_db,
    );

    let mut new_adjustments = metadata.adjustments.clone();
    if new_adjustments.is_null() {
        new_adjustments = default_adjustments(source_path);
    }
    let before_value = new_adjustments.clone();

    // AI results pasted from another photo are dropped and regenerated for this one
    // by the AI job tracker (upstream).
    let mut pasted = adjustments.clone();
    if let Some(camera_match) = pasted.get_mut(CAMERA_MATCH_KEY)
        && !is_raw_file(source_path)
    {
        *camera_match = Value::Bool(false);
    }
    crate::video::ai_maps::drop_clip_maps(&mut pasted, source_path);
    if let Some(source_id) = source_id {
        crate::ai::jobs::reconcile_ai_results(&mut pasted, &before_value, source_id, false);
    }

    if let Some(Value::Object(eyes)) =
        (pasted.as_object_mut()).and_then(|map| map.remove("activeTools"))
        && new_adjustments.is_object()
    {
        merge_eyes(&mut new_adjustments, &eyes);
    }

    if let (Some(new_map), Some(pasted_map)) = (new_adjustments.as_object_mut(), pasted.as_object())
    {
        // A pasted lens is a new choice of lens, so its values are
        // resolved afresh instead of keeping the old evaluation.
        if (pasted_map.contains_key("lensMaker") || pasted_map.contains_key("lensModel"))
            && !pasted_map.contains_key("lensDistortionParams")
        {
            new_map.remove("lensDistortionParams");
        }
        for (k, v) in pasted_map {
            if k == COLOR_FIT_KEY {
                continue; // Each photo keeps its own.
            }
            new_map.insert(k.clone(), v.clone());
        }
    }

    normalize_lens_policy_version(&before_value, adjustments, &mut new_adjustments, 100.0);
    resolve_lens_params_in_adjustments(
        &mut new_adjustments,
        &metadata.exif,
        &metadata.exif_stamp,
        lens_db,
        source_path,
    );

    metadata.adjustments = new_adjustments;
    before_value
}

pub(crate) fn apply_adjustments_to_path(
    path: &str,
    adjustments: &Value,
    regenerates_ai: bool,
    settings: &AppSettings,
    lens_db: Option<&crate::adjustments::lens_correction::LensDatabase>,
    step: &StepName,
) -> Result<(bool, Option<String>), String> {
    if crate::integrations::immich::lacks_first_values(path, false) {
        return Err(crate::integrations::immich::NOT_DOWNLOADED.into());
    }
    let (source_path, sidecar_path) = parse_virtual_path(path);

    let fallback_exif =
        crate::metadata::sidecar::load_sidecar_with_exif(&sidecar_path, &source_path).exif;
    let source_id = regenerates_ai
        .then(|| crate::ai::jobs::source_id(&source_path))
        .flatten();

    let before = std::cell::RefCell::new(Value::Null);
    let mut needs_ai_work = false;
    let (metadata, history_warning) = update_sidecar_file_and_styles_with(
        &sidecar_path,
        |record, saved| {
            let edits = &saved.adjustments;
            (step.drops_styles)
                .then(|| without_overwritten_styles(record, adjustments, edits))
                .flatten()
        },
        |existing_metadata| {
            if existing_metadata.exif.is_none() {
                existing_metadata.exif = fallback_exif.clone();
            }
            *before.borrow_mut() = paste_adjustments(
                existing_metadata,
                adjustments,
                (&source_path, &sidecar_path),
                source_id.as_deref(),
                settings,
                lens_db,
            );
            if let Some(source_id) = &source_id
                && crate::ai::jobs::has_pending_jobs(
                    &existing_metadata.adjustments,
                    path,
                    source_id,
                )
            {
                needs_ai_work = true;
            }
        },
        |saved| {
            let keys = adjustments
                .as_object()
                .into_iter()
                .flat_map(|map| map.keys());
            // Each tool's switch is a value of its own.
            let keys = keys.filter(|key| *key != "activeTools").cloned().collect();
            note_given(&sidecar_path, Some(keys), &saved.adjustments);
            let before = before.borrow();
            if let Some(record) = &step.record
                && *before != saved.adjustments
            {
                crate::metadata::history::record(
                    &source_path,
                    &sidecar_path,
                    &before,
                    &saved.adjustments,
                    record,
                );
            }
            let title = step.title.as_deref().unwrap_or("Paste / Sync (Library)");
            if title == AI_COMPLETION_LABEL {
                append_completion_locked(&sidecar_path, &before, &saved.adjustments).err()
            } else {
                append_history_locked(
                    &sidecar_path,
                    &before,
                    &saved.adjustments,
                    title,
                    Actor::User,
                )
                .err()
            }
        },
    )?;

    if settings.enable_xmp_sync.unwrap_or(false) {
        sync_metadata_to_xmp(
            &source_path,
            &sidecar_path,
            &metadata,
            settings.create_xmp_if_missing.unwrap_or(false),
        );
    }

    Ok((needs_ai_work, history_warning))
}
pub(crate) fn reset_adjustments_for_path(
    path: &str,
    to_neutral: bool,
    settings: &AppSettings,
    lens_db: Option<&crate::adjustments::lens_correction::LensDatabase>,
) -> Result<Option<String>, String> {
    if !to_neutral && crate::integrations::immich::lacks_first_values(path, true) {
        return Err(crate::integrations::immich::NOT_DOWNLOADED.into());
    }
    let (source_path, sidecar_path) = parse_virtual_path(path);
    let fallback_exif = (!to_neutral
        && crate::decode::formats::is_raw_file(&source_path)
        && settings.develop_defaults.auto_lens_correction)
        .then(|| crate::metadata::exif_processing::read_exif_for_query(&sidecar_path, &source_path))
        .flatten();

    let before = std::cell::RefCell::new(Value::Null);
    // Reset and Style (`appliedPreset`) removal happen in one locked sidecar transaction.
    let (metadata, history_warning) = update_sidecar_file_and_styles_with(
        &sidecar_path,
        |_, _| Some(Value::Null),
        |existing_metadata| {
            *before.borrow_mut() = existing_metadata.adjustments.clone();
            if to_neutral {
                existing_metadata.adjustments =
                    crate::render::adjustment_utils::neutral_adjustments();
                mark_unedited(&mut existing_metadata.adjustments, &source_path);
            } else {
                if existing_metadata.exif.is_none() {
                    existing_metadata.exif = fallback_exif.clone();
                }
                existing_metadata.adjustments = default_adjustments(&source_path);
                apply_default_raw_lens_policy(
                    existing_metadata,
                    &source_path,
                    &sidecar_path,
                    settings,
                    lens_db,
                );
            }
        },
        |saved| {
            note_given(&sidecar_path, None, &saved.adjustments);
            append_history_locked(
                &sidecar_path,
                &before.borrow(),
                &saved.adjustments,
                "Reset (Library)",
                Actor::User,
            )
            .err()
        },
    )?;

    if settings.enable_xmp_sync.unwrap_or(false) {
        sync_metadata_to_xmp(
            &source_path,
            &sidecar_path,
            &metadata,
            settings.create_xmp_if_missing.unwrap_or(false),
        );
    }

    Ok(history_warning)
}
pub(crate) fn apply_auto_lens_correction_to_path(
    path: &str,
    settings: &AppSettings,
    lens_db: Option<&crate::adjustments::lens_correction::LensDatabase>,
) -> Result<Option<String>, String> {
    if crate::integrations::immich::lacks_first_values(path, false) {
        return Err(crate::integrations::immich::NOT_DOWNLOADED.into());
    }
    let (source_path, sidecar_path) = parse_virtual_path(path);
    let fallback_exif =
        crate::metadata::sidecar::load_sidecar_with_exif(&sidecar_path, &source_path).exif;

    let before = std::cell::RefCell::new(Value::Null);
    let (metadata, history_warning) = update_sidecar_file_with(
        &sidecar_path,
        |existing_metadata| {
            if existing_metadata.exif.is_none() {
                existing_metadata.exif = fallback_exif.clone();
            }
            if existing_metadata.adjustments.is_null() {
                // With the camera's own crop (#1174).
                existing_metadata.adjustments = default_adjustments(&source_path);
            } else if crate::render::adjustment_utils::is_unedited(&existing_metadata.adjustments) {
                mark_unedited(&mut existing_metadata.adjustments, &source_path);
            }
            *before.borrow_mut() = existing_metadata.adjustments.clone();

            if let Some(obj) = existing_metadata.adjustments.as_object_mut() {
                for (key, value) in
                    crate::adjustments::develop_defaults::auto_lens_correction_adjustments()
                {
                    obj.insert(key.to_string(), value);
                }
                obj.remove("lensDistortionParams");
            }

            resolve_lens_params_in_adjustments(
                &mut existing_metadata.adjustments,
                &existing_metadata.exif,
                &existing_metadata.exif_stamp,
                lens_db,
                &source_path,
            );
        },
        |saved| {
            append_history_locked(
                &sidecar_path,
                &before.borrow(),
                &saved.adjustments,
                "Auto lens correction (Library)",
                Actor::User,
            )
            .err()
        },
    )?;

    if settings.enable_xmp_sync.unwrap_or(false) {
        sync_metadata_to_xmp(
            &source_path,
            &sidecar_path,
            &metadata,
            settings.create_xmp_if_missing.unwrap_or(false),
        );
    }

    Ok(history_warning)
}
pub(crate) fn clear_all_sidecars_blocking(root_path: String) -> Result<usize, String> {
    ensure_card_writable(Path::new(&root_path))?;
    if !Path::new(&root_path).exists() {
        return Err(format!("Root path does not exist: {}", root_path));
    }
    let _action = crate::library::rapidroom_file_actions::begin(&[&root_path])?;

    let mut deleted_count = 0;
    let walker = WalkDir::new(root_path).into_iter();

    for entry in walker.filter_map(|e| e.ok()) {
        let path = entry.path();
        if path.is_file()
            && let Some(extension) = path.extension()
            && (extension == "rrdata" || extension == "rrexif" || extension == "rrhistory")
            && !is_card_read_only_path(path)
        {
            if fs::remove_file(path).is_ok() {
                deleted_count += 1;
                if extension == "rrdata" {
                    crate::metadata::sidecar::note_rapidroom_sidecar_removed(path);
                }
            } else {
                eprintln!("Failed to delete sidecar file: {:?}", path);
            }
        }
    }

    Ok(deleted_count)
}
pub(crate) fn create_virtual_copy_on_disk(source_virtual_path: &str) -> Result<String, String> {
    let (source_path, source_sidecar_path) = parse_virtual_path(source_virtual_path);
    ensure_card_writable(&source_path)?;
    if !source_path.is_file() {
        return Err("Virtual copy source is not a file".into());
    }

    let new_copy_id = crate::library::rapidroom_history::fresh_virtual_copy_id(&source_path);
    let new_virtual_path = format!("{}?vc={}", source_path.to_string_lossy(), new_copy_id);
    let (_, new_sidecar_path) = parse_virtual_path(&new_virtual_path);

    {
        let _layout = crate::metadata::sidecar::SIDECAR_LAYOUT_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        // A virtual copy takes one complete atomic snapshot and writes a new
        // destination; it does not modify or need a write lock on the source.
        let mut value = sidecar_document(&source_sidecar_path).map_err(|e| e.to_string())?;
        let fields = value
            .as_object_mut()
            .ok_or("Virtual-copy sidecar must be an object")?;
        fields.remove("stack");
        fields.remove(COPY_NUMBER_KEY);
        let json_string = serde_json::to_string_pretty(&value).map_err(|e| e.to_string())?;

        // The library hides the original when only virtual copy sidecars exist.
        let primary_sidecar_path = crate::metadata::sidecar::get_primary_sidecar_path(&source_path);
        let primary = if primary_sidecar_path.exists() {
            None
        } else {
            let document = sidecar_document(&primary_sidecar_path).map_err(|e| e.to_string())?;
            Some(serde_json::to_vec_pretty(&document).map_err(|e| e.to_string())?)
        };
        write_file_atomic(&new_sidecar_path, json_string.as_bytes()).map_err(|e| e.to_string())?;
        if let Some(primary) = primary {
            create_sidecar(&primary_sidecar_path, &primary)
                .or_else(|error| match error.kind() {
                    std::io::ErrorKind::AlreadyExists => Ok(()),
                    _ => Err(error.to_string()),
                })
                .inspect_err(|_| {
                    let _ = fs::remove_file(&new_sidecar_path);
                })?;
        }
    }
    number_new_copies(&source_path, &[new_copy_id]);

    Ok(new_virtual_path)
}
