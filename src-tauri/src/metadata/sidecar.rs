use crate::adjustments::dcp::library::{ProfileChoice, profile_amount};
use crate::adjustments::lens_correction::{
    has_lens_selection, keep_lens_scale, same_lens_selection,
};
use crate::decode::as_shot::AsShot;
use crate::decode::formats::is_video_file;
use crate::library::file_ops;
use crate::metadata::exif_cache::{get_file_stamp, save_exif_to_rrcache};
use crate::metadata::exif_processing::{
    read_exif_data_from_bytes, read_rrexif_sidecar, read_rrexif_sidecar_read_only,
    truncate_large_exif,
};
use crate::metadata::history;
use crate::metadata::rapidroom_cleared_texts::with_cleared_texts;
use crate::render::adjustment_utils::{
    CAMERA_MATCH_KEY, camera_match_amount, differs_from_default, is_default_adjustments,
    is_effect_enabled, is_tool_active, is_unedited,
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

fn readable_or_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned + Default,
{
    Ok(serde_json::from_value(Value::deserialize(deserializer)?).unwrap_or_default())
}

pub const COLOR_TAG_PREFIX: &str = "color:";
pub const USER_TAG_PREFIX: &str = "user:";
pub const KEYWORD_SEPARATOR: char = '|';

#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
#[serde(default)]
pub struct Location {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub sublocation: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub city: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub state: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub country: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub country_code: String,
}

impl Location {
    pub fn is_empty(&self) -> bool {
        *self == Location::default()
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
pub struct Gps {
    #[serde(alias = "latitude")]
    pub lat: f64,
    #[serde(alias = "longitude")]
    pub lon: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alt: Option<f64>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
#[serde(default)]
pub struct Meta {
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub flag_is_explicit: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub rating_is_explicit: bool,
    pub rating: u8,
    #[serde(
        deserialize_with = "readable_or_default",
        skip_serializing_if = "Option::is_none"
    )]
    pub flag: Option<ImageFlag>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub keywords: Vec<Vec<String>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub from_ai: Vec<Vec<String>>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub caption: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub creator: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub copyright: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<Location>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gps: Option<Gps>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub cleared: Vec<String>,
}

pub fn keyword_path(text: &str) -> Vec<String> {
    text.split(KEYWORD_SEPARATOR)
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(str::to_string)
        .collect()
}

pub fn keyword_text(path: &[String]) -> String {
    path.join(&KEYWORD_SEPARATOR.to_string())
}

fn same_keyword(a: &[String], b: &[String]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(a, b)| a.to_lowercase() == b.to_lowercase())
}

#[cfg(test)]
impl Meta {
    pub(crate) fn from_tags(tags: Vec<String>) -> Self {
        let mut meta = Self::default();
        meta_from_tags(&mut meta, tags);
        meta
    }
}
fn meta_from_tags(meta: &mut Meta, tags: Vec<String>) {
    for tag in tags {
        if let Some(color) = tag.strip_prefix(COLOR_TAG_PREFIX) {
            if meta.label.is_none() && !color.trim().is_empty() {
                meta.label = Some(color.trim().to_lowercase());
            }
            continue;
        }
        let (text, from_ai) = match tag.strip_prefix(USER_TAG_PREFIX) {
            Some(text) => (text, false),
            None => (tag.as_str(), true),
        };
        let path = keyword_path(text);
        if !from_ai {
            // A manually assigned keyword must survive clearing automatic tags.
            meta.from_ai.retain(|ai| !same_keyword(ai, &path));
        }
        if path.is_empty() || meta.keywords.iter().any(|known| same_keyword(known, &path)) {
            continue;
        }
        if from_ai {
            meta.from_ai.push(path.clone());
        }
        meta.keywords.push(path);
    }
}

fn tags_from_meta(meta: &Meta) -> Option<Vec<String>> {
    flat_tags(meta.label.as_deref(), &meta.keywords, &meta.from_ai)
}

pub(crate) fn flat_tags(
    label: Option<&str>,
    keywords: &[Vec<String>],
    from_ai: &[Vec<String>],
) -> Option<Vec<String>> {
    let mut tags = Vec::new();
    if let Some(label) = label {
        tags.push(format!("{}{}", COLOR_TAG_PREFIX, label));
    }
    for path in keywords {
        let text = keyword_text(path);
        if from_ai.iter().any(|ai| same_keyword(ai, path)) {
            tags.push(text);
        } else {
            tags.push(format!("{}{}", USER_TAG_PREFIX, text));
        }
    }
    (!tags.is_empty()).then_some(tags)
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct StoredMetadata {
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    flag_is_explicit: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    rating_is_explicit: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub denoise: Option<Value>,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exif_stamp: Option<(u128, u64)>,
    version: u32,
    rating: u8,
    #[serde(
        deserialize_with = "readable_or_default",
        skip_serializing_if = "Option::is_none"
    )]
    flag: Option<ImageFlag>,
    adjustments: Value,
    tags: Option<Vec<String>>,
    #[serde(
        deserialize_with = "readable_or_default",
        skip_serializing_if = "String::is_empty"
    )]
    title: String,
    #[serde(
        deserialize_with = "readable_or_default",
        skip_serializing_if = "String::is_empty"
    )]
    caption: String,
    #[serde(
        deserialize_with = "readable_or_default",
        skip_serializing_if = "String::is_empty"
    )]
    creator: String,
    #[serde(
        deserialize_with = "readable_or_default",
        skip_serializing_if = "String::is_empty"
    )]
    copyright: String,
    #[serde(
        deserialize_with = "readable_or_default",
        skip_serializing_if = "Option::is_none"
    )]
    location: Option<Location>,
    #[serde(
        deserialize_with = "readable_or_default",
        skip_serializing_if = "Option::is_none"
    )]
    gps: Option<Gps>,
    #[serde(
        deserialize_with = "readable_or_default",
        skip_serializing_if = "Vec::is_empty"
    )]
    cleared: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    exif: Option<HashMap<String, String>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    snapshots: Vec<history::Snapshot>,
    #[serde(skip_serializing_if = "history::Blobs::is_empty")]
    blobs: history::Blobs,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    capture_time_override: Option<String>,
    #[serde(flatten)]
    extra: serde_json::Map<String, Value>,
}

pub const SIDECAR_VERSION: u32 = 2;

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(from = "StoredMetadata", into = "StoredMetadata")]
pub struct ImageMetadata {
    pub version: u32,
    pub meta: Meta,
    pub adjustments: Value,
    pub exif: Option<HashMap<String, String>>,
    pub denoise: Option<Value>,
    pub stack: Option<crate::library::photo_stacks::StackMember>,
    pub export_framing: Option<Value>,
    pub exif_stamp: Option<(u128, u64)>,
    pub snapshots: Vec<history::Snapshot>,
    pub blobs: history::Blobs,
    pub capture_time_override: Option<String>,
    pub extra: serde_json::Map<String, Value>,
}

// Compatibility for RapidRoom callers of the old rating and flag fields. The
// catalog reads and writes the very same Meta fields.
impl std::ops::Deref for ImageMetadata {
    type Target = Meta;

    fn deref(&self) -> &Meta {
        &self.meta
    }
}

impl std::ops::DerefMut for ImageMetadata {
    fn deref_mut(&mut self) -> &mut Meta {
        &mut self.meta
    }
}

impl ImageMetadata {
    pub fn legacy_tags(&self) -> Option<Vec<String>> {
        tags_from_meta(&self.meta)
    }

    pub fn set_legacy_tags(&mut self, tags: Vec<String>) {
        self.meta.label = None;
        self.meta.keywords.clear();
        self.meta.from_ai.clear();
        meta_from_tags(&mut self.meta, tags);
    }
}

impl From<StoredMetadata> for ImageMetadata {
    fn from(mut stored: StoredMetadata) -> Self {
        if stored.version < 2 {
            keep_lens_scale(&mut stored.adjustments);
        }
        let mut meta = Meta {
            rating: stored.rating,
            flag: stored.flag,
            flag_is_explicit: stored.flag_is_explicit,
            rating_is_explicit: stored.rating_is_explicit,
            title: stored.title,
            caption: stored.caption,
            creator: stored.creator,
            copyright: stored.copyright,
            location: stored.location.filter(|location| !location.is_empty()),
            gps: stored.gps,
            cleared: stored.cleared,
            ..Meta::default()
        };
        meta_from_tags(&mut meta, stored.tags.unwrap_or_default());
        ImageMetadata {
            version: stored.version.max(SIDECAR_VERSION),
            meta,
            adjustments: stored.adjustments,
            exif: stored.exif,
            denoise: stored.denoise,
            stack: stored.stack,
            export_framing: stored.export_framing,
            exif_stamp: stored.exif_stamp,
            snapshots: stored.snapshots,
            blobs: stored.blobs,
            capture_time_override: stored.capture_time_override,
            extra: stored.extra,
        }
    }
}

impl From<ImageMetadata> for StoredMetadata {
    fn from(metadata: ImageMetadata) -> Self {
        let tags = tags_from_meta(&metadata.meta);
        let meta = metadata.meta;
        StoredMetadata {
            version: metadata.version,
            rating: meta.rating,
            flag: meta.flag,
            flag_is_explicit: meta.flag_is_explicit,
            rating_is_explicit: meta.rating_is_explicit,
            adjustments: metadata.adjustments,
            tags,
            title: meta.title,
            caption: meta.caption,
            creator: meta.creator,
            copyright: meta.copyright,
            location: meta.location.filter(|location| !location.is_empty()),
            gps: meta.gps,
            cleared: meta.cleared,
            exif: metadata.exif,
            denoise: metadata.denoise,
            stack: metadata.stack,
            export_framing: metadata.export_framing,
            exif_stamp: metadata.exif_stamp,
            snapshots: metadata.snapshots,
            blobs: metadata.blobs,
            capture_time_override: metadata.capture_time_override,
            extra: metadata.extra,
        }
    }
}

impl Default for ImageMetadata {
    fn default() -> Self {
        ImageMetadata {
            version: SIDECAR_VERSION,
            meta: Meta::default(),
            adjustments: Value::Null,
            exif: None,
            denoise: None,
            stack: None,
            export_framing: None,
            exif_stamp: None,
            snapshots: Vec::new(),
            blobs: history::Blobs::new(),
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
    if !develop_defaults.is_empty()
        && crate::render::rapidroom_color_fit::has_only_defaults(adj, source_path)
    {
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
        ("shakeReduction", "shakeReductionEnabled"),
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

    if is_raw
        && adj.get(CAMERA_MATCH_KEY).is_some()
        && differs_from_default(adj, CAMERA_MATCH_KEY, source_path)
    {
        return true;
    }
    // The comparison below has no photo, so no camera match either.
    if is_raw
        && adj[CAMERA_MATCH_KEY].as_bool() == Some(true)
        && camera_match_amount(adj) != camera_match_amount(&develop_defaults_json)
    {
        return true;
    }
    if is_raw {
        let profile = |edit: &Value| {
            ProfileChoice::of(edit).map(|choice| (choice.name, profile_amount(edit)))
        };
        if profile(adj) != profile(&develop_defaults_json) {
            return true;
        }
    }

    let reference = AsShot::reference();
    let render = RenderOptions {
        tonemapper_override,
        non_raw_tonemapper_override: tonemapper_override,
        ..RenderOptions::default()
    };
    // The way strong colours are made to fit is no edit.
    let mut develop_defaults_json = develop_defaults_json;
    crate::render::rapidroom_color_fit::copy_color_fit(adj, &mut develop_defaults_json);
    let current_adj = get_all_adjustments_from_json(adj, is_raw, reference, render);
    let default_adj =
        get_all_adjustments_from_json(&develop_defaults_json, is_raw, reference, render);

    bytemuck::bytes_of(&current_adj) != bytemuck::bytes_of(&default_adj)
}

pub use crate::metadata::rapidroom_sidecar::*;

pub fn parse_sidecar(content: &str) -> Option<ImageMetadata> {
    let mut meta: ImageMetadata = parse_sidecar_metadata(content)?;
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

fn heal_bloated_exif(meta: &mut ImageMetadata) -> bool {
    let mut healed = false;
    if let Some(ref mut exif_map) = meta.exif {
        for val in exif_map.values_mut() {
            if val.len() > 500 {
                *val = truncate_large_exif(val);
                healed = true;
            }
        }
    }
    healed
}

fn read_sidecar(sidecar_path: &Path) -> std::io::Result<(ImageMetadata, bool)> {
    let content = match fs::read_to_string(sidecar_path) {
        Ok(content) => content,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok((ImageMetadata::default(), false));
        }
        Err(e) => return Err(e),
    };
    if content.trim().is_empty() {
        return Ok((ImageMetadata::default(), false));
    }
    let mut meta = parse_sidecar_metadata(&content).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("Unreadable sidecar {}", sidecar_path.display()),
        )
    })?;
    heal_bloated_exif(&mut meta);
    remove_legacy_rating(&mut meta);
    Ok((meta, false))
}

pub fn try_load(sidecar_path: &Path) -> std::io::Result<ImageMetadata> {
    read_sidecar(sidecar_path).map(|(metadata, _)| metadata)
}

pub fn try_load_stamped(
    sidecar_path: &Path,
) -> std::io::Result<(ImageMetadata, Option<crate::catalog::index::rows::Stamp>)> {
    use crate::catalog::index::rows::Stamp;
    for _ in 0..3 {
        let before = Stamp::read(sidecar_path);
        let (metadata, _) = read_sidecar(sidecar_path)?;
        let after = Stamp::read(sidecar_path);
        if before == after {
            return Ok((metadata, after));
        }
    }
    Err(std::io::Error::other("sidecar keeps changing"))
}

/// An error means the photo could not be read and `meta` is as it was: saving a
/// snapshot then would lose the camera data for good.
pub fn fill_missing_exif(meta: &mut ImageMetadata, source_path: &Path) -> std::io::Result<()> {
    use crate::decode::rapidroom_image_loader::{RawBytes, RawFile};
    if meta.exif.is_some() {
        return Ok(());
    }
    if let Some(exif) = read_rrexif_sidecar(source_path) {
        meta.exif = Some(exif);
        return Ok(());
    }
    // A placeholder's file is elsewhere: there is nothing to read.
    if file_ops::is_cloud_placeholder(source_path) {
        return Ok(());
    }
    let file = RawFile::open_or_read(source_path)?;
    let source = source_path.to_string_lossy();
    let exif = crate::metadata::exif_processing::read_exif_data_in(&source, &file);
    if file.read_failed() {
        return Err(std::io::Error::other("file read failed"));
    }
    meta.exif = (!exif.is_empty()).then_some(exif);
    Ok(())
}

pub fn update_sidecar(
    sidecar_path: &Path,
    source_path: &Path,
    update: impl FnOnce(&mut ImageMetadata),
) -> std::io::Result<ImageMetadata> {
    update_sidecar_recorded(sidecar_path, source_path, None, update)
}

pub fn update_sidecar_recorded(
    sidecar_path: &Path,
    source_path: &Path,
    record: Option<&history::Record>,
    update: impl FnOnce(&mut ImageMetadata),
) -> std::io::Result<ImageMetadata> {
    if crate::decode::formats::is_video_project_file(source_path) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "video projects have no sidecar",
        ));
    }
    let recorded = (!has_sidecar(sidecar_path))
        .then(|| {
            // The listing may not have read the .xmp yet.
            let _ = crate::metadata::xmp::try_load_shown(source_path, sidecar_path, false);
            crate::metadata::xmp::recorded_meta(source_path, sidecar_path)
        })
        .flatten();
    let _guard = lock_sidecar(sidecar_path)?;
    let _noted = crate::library::rapidroom_batch_undo::note_write(sidecar_path);
    let existed = has_sidecar(sidecar_path);
    if !existed {
        refuse_missing_photo(source_path)?;
    }
    let (mut metadata, _) = read_sidecar(sidecar_path)?;
    if !existed && let Some(recorded) = &recorded {
        crate::metadata::xmp::seed(&mut metadata, recorded);
    }
    let previous_adjustments = metadata.adjustments.clone();
    let previous_meta = metadata.meta.clone();
    update(&mut metadata);
    if metadata.meta != previous_meta {
        let cleared = crate::metadata::xmp::cleared_fields(
            source_path,
            sidecar_path,
            &previous_meta,
            &metadata.meta,
        );
        metadata.meta.cleared = with_cleared_texts(&metadata.meta, cleared);
    }
    if metadata.adjustments != previous_adjustments
        && !metadata.adjustments.is_null()
        && is_default_adjustments(&metadata.adjustments, source_path)
    {
        metadata.adjustments = Value::Null;
    }
    history::prune(&mut metadata);
    if crate::integrations::immich::is_placeholder(source_path)
        && let Some(parent) = sidecar_path.parent()
    {
        fs::create_dir_all(parent)?;
    }
    let bytes = history::to_sidecar_json(&metadata).map_err(std::io::Error::other)?;
    file_ops::write_file_atomic_unmerged(sidecar_path, &bytes)?;
    if let Some(record) = record {
        history::record(
            source_path,
            sidecar_path,
            &previous_adjustments,
            &metadata.adjustments,
            record,
        );
    }
    notify_written(source_path, sidecar_path, &metadata);
    Ok(metadata)
}

pub fn notify_written(source_path: &Path, sidecar_path: &Path, metadata: &ImageMetadata) {
    if sidecar_path.exists() {
        crate::catalog::index::note_sidecar_written(source_path, sidecar_path, metadata);
    } else {
        crate::catalog::index::note_sidecar_removed(source_path, sidecar_path);
    }
    crate::metadata::xmp::schedule_write(source_path, sidecar_path);
    crate::catalog::lrbridge::record_change(&[source_path.to_path_buf()]);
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
#[path = "rapidroom_sidecar_tests.rs"]
mod tests;

#[cfg(test)]
#[test]
fn rapidroom_26_sidecar_round_trips_through_catalog_metadata() {
    let original = serde_json::json!({
        "version": 1,
        "rating": 0,
        "rating_is_explicit": true,
        "flag_is_explicit": true,
        "tags": ["color:red", "user:Travel|Hawaii", "beach"],
        "adjustments": {"exposure": 0.35, "unknownSetting": {"keep": true}},
        "exportFraming": {"aspectRatio": 1},
        "denoise": {"marked": true},
        "thirdParty": {"keep": [1, 2]}
    });
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("island.jpg");
    let sidecar = get_primary_sidecar_path(&source);
    let bytes = serde_json::to_vec(&original).unwrap();
    fs::write(&sidecar, &bytes).unwrap();
    let (metadata, _) = try_load_stamped(&sidecar).unwrap();
    assert_eq!(fs::read(&sidecar).unwrap(), bytes);
    assert_eq!(metadata.meta.label.as_deref(), Some("red"));
    assert_eq!(metadata.meta.keywords[0], ["Travel", "Hawaii"]);
    assert_eq!(metadata.meta.from_ai[0], ["beach"]);
    update_sidecar(&sidecar, &source, |m| m.title = "New title".into()).unwrap();
    let serialized: Value = serde_json::from_slice(&fs::read(&sidecar).unwrap()).unwrap();
    assert_eq!(serialized["title"], "New title");
    for key in [
        "rating",
        "rating_is_explicit",
        "flag_is_explicit",
        "denoise",
        "adjustments",
        "exportFraming",
        "thirdParty",
        "tags",
    ] {
        assert_eq!(serialized[key], original[key], "{key}");
    }
}
