//! Import Lightroom .xmp sidecars (adjustments, rating, label, tags) into
//! native sidecars. Ported from RapidRoom's file_management.rs onto the split
//! library layout; the import report types match the frontend modals.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Emitter};
use walkdir::WalkDir;

use crate::decode::formats::is_supported_image_file;
use crate::library::preset_converter;
use crate::library::sidecars::parse_virtual_path;
use crate::library::tagging::COLOR_TAG_PREFIX;
use crate::metadata::sidecar::{ImageFlag, ImageMetadata, fill_missing_exif, load_sidecar};
use crate::metadata::xmp::{extract_xmp_label, extract_xmp_rating, extract_xmp_tags};

#[derive(Debug)]
pub(crate) struct ImportedXmpSidecar {
    pub(crate) sidecar_path: PathBuf,
    pub(crate) metadata: ImageMetadata,
    pub(crate) not_transferred: Vec<&'static str>,
    pub(crate) adjustments_applied: bool,
    pub(crate) metadata_applied: bool,
    pub(crate) already_applied: bool,
    pub(crate) draft_preserved: bool,
    pub(crate) settings_report: crate::lightroom_report::Report,
    pub(crate) unchanged: bool,
    pub(crate) brush_table_refusals: Vec<crate::lightroom_masks::BrushTableRefusal>,
    pub(crate) mask_failures: Vec<crate::lightroom_masks::MaskFailure>,
}

pub(crate) const NO_SUPPORTED_XMP_CONTENT_ERROR: &str =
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
    pub settings_report: crate::lightroom_report::Report,
    pub brush_table_refusals: Vec<crate::lightroom_masks::BrushTableRefusal>,
    pub mask_failures: Vec<crate::lightroom_masks::MaskFailure>,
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
    pub settings_report: crate::lightroom_report::Report,
    pub unchanged: bool,
    pub brush_table_refusals: Vec<crate::lightroom_masks::BrushTableRefusal>,
    pub mask_failures: Vec<crate::lightroom_masks::MaskFailure>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XmpEditorDraft {
    path: String,
    adjustments: Value,
}

pub(crate) fn is_xmp_sidecar_path(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("xmp"))
}

fn find_matching_xmp_sidecar(path: &str) -> Option<PathBuf> {
    let (source_path, _) = parse_virtual_path(path);
    crate::metadata::xmp::resolve_xmp_path(&source_path)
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

        if let Some(xmp_path) = crate::metadata::xmp::resolve_xmp_path(path) {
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

fn import_xmp_adjustments_to_sidecar_with_draft(
    path: &str,
    xmp_path: &Path,
    pending_adjustments: Option<&Value>,
) -> Result<ImportedXmpSidecar, String> {
    if !is_xmp_sidecar_path(xmp_path) {
        return Err("Selected file is not an XMP sidecar.".to_string());
    }

    let (source_path, sidecar_path) = parse_virtual_path(path);
    let xmp_content = crate::xmp::read(xmp_path)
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
    let settings_report = crate::lightroom_report::settings_report(&xmp_content, &converted_preset);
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
        });
    }
    let mut metadata = load_sidecar(&sidecar_path);
    if let Some(pending) = pending_adjustments {
        if !pending.is_object() {
            return Err("Pending editor adjustments must be an object".to_string());
        }
        metadata.adjustments = pending.clone();
    }
    if has_supported_adjustments {
        // A lens profile imported as lensCorrectionMode "auto" resolves
        // through upstream's native Auto path: the render resolves the
        // selection against the shot EXIF read from the source file
        // (182-import-auto-lens), before the first preview or export asks.
        let imported = converted_preset.adjustments;
        merge_imported_adjustments(&mut metadata.adjustments, imported);
    }
    let draft_preserved = !has_supported_adjustments && pending_adjustments.is_some();
    let preserved_adjustments =
        (!has_supported_adjustments).then(|| std::mem::take(&mut metadata.adjustments));
    merge_xmp_metadata_fields(&xmp_content, &mut metadata);
    if let Some(preserved) = preserved_adjustments {
        metadata.adjustments = preserved;
    }

    if has_supported_adjustments || has_supported_metadata || draft_preserved {
        crate::metadata::sidecar::update_sidecar(&sidecar_path, &source_path, |current| {
            *current = metadata.clone();
        })
        .map_err(|error| error.to_string())?;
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
    })
}

fn hydrate_imported_xmp_exif(path: &str, imported: &mut ImportedXmpSidecar) -> Result<(), String> {
    if !imported.adjustments_applied {
        return Ok(());
    }
    // Keep the single-photo import's existing EXIF resolution without
    // invoking ordinary autosave, which would sync into the incoming XMP.
    let (source_path, _) = parse_virtual_path(path);
    let mut metadata = load_sidecar(&imported.sidecar_path);
    fill_missing_exif(&mut metadata, &source_path);
    crate::metadata::sidecar::update_sidecar(&imported.sidecar_path, &source_path, |current| {
        *current = metadata.clone();
    })
    .map_err(|error| error.to_string())?;
    imported.metadata = metadata;
    Ok(())
}

#[tauri::command]
pub fn import_xmp_adjustments_for_image(
    path: String,
    xmp_path: Option<String>,
    pending_adjustments: Option<Value>,
) -> Result<XmpImageImportResult, String> {
    let xmp_path = xmp_path
        .map(PathBuf::from)
        .or_else(|| find_matching_xmp_sidecar(&path))
        .ok_or_else(|| "No matching XMP sidecar was found next to this image.".to_string())?;
    let mut imported = import_xmp_adjustments_to_sidecar_with_draft(
        &path,
        &xmp_path,
        pending_adjustments.as_ref(),
    )?;
    hydrate_imported_xmp_exif(&path, &mut imported)?;
    let sidecar_path = imported.sidecar_path.clone();

    log::info!(
        "Imported XMP from {} to {} (adjustments: {}, metadata: {})",
        xmp_path.display(),
        sidecar_path.display(),
        imported.adjustments_applied,
        imported.metadata_applied
    );

    Ok(XmpImageImportResult {
        metadata: imported.metadata,
        not_transferred: imported.not_transferred,
        brush_table_refusals: imported.brush_table_refusals,
        mask_failures: imported.mask_failures,
        adjustments_applied: imported.adjustments_applied,
        already_applied: imported.already_applied,
        draft_preserved: imported.draft_preserved,
        settings_report: imported.settings_report,
        unchanged: imported.unchanged,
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

        let (matches, skipped, traversal_failures) = find_matching_xmp_sidecars_recursive(&folder);
        let total = matches.len();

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
            match import_xmp_adjustments_to_sidecar_with_draft(&path_string, &xmp_path, pending) {
                Ok(imported) => {
                    if imported.already_applied {
                        result.already_applied_paths.push(path_string.clone());
                    }
                    if imported.unchanged {
                        result.unchanged += 1;
                        result.unchanged_paths.push(path_string.clone());
                    } else {
                        result.imported += 1;
                        result.imported_paths.push(path_string.clone());
                        if imported.adjustments_applied {
                            result.adjustments_imported_paths.push(path_string.clone());
                        }
                        if imported.draft_preserved {
                            result.preserved_draft_paths.push(path_string.clone());
                        }
                    }
                    if !imported.not_transferred.is_empty()
                        || !imported.settings_report.settings.is_empty()
                        || !imported.brush_table_refusals.is_empty()
                        || !imported.mask_failures.is_empty()
                    {
                        result.not_transferred.push(XmpNotTransferred {
                            path: path_string.clone(),
                            items: imported.not_transferred,
                            settings_report: imported.settings_report,
                            brush_table_refusals: imported.brush_table_refusals,
                            mask_failures: imported.mask_failures,
                        });
                    }
                }
                Err(error) if error == NO_SUPPORTED_XMP_CONTENT_ERROR => {
                    result.skipped += 1;
                }
                Err(error) => {
                    result.failed += 1;
                    result.failures.push(format!("{}: {}", path_string, error));
                }
            }
            emit_progress(index + 1, &result);
        }

        Ok(result)
    })
    .await
    .map_err(|e| e.to_string())?
}

const XMP_REJECTED_RATING: i8 = -1;

fn apply_user_rating(metadata: &mut ImageMetadata, rating: u8) {
    metadata.rating = rating;
    if rating > 0 && metadata.flag == Some(ImageFlag::Reject) {
        apply_user_flag(metadata, None);
    }
}

fn apply_user_flag(metadata: &mut ImageMetadata, flag: Option<ImageFlag>) {
    metadata.flag = flag;
}

fn merge_xmp_metadata_fields(content: &str, metadata: &mut ImageMetadata) {
    let xmp_rating = extract_xmp_rating(content);
    if xmp_rating == Some(XMP_REJECTED_RATING) {
        apply_user_flag(metadata, Some(ImageFlag::Reject));
    }
    if let Some(rating) = xmp_rating.and_then(|r| u8::try_from(r).ok()) {
        apply_user_rating(metadata, rating);
        if let Some(adjustments) = metadata.adjustments.as_object_mut() {
            adjustments.insert("rating".to_string(), serde_json::json!(rating));
        } else {
            metadata.adjustments = serde_json::json!({ "rating": rating });
        }
    }

    let xmp_label = extract_xmp_label(content);
    let xmp_tags = extract_xmp_tags(content);
    if xmp_label.is_none() && xmp_tags.is_empty() {
        return;
    }

    let mut current_tags = metadata.tags.clone().unwrap_or_default();
    for tag in xmp_tags {
        if !current_tags.contains(&tag) {
            current_tags.push(tag);
        }
    }

    if let Some(label) = xmp_label {
        let label_tag = format!("{}{}", COLOR_TAG_PREFIX, label.to_lowercase());
        if !current_tags.contains(&label_tag) {
            current_tags.retain(|tag| !tag.starts_with(COLOR_TAG_PREFIX));
            current_tags.push(label_tag);
        }
    }

    if !current_tags.is_empty() {
        metadata.tags = Some(current_tags);
    }
}
