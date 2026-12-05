use crate::adjustments::lens_correction::{has_lens_selection, same_lens_selection};
use crate::decode::as_shot::AsShot;
use crate::decode::formats::is_video_file;
use crate::metadata::exif_cache::{get_file_stamp, save_exif_to_rrcache};
use crate::metadata::exif_processing::{
    read_exif_data_from_bytes, read_rrexif_sidecar, read_rrexif_sidecar_read_only,
};
use crate::render::adjustment_utils::{
    differs_from_default, is_default_adjustments, is_effect_enabled, is_tool_active, is_unedited,
};

const LENS_CORRECTION_KEYS: &[&str] = &[
    "lensDistortionEnabled",
    "lensTcaEnabled",
    "lensVignetteEnabled",
    "lensDistortionAmount",
    "lensTcaAmount",
    "lensVignetteAmount",
];
use crate::render::geometry::{Crop, is_geometry_identity, user_geometry_params};
use crate::render::options::RenderOptions;
use crate::render::uniforms::get_all_adjustments_from_json;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ImageFlag {
    Pick,
    Reject,
}

fn deserialize_image_flag<'de, D>(deserializer: D) -> Result<Option<ImageFlag>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(serde_json::from_value(Value::deserialize(deserializer)?).unwrap_or(None))
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(default)]
pub struct ImageMetadata {
    pub version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub denoise: Option<Value>,
    pub rating: u8,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub rating_is_explicit: bool,
    #[serde(
        default,
        deserialize_with = "deserialize_image_flag",
        skip_serializing_if = "Option::is_none"
    )]
    pub flag: Option<ImageFlag>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub flag_is_explicit: bool,
    #[serde(
        default,
        deserialize_with = "crate::metadata::rapidroom_sidecar::deserialize_stack",
        skip_serializing_if = "Option::is_none"
    )]
    pub stack: Option<crate::library::photo_stacks::StackMember>,
    #[serde(
        default,
        rename = "exportFraming",
        skip_serializing_if = "Option::is_none"
    )]
    pub export_framing: Option<Value>,
    pub adjustments: Value,
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exif: Option<std::collections::HashMap<String, String>>,
    /// Source file (mtime ns, size) when `exif` was read from it; see `read_rrexif_sidecar`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exif_stamp: Option<(u128, u64)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture_time_override: Option<String>,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, Value>,
}

impl Default for ImageMetadata {
    fn default() -> Self {
        ImageMetadata {
            version: 1,
            denoise: None,
            rating: 0,
            rating_is_explicit: false,
            flag: None,
            flag_is_explicit: false,
            stack: None,
            export_framing: None,
            adjustments: Value::Null,
            tags: None,
            exif: None,
            exif_stamp: None,
            capture_time_override: None,
            extra: serde_json::Map::new(),
        }
    }
}

pub fn is_image_edited(
    adj: &serde_json::Value,
    source_path: &Path,
    is_raw: bool,
    tonemapper_override: Option<u32>,
) -> bool {
    if is_unedited(adj) || adj.as_object().is_none() {
        return false;
    }

    let develop_defaults = crate::adjustments::develop_defaults::overlay(source_path);
    if !develop_defaults.is_empty() && is_default_adjustments(adj, source_path) {
        return false;
    }

    if let Some(patches) = adj.get("aiPatches").and_then(|v| v.as_array())
        && !patches.is_empty()
    {
        return true;
    }
    if let Some(masks) = adj.get("masks").and_then(|v| v.as_array())
        && !masks.is_empty()
    {
        return true;
    }
    if [
        ("noiseReduction", "aiDenoiseEnabled"),
        ("superResolution", "aiUpscaleEnabled"),
        ("negativeConversion", "negativeConversionEnabled"),
        ("lensBlur", "lensBlurEnabled"),
        ("relight", "relightEnabled"),
        ("fog", "fogEnabled"),
    ]
    .iter()
    .any(|(tool, enabled_key)| is_effect_enabled(adj, tool, enabled_key))
    {
        return true;
    }
    if is_tool_active(adj, "motionBlur") && adj["motionBlurAmount"].as_f64().unwrap_or(0.0) > 0.0 {
        return true;
    }
    if is_tool_active(adj, "pixelate") && adj["pixelateAmount"].as_f64().unwrap_or(0.0) > 0.0 {
        return true;
    }

    if let Some(crop_val) = adj.get("crop")
        && !crop_val.is_null()
        && let Ok(crop) = serde_json::from_value::<Crop>(crop_val.clone())
        && (crop.x.abs() > 0.1 || crop.y.abs() > 0.1)
    {
        return true;
    }

    if adj
        .get("orientationSteps")
        .and_then(|v| v.as_u64())
        .unwrap_or(0)
        != 0
    {
        return true;
    }
    if adj
        .get("rotation")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0)
        .abs()
        > 0.001
    {
        return true;
    }
    if adj
        .get("flipHorizontal")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        return true;
    }
    if adj
        .get("flipVertical")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        return true;
    }

    let develop_defaults_json = Value::Object((*develop_defaults).clone());
    let lens_differs = !same_lens_selection(adj, &develop_defaults_json)
        || LENS_CORRECTION_KEYS
            .iter()
            .any(|key| differs_from_default(adj, key, source_path));
    if ((has_lens_selection(adj) || has_lens_selection(&develop_defaults_json)) && lens_differs)
        || !is_geometry_identity(&user_geometry_params(adj))
    {
        return true;
    }

    let reference = AsShot::reference();
    let render = RenderOptions {
        tonemapper_override,
        non_raw_tonemapper_override: tonemapper_override,
        ..RenderOptions::default()
    };
    let current_adj = get_all_adjustments_from_json(adj, is_raw, reference, render);
    let default_adj =
        get_all_adjustments_from_json(&develop_defaults_json, is_raw, reference, render);

    bytemuck::bytes_of(&current_adj) != bytemuck::bytes_of(&default_adj)
}

pub use crate::metadata::rapidroom_sidecar::*;

/// Upstream's parser on RapidRoom's lenient reader: drops a legacy `rating` key from the adjustments.
pub fn parse_sidecar(content: &str) -> Option<ImageMetadata> {
    let mut meta = parse_sidecar_metadata(content)?;
    remove_legacy_rating(&mut meta);
    Some(meta)
}

pub(crate) fn remove_legacy_rating(meta: &mut ImageMetadata) -> bool {
    let Some(adjustments) = meta.adjustments.as_object_mut() else {
        return false;
    };
    if adjustments.remove("rating").is_none() {
        return false;
    }
    if adjustments.is_empty() {
        meta.adjustments = Value::Null;
    }
    true
}

/// Routed through RapidRoom's locked writer, which never deletes a defaults-only sidecar.
pub fn update_sidecar(
    sidecar_path: &Path,
    source_path: &Path,
    update: impl FnOnce(&mut ImageMetadata),
) -> std::io::Result<ImageMetadata> {
    if crate::decode::formats::is_video_project_file(source_path) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "video projects have no sidecar",
        ));
    }
    if crate::integrations::immich::is_placeholder(source_path)
        && let Some(parent) = sidecar_path.parent()
    {
        fs::create_dir_all(parent)?;
    }
    update_sidecar_file(sidecar_path, |metadata| {
        let previous_adjustments = metadata.adjustments.clone();
        update(metadata);
        if metadata.adjustments != previous_adjustments
            && !metadata.adjustments.is_null()
            && is_default_adjustments(&metadata.adjustments, source_path)
        {
            metadata.adjustments = Value::Null;
        }
    })
    .map_err(std::io::Error::other)
}

pub fn get_primary_sidecar_path(image_path: &Path) -> PathBuf {
    let mut filename = image_path.file_name().unwrap_or_default().to_os_string();
    filename.push(".rrdata");
    image_path.with_file_name(filename)
}

pub fn load_primary_metadata(image_path: &Path) -> ImageMetadata {
    let primary = get_primary_sidecar_path(image_path);
    load_sidecar(&primary)
}

pub fn update_primary_metadata(
    image_path: &Path,
    create: bool,
    update: impl FnOnce(&mut ImageMetadata),
) -> std::io::Result<bool> {
    let primary = get_primary_sidecar_path(image_path);
    update_primary_sidecar(&primary, create, update)
}

pub fn read_exif_data(path: &str, file_bytes: &[u8]) -> HashMap<String, String> {
    read_exif_data_with_options(path, file_bytes, false)
}

pub fn read_exif_data_read_only(path: &str, file_bytes: &[u8]) -> HashMap<String, String> {
    read_exif_data_with_options(path, file_bytes, true)
}

/// `read_exif_data` (or the read-only variant) from a file opened as a `RawFile`.
pub(crate) fn read_exif_data_from_file(
    path: &str,
    file: &crate::decode::rapidroom_image_loader::RawFile,
    read_only: bool,
) -> HashMap<String, String> {
    read_exif_data_with_options(path, file, read_only)
}

fn read_exif_data_with_options<B>(
    path: &str,
    file_bytes: &B,
    read_only: bool,
) -> HashMap<String, String>
where
    B: crate::decode::rapidroom_image_loader::RawBytes + ?Sized,
{
    let source_path = Path::new(path);

    let cached = if read_only {
        read_rrexif_sidecar_read_only(source_path)
    } else {
        read_rrexif_sidecar(source_path)
    };
    if let Some(cached_exif) = cached {
        return cached_exif;
    }

    let exif_map = if is_video_file(path) {
        crate::video::ffmpeg::probe(source_path)
            .map(|info| info.as_exif())
            .unwrap_or_default()
    } else {
        crate::metadata::exif_processing::read_exif_data_in(path, file_bytes)
    };
    if !read_only
        && !exif_map.is_empty()
        && let Ok(false) = update_primary_metadata(source_path, false, |metadata| {
            metadata.exif = Some(exif_map.clone());
            metadata.exif_stamp = get_file_stamp(source_path);
        })
    {
        save_exif_to_rrcache(source_path, exif_map.clone());
    }

    exif_map
}

pub fn persist_exif_if_missing(source_path: &Path, source_path_str: &str, file_bytes: &[u8]) {
    if read_rrexif_sidecar(source_path).is_some() {
        return;
    }

    let exif_map = read_exif_data_from_bytes(source_path_str, file_bytes);
    if exif_map.is_empty() {
        return;
    }

    persist_missing_exif(source_path, exif_map);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn metadata(adjustments: Value) -> ImageMetadata {
        ImageMetadata {
            adjustments,
            ..Default::default()
        }
    }

    #[test]
    fn legacy_rating_is_removed_from_adjustments() {
        let mut meta = metadata(json!({ "baselineExposure": true, "rating": 3, "exposure": 0.5 }));
        assert!(remove_legacy_rating(&mut meta));
        assert_eq!(
            meta.adjustments,
            json!({ "baselineExposure": true, "exposure": 0.5 })
        );

        let mut rating_only = metadata(json!({ "rating": 4 }));
        assert!(remove_legacy_rating(&mut rating_only));
        assert!(rating_only.adjustments.is_null());

        let mut untouched = metadata(json!({ "exposure": 0.5 }));
        assert!(!remove_legacy_rating(&mut untouched));
        assert!(!remove_legacy_rating(&mut metadata(Value::Null)));
    }
}
