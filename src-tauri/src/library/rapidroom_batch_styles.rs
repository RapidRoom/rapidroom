use crate::app::{
    settings::{AppSettings, load_settings},
    state::AppState,
};
use crate::decode::as_shot::as_shot;
use crate::decode::formats::is_raw_file;
use crate::decode::image_loader::still_frame;
use crate::decode::white_balance::WhiteBalance;
use crate::library::file_ops::{ensure_card_writable, is_cloud_placeholder};
use crate::library::preset_application::{AppliedPreset, has_relative_masks, parse_record};
use crate::library::rapidroom_batch_undo::{BatchMark, in_batch};
use crate::library::rapidroom_history::emit_warning;
use crate::library::rapidroom_lightroom_numbers::LIGHTROOM_NUMBERS_KEY;
use crate::library::sidecars::{
    BatchSidecarFailure, BatchSidecarResult, apply_raw_defaults_and_resolve_auto_lens,
    parse_virtual_path, paste_adjustments,
};
use crate::library::thumbnails::{add_to_thumbnail_queue, stream_thumbnail_regeneration};
use crate::metadata::sidecar::{
    ImageMetadata, StyleSidecarExpectation, load_sidecar_with_exif, note_rapidroom_sidecar_written,
    read_style_sidecar, try_load_sidecar, write_style_sidecar,
};
use crate::metadata::xmp::sync_metadata_to_xmp;
use crate::retouch::rapidroom_copied_spots::CopiedSpots;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;
use tauri::{AppHandle, Manager};

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct SidecarEdit {
    adjustments: Value,
    applied_preset: Value,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BatchStylePhoto {
    saved: String,
    adjustments: Value,
    /// The adjustments after an ordinary paste of `patch`, which is not saved.
    pasted: Option<Value>,
    record: Option<AppliedPreset>,
    size: Option<(u32, u32)>,
    as_shot: Option<WhiteBalance>,
    white_balance_assumed: bool,
    camera_make: Option<String>,
    camera_model: Option<String>,
}

/// Below and above its full Amount, a Style's white balance is mixed with the photo's own one. One from
/// Lightroom always depends on it.
fn needs_own_white_balance(saved: &SidecarEdit) -> bool {
    let stack = saved.applied_preset["stack"]["entries"].as_array();
    stack.is_some_and(|entries| {
        entries.iter().any(|entry| {
            let adjustments = &entry["adjustments"];
            match &adjustments[LIGHTROOM_NUMBERS_KEY]["photo"]["raw"] {
                Value::Null => adjustments["whiteBalance"].is_object() && entry["amount"] != 100.0,
                raw => raw["whiteBalance"].is_object() || raw["values"]["whiteBalance"].is_object(),
            }
        })
    })
}

fn check_source(source: &Path) -> Result<(), String> {
    if crate::integrations::immich::is_placeholder(source) {
        return Ok(());
    }
    if !source
        .metadata()
        .map_err(|error| error.to_string())?
        .is_file()
        || is_cloud_placeholder(source)
    {
        return Err("Photo is unavailable".into());
    }
    Ok(())
}

#[tauri::command]
pub(crate) async fn read_batch_style_photo(
    path: String,
    needs_size: bool,
    needs_camera: bool,
    needs_white_balance: bool,
    patch: Option<Value>,
    spots: Option<CopiedSpots>,
    app_handle: AppHandle,
) -> Result<BatchStylePhoto, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let (source, sidecar) = parse_virtual_path(&path);
        ensure_card_writable(&source)?;
        check_source(&source)?;
        crate::integrations::immich::fetch_edits_of(std::slice::from_ref(&path));
        let raw = read_style_sidecar(&sidecar)?;
        let saved = SidecarEdit {
            adjustments: raw["adjustments"].clone(),
            applied_preset: raw["appliedPreset"].clone(),
        };
        let record = parse_record(&saved.applied_preset);
        if !saved.applied_preset.is_null() && record.is_none() {
            return Err("Invalid saved Style record".into());
        }
        let needs_white_balance =
            is_raw_file(&source) && (needs_white_balance || needs_own_white_balance(&saved));
        let needs_photo = needs_size
            || needs_white_balance
            || needs_camera
            || spots.is_some()
            || record.as_ref().is_some_and(has_relative_masks)
            || crate::integrations::immich::lacks_first_values(&path, false);
        if needs_photo && crate::integrations::immich::is_placeholder(&source) {
            tauri::async_runtime::block_on(crate::integrations::immich::ensure_local(
                &app_handle,
                &source,
            ))?;
        }
        let settings = load_settings(app_handle).unwrap_or_default();
        let mut metadata: ImageMetadata = serde_json::from_value(raw).map_err(|e| e.to_string())?;
        apply_raw_defaults_and_resolve_auto_lens(
            &mut metadata,
            &source,
            &sidecar,
            &settings,
            crate::adjustments::lens_correction::database(),
        );
        crate::adjustments::develop_defaults::resolve_in_place(&mut metadata.adjustments, &source);
        let adjustments = metadata.adjustments.clone();
        let pasted = patch.map(|patch| -> Result<Value, String> {
            if metadata.exif.is_none() {
                metadata.exif = load_sidecar_with_exif(&sidecar, &source).exif;
            }
            let source_id = crate::ai::jobs::has_ai_results(&patch)
                .then(|| crate::ai::jobs::source_id(&source))
                .flatten();
            paste_adjustments(
                &mut metadata,
                &patch,
                (&source, &sidecar),
                source_id.as_deref(),
                &settings,
                crate::adjustments::lens_correction::database(),
            );
            if let Some(spots) = &spots {
                spots.add_to(&source, &mut metadata.adjustments, &settings)?;
            }
            Ok(metadata.adjustments.take())
        });
        let pasted = pasted.transpose()?;
        let size = (needs_size || record.as_ref().is_some_and(has_relative_masks))
            .then(|| still_frame(&source, &settings).map(|(size, _)| size))
            .flatten();
        let exif = needs_camera
            .then(|| {
                metadata.exif.or_else(|| {
                    crate::metadata::exif_processing::read_exif_for_query(&sidecar, &source)
                })
            })
            .flatten();
        let camera = |key: &str| exif.as_ref().and_then(|exif| exif.get(key).cloned());
        let as_shot = needs_white_balance.then(|| as_shot(&source.to_string_lossy()));
        Ok(BatchStylePhoto {
            saved: serde_json::to_string(&saved).map_err(|e| e.to_string())?,
            adjustments,
            pasted,
            record,
            size,
            as_shot: as_shot.map(|as_shot| as_shot.white_balance),
            white_balance_assumed: as_shot
                .is_some_and(|as_shot| as_shot.is_white_balance_assumed()),
            camera_make: camera("Make"),
            camera_model: camera("Model"),
        })
    })
    .await
    .map_err(|error| error.to_string())?
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BatchStyleWrite {
    path: String,
    expected: String,
    next: String,
    baseline: Value,
    restored_baseline: Value,
    label: String,
}

impl BatchStyleWrite {
    fn write(self, settings: &AppSettings) -> Result<Option<String>, String> {
        let (source, sidecar) = parse_virtual_path(&self.path);
        ensure_card_writable(&source)?;
        check_source(&source)?;
        // Keep the stored JSON opaque to JavaScript so expected/undo values
        // keep their exact numeric representation.
        let expected: SidecarEdit =
            serde_json::from_str(&self.expected).map_err(|e| e.to_string())?;
        let next: SidecarEdit = serde_json::from_str(&self.next).map_err(|e| e.to_string())?;
        if !next.adjustments.is_null() && !next.adjustments.is_object() {
            return Err("Invalid Style adjustments".into());
        }
        if !next.applied_preset.is_null() && parse_record(&next.applied_preset).is_none() {
            return Err("Invalid Style record".into());
        }
        let warning = write_style_sidecar(
            &sidecar,
            next.applied_preset,
            Some(next.adjustments),
            &self.label,
            Some(StyleSidecarExpectation {
                adjustments: &expected.adjustments,
                record: &expected.applied_preset,
                before_defaults: &self.baseline,
                after_defaults: &self.restored_baseline,
            }),
        )?;
        // The Style is saved: without this read only the `.xmp` waits for the next edit.
        let metadata = match try_load_sidecar(&sidecar) {
            Ok(metadata) => metadata,
            Err(error) => {
                log::warn!("No .xmp update for {}: {error}", sidecar.display());
                return Ok(warning);
            }
        };
        note_rapidroom_sidecar_written(&sidecar, &metadata);
        if settings.enable_xmp_sync.unwrap_or(false) {
            let creates = settings.create_xmp_if_missing.unwrap_or(false);
            sync_metadata_to_xmp(&source, &sidecar, &metadata, creates);
        }
        Ok(warning)
    }
}

#[tauri::command]
pub(crate) async fn write_batch_style_photos(
    edits: Vec<BatchStyleWrite>,
    batches: Option<Vec<BatchMark>>,
    app_handle: AppHandle,
) -> Result<BatchSidecarResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let settings = load_settings(app_handle.clone()).unwrap_or_default();
        let thumbnails = stream_thumbnail_regeneration(&app_handle, &settings);
        let batches = batches.unwrap_or_default();
        let mut result = BatchSidecarResult::default();
        for edit in edits {
            let path = edit.path.clone();
            match in_batch(&batches, &path, || edit.write(&settings)) {
                Ok(warning) => {
                    emit_warning(&app_handle, &path, warning);
                    add_to_thumbnail_queue(&app_handle.state::<AppState>(), 1, &app_handle);
                    let _ = thumbnails.send(path.clone());
                    result.succeeded.push(path);
                }
                Err(error) => result.failed.push(BatchSidecarFailure { path, error }),
            }
        }
        result
    })
    .await
    .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::rapidroom_history::history_path;
    use serde_json::json;
    use std::fs;

    #[test]
    fn a_white_balance_below_full_amount_needs_the_photos_own() {
        let kelvin = json!({ "whiteBalance": { "temperature": 6500, "tint": 12 } });
        let lightroom = |values: &Value| json!({ "whiteBalance": null, LIGHTROOM_NUMBERS_KEY: { "photo": { "raw": { "values": values } } } });
        for (adjustments, amount, expected) in [
            (kelvin.clone(), 50, true),
            (kelvin.clone(), 100, false),
            (json!({ "temperature": 20 }), 50, false),
            (lightroom(&kelvin), 50, true),
            (lightroom(&kelvin), 100, true),
            (lightroom(&json!({ "exposure": 1 })), 50, false),
            (
                json!({ LIGHTROOM_NUMBERS_KEY: { "photo": { "raw": { "values": {}, "whiteBalance": { "tint": 9 } } } } }),
                100,
                true,
            ),
        ] {
            let saved = SidecarEdit {
                adjustments: Value::Null,
                applied_preset: json!({ "stack": { "entries": [{ "amount": amount, "adjustments": adjustments }] } }),
            };
            assert_eq!(
                needs_own_white_balance(&saved),
                expected,
                "{amount} {adjustments}"
            );
        }
    }

    #[test]
    fn preserves_metadata_and_exact_before_state_and_rejects_stale_undo() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("photo.jpg");
        fs::write(&source, b"photo").unwrap();
        let path = source.to_string_lossy();
        let (_, sidecar) = parse_virtual_path(&path);
        let original = json!({"adjustments":{"exposure":1.0},"rating":2});
        fs::write(&sidecar, original.to_string()).unwrap();
        let before = json!({"adjustments":original["adjustments"],"appliedPreset":null});
        let controls = json!({"exposure":2.0});
        let record = json!({
            "id": "warm", "name": "Warm", "amount": 100,
            "adjustmentsHash": format!("sha256-v1:{}", "a".repeat(64)),
            "stack": {
                "version": 1, "base": original["adjustments"], "overrides": [],
                "result": controls,
                "entries": [{"presetId":"warm","name":"Warm","amount":100,"adjustments":{"exposure":2}}]
            }
        });
        let after = json!({"adjustments":controls,"appliedPreset":record});
        let edit = |expected: &Value, next: &Value, label: &str| BatchStyleWrite {
            path: path.to_string(),
            expected: expected.to_string(),
            next: next.to_string(),
            baseline: expected["adjustments"].clone(),
            restored_baseline: next["adjustments"].clone(),
            label: label.to_string(),
        };
        assert_eq!(
            edit(&before, &after, "Style: Warm")
                .write(&AppSettings::default())
                .unwrap(),
            None
        );
        assert!(
            fs::read_to_string(history_path(&sidecar))
                .unwrap()
                .contains("Style: Warm")
        );

        let mut current = read_style_sidecar(&sidecar).unwrap();
        current["rating"] = json!(4);
        current["adjustments"]["exposure"] = json!(3);
        fs::write(&sidecar, current.to_string()).unwrap();
        assert!(
            edit(&after, &before, "Undo batch Style")
                .write(&AppSettings::default())
                .is_err()
        );
        assert_eq!(read_style_sidecar(&sidecar).unwrap(), current);

        current["adjustments"] = after["adjustments"].clone();
        fs::write(&sidecar, current.to_string()).unwrap();
        assert_eq!(
            edit(&after, &before, "Undo batch Style")
                .write(&AppSettings::default())
                .unwrap(),
            None
        );
        let undone = read_style_sidecar(&sidecar).unwrap();
        assert_eq!(undone["adjustments"], original["adjustments"]);
        assert!(undone["appliedPreset"].is_null());
        assert_eq!(undone["rating"], 4);
    }
}
