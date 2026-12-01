use crate::adjustments::lens_correction::{has_lens_selection, same_lens_selection};
use crate::decode::as_shot::AsShot;
use crate::decode::formats::is_video_file;
use crate::library::file_ops;
use crate::metadata::exif_cache::save_exif_to_rrcache;
use crate::metadata::exif_processing::{
    read_exif_data_from_bytes, read_rrexif_sidecar, truncate_large_exif,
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
use std::sync::{Mutex, MutexGuard};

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

// A malformed stack must not make the whole sidecar unreadable.
fn deserialize_stack<'de, D>(
    deserializer: D,
) -> Result<Option<crate::library::photo_stacks::StackMember>, D::Error>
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
        deserialize_with = "deserialize_stack",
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
            extra: serde_json::Map::new(),
        }
    }
}

pub fn apply_user_rating(metadata: &mut ImageMetadata, rating: u8) {
    metadata.rating = rating;
    metadata.rating_is_explicit = true;
    if rating > 0 && metadata.flag == Some(ImageFlag::Reject) {
        apply_user_flag(metadata, None);
    }
}

/// Like `rating_is_explicit`: a flag set or removed in RapidRoom wins over a
/// reject in the .xmp, so a removed reject doesn't come back from XMP sync.
pub fn apply_user_flag(metadata: &mut ImageMetadata, flag: Option<ImageFlag>) {
    metadata.flag = flag;
    metadata.flag_is_explicit = true;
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

pub const SIDECAR_OWNED_FIELDS: [&str; 4] = ["denoise", "appliedPreset", "exportFraming", "stack"];

pub fn preserve_sidecar_owned_fields(
    current: &Value,
    incoming: &mut serde_json::Map<String, Value>,
) {
    for key in SIDECAR_OWNED_FIELDS {
        if let Some(value) = current.get(key) {
            incoming.insert(key.into(), value.clone());
        }
    }
}

static SIDECAR_WRITE_LOCK: Mutex<()> = Mutex::new(());

pub static SIDECAR_LAYOUT_LOCK: Mutex<()> = Mutex::new(());

pub struct SidecarWriteGuard {
    _files: Vec<fs::File>,
    _mutex: MutexGuard<'static, ()>,
}

// All ordinary and dedicated writers acquire in this order. The file guard also
// coordinates the headless CLI with a GUI running in another process.
pub fn lock_sidecar(path: &Path) -> std::io::Result<SidecarWriteGuard> {
    lock_sidecars(&[path.to_path_buf()])
}

// Stack batches keep every destination stable through preflight, publication
// and rollback. Sort physical identities so another process takes OS locks in
// the same order, including paths reached through symlinks.
pub fn lock_sidecars(paths: &[PathBuf]) -> std::io::Result<SidecarWriteGuard> {
    let mut targets = Vec::with_capacity(paths.len());
    for path in paths {
        if file_ops::is_card_read_only_path(path) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                file_ops::CARD_READ_ONLY_ERROR,
            ));
        }
        targets.push(if path.is_symlink() {
            fs::canonicalize(path)?
        } else {
            path.parent()
                .and_then(|p| p.canonicalize().ok())
                .map(|p| p.join(path.file_name().unwrap_or_default()))
                .unwrap_or_else(|| path.clone())
        });
    }
    targets.sort();
    targets.dedup();
    let mutex = SIDECAR_WRITE_LOCK
        .lock()
        .map_err(|_| std::io::Error::other("Sidecar write lock poisoned"))?;
    let files = targets
        .iter()
        .map(|p| lock_sidecar_file(p))
        .collect::<std::io::Result<Vec<_>>>()?;
    Ok(SidecarWriteGuard {
        _files: files,
        _mutex: mutex,
    })
}

fn lock_sidecar_file(path: &Path) -> std::io::Result<fs::File> {
    let target = if path.is_symlink() {
        fs::canonicalize(path)?
    } else {
        path.to_path_buf()
    };
    let name = target
        .file_name()
        .ok_or_else(|| std::io::Error::other("Missing filename"))?
        .to_string_lossy();
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(target.with_file_name(format!(".{name}.rapidroom-lock")))?;
    file.lock()?;
    Ok(file)
}

#[cfg(test)]
pub fn lock_sidecar_as_external_writer(path: &Path) -> std::io::Result<fs::File> {
    // Simulate a different process: it has its own mutex but shares the OS lock.
    lock_sidecar_file(path)
}

/// The `.rrdata` half of [`file_ops::write_file_atomically`] for a caller that already holds
/// `lock_sidecar`/`lock_sidecars` for `path`: keeps the RapidRoom-owned fields.
pub fn write_sidecar_locked(path: &Path, contents: impl AsRef<[u8]>) -> std::io::Result<()> {
    let mut bytes = contents.as_ref().to_vec();
    if let Ok(existing) = fs::read(path)
        && let Ok(current) = serde_json::from_slice::<Value>(&existing)
        && SIDECAR_OWNED_FIELDS
            .iter()
            .any(|key| current.get(key).is_some())
    {
        // Ordinary edit/EXIF/rating writers can hold stale snapshots. Each dedicated
        // transaction owns its destination field, including an explicit null clear.
        let mut incoming: Value = serde_json::from_slice(&bytes).map_err(std::io::Error::other)?;
        let object = incoming
            .as_object_mut()
            .ok_or_else(|| std::io::Error::other("Sidecar must be a JSON object"))?;
        preserve_sidecar_owned_fields(&current, object);
        bytes = serde_json::to_vec_pretty(&incoming).map_err(std::io::Error::other)?;
    }
    // Retain the exact-byte/non-JSON contract when there are no owned fields.
    file_ops::write_file_atomically_unmerged(path, bytes)
}

pub fn metadata_bytes_preserving_owned(
    path: &Path,
    metadata: &ImageMetadata,
) -> std::io::Result<Vec<u8>> {
    let mut value = serde_json::to_value(metadata).map_err(std::io::Error::other)?;
    if let Ok(bytes) = fs::read(path)
        && let Ok(current) = serde_json::from_slice::<Value>(&bytes)
    {
        preserve_sidecar_owned_fields(&current, value.as_object_mut().unwrap());
    }
    serde_json::to_vec_pretty(&value).map_err(std::io::Error::other)
}

pub fn update_applied_preset(path: &Path, record: Value) -> Result<(), String> {
    update_applied_preset_with_adjustments(path, record, None)
}

pub fn update_applied_preset_with_adjustments(
    path: &Path,
    record: Value,
    adjustments: Option<Value>,
) -> Result<(), String> {
    let _guard = lock_sidecar(path).map_err(|e| e.to_string())?;
    let mut metadata = match fs::read(path) {
        Ok(bytes) => serde_json::from_slice::<Value>(&bytes).map_err(|e| e.to_string())?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            serde_json::to_value(ImageMetadata::default()).map_err(|e| e.to_string())?
        }
        Err(error) => return Err(error.to_string()),
    };
    metadata
        .as_object_mut()
        .ok_or("Invalid photo metadata")?
        .insert("appliedPreset".into(), record);
    if let Some(adjustments) = adjustments {
        metadata
            .as_object_mut()
            .ok_or("Invalid photo metadata")?
            .insert("adjustments".into(), adjustments);
    }
    let bytes = serde_json::to_vec_pretty(&metadata).map_err(|e| e.to_string())?;
    file_ops::write_file_atomically_unmerged(path, bytes).map_err(|e| e.to_string())
}

pub fn update_export_framing(
    path: &Path,
    update: impl FnOnce(&Value) -> Result<Value, String>,
) -> Result<(), String> {
    let _guard = lock_sidecar(path).map_err(|e| e.to_string())?;
    let mut metadata = match fs::read(path) {
        Ok(bytes) => serde_json::from_slice::<Value>(&bytes).map_err(|e| e.to_string())?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            serde_json::to_value(ImageMetadata::default()).map_err(|e| e.to_string())?
        }
        Err(error) => return Err(error.to_string()),
    };
    let framing = update(&metadata)?;
    metadata
        .as_object_mut()
        .ok_or("Invalid photo metadata")?
        .insert("exportFraming".into(), framing);
    let bytes = serde_json::to_vec_pretty(&metadata).map_err(|e| e.to_string())?;
    file_ops::write_file_atomically_unmerged(path, bytes).map_err(|e| e.to_string())
}

fn warn_unreadable(path: &Path, reason: &str) {
    log::warn!(
        "Sidecar {} cannot be read ({reason}); it will not be overwritten",
        path.display()
    );
}

/// Called by every sidecar writer while it holds the sidecar lock.
pub fn refuse_unreadable_overwrite(path: &Path) -> std::io::Result<()> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let readable = std::str::from_utf8(&bytes)
        .is_ok_and(|text| text.trim().is_empty() || parse_sidecar_metadata(text).is_some());
    if readable {
        return Ok(());
    }
    warn_unreadable(path, "write-time validation");
    Err(std::io::Error::other(format!(
        "The edits in {} could not be read, so they were not overwritten. Fix or move the file and try again.",
        path.display()
    )))
}

/// Parse a sidecar the way the editor does. Older or hand-written files may lack
/// the bookkeeping fields (`version`, `rating`) that the next save fills in.
/// `None` means the bytes are not a usable sidecar.
pub fn parse_sidecar_metadata(content: &str) -> Option<ImageMetadata> {
    let mut value: serde_json::Value = serde_json::from_str(content).ok()?;
    let object = value.as_object_mut()?;
    object.entry("version").or_insert(serde_json::json!(1));
    object.entry("rating").or_insert(serde_json::json!(0));
    serde_json::from_value(value).ok()
}

fn read_sidecar(sidecar_path: &Path) -> (ImageMetadata, bool) {
    if !sidecar_path.exists() {
        return (ImageMetadata::default(), false);
    }

    let Ok(bytes) = fs::read(sidecar_path) else {
        return (ImageMetadata::default(), false);
    };
    let Ok(content) = String::from_utf8(bytes) else {
        warn_unreadable(sidecar_path, "not UTF-8");
        return (ImageMetadata::default(), false);
    };

    let mut meta = if content.trim().is_empty() {
        ImageMetadata::default()
    } else if let Some(meta) = parse_sidecar_metadata(&content) {
        meta
    } else {
        warn_unreadable(sidecar_path, "invalid or mistyped fields");
        return (ImageMetadata::default(), false);
    };
    let mut healed = false;

    if let Some(ref mut exif_map) = meta.exif {
        for val in exif_map.values_mut() {
            if val.len() > 500 {
                *val = truncate_large_exif(val);
                healed = true;
            }
        }
    }

    healed |= remove_legacy_rating(&mut meta);
    (meta, healed)
}

/// Upstream's parser on RapidRoom's lenient reader: drops a legacy `rating` key from the adjustments.
pub fn parse_sidecar(content: &str) -> Option<ImageMetadata> {
    let mut meta = parse_sidecar_metadata(content)?;
    remove_legacy_rating(&mut meta);
    Some(meta)
}

fn remove_legacy_rating(meta: &mut ImageMetadata) -> bool {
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

pub fn load_sidecar(sidecar_path: &Path) -> ImageMetadata {
    // Each sidecar is atomically replaced; readers see a complete old or new
    // document and need not serialize a whole folder behind metadata writes.
    let (meta, healed) = read_sidecar(sidecar_path);
    if healed {
        // Reload under the shared write guard before persisting normalization:
        // a read snapshot must not overwrite a concurrent edit.
        if update_sidecar_file(sidecar_path, |_| {}).is_ok() {
            log::info!(
                "Auto-healed bloated sidecar for: {}",
                sidecar_path.display()
            );
        }
    }
    meta
}

// Safe inside a sidecar transaction: normalization here never acquires a
// second write guard. The transaction's caller publishes the normalized data.
pub fn load_sidecar_unlocked(sidecar_path: &Path) -> ImageMetadata {
    read_sidecar(sidecar_path).0
}

/// Seed only an unedited image; existing sidecar framing stays in the original
/// full DefaultCrop coordinate system. Reading does not write a sidecar.
pub fn load_sidecar_with_camera_crop(sidecar_path: &Path, source_path: &Path) -> ImageMetadata {
    let mut meta = load_sidecar(sidecar_path);
    if meta.adjustments.is_null() {
        crate::decode::raw_processing::apply_camera_crop_default_from_path(
            &mut meta.adjustments,
            source_path,
        );
    }
    meta
}

pub fn load_sidecar_with_exif(sidecar_path: &Path, source_path: &Path) -> ImageMetadata {
    let mut meta = load_sidecar_with_camera_crop(sidecar_path, source_path);

    if meta.exif.is_none() {
        if let Some(cached_exif) = read_rrexif_sidecar(source_path) {
            meta.exif = Some(cached_exif);
        } else {
            let source_path_str = source_path.to_string_lossy();
            let extracted_exif = if let Ok(mmap) = file_ops::read_file_mapped(source_path) {
                read_exif_data(&source_path_str, &mmap)
            } else if let Ok(bytes) = std::fs::read(source_path) {
                read_exif_data(&source_path_str, &bytes)
            } else {
                std::collections::HashMap::new()
            };

            if !extracted_exif.is_empty() {
                meta.exif = Some(extracted_exif);
            }
        }
    }

    meta
}

/// RapidRoom's locked, atomic sidecar updater.
/// RapidRoom never deletes a sidecar that holds only defaults: RapidRoom sidecars also carry
/// explicit unrated/unflagged choices, framing, denoise and stack membership.
pub fn update_sidecar_file(
    sidecar_path: &Path,
    update: impl FnOnce(&mut ImageMetadata),
) -> Result<ImageMetadata, String> {
    let _guard = lock_sidecar(sidecar_path).map_err(|e| e.to_string())?;
    let mut metadata = load_sidecar_unlocked(sidecar_path);
    update(&mut metadata);
    let bytes =
        metadata_bytes_preserving_owned(sidecar_path, &metadata).map_err(|e| e.to_string())?;
    file_ops::write_file_atomically_unmerged(sidecar_path, bytes).map_err(|error| {
        format!(
            "Failed to save metadata to {}: {error}",
            sidecar_path.display()
        )
    })?;
    Ok(metadata)
}

/// Upstream's sidecar update API, routed through RapidRoom's locked, atomic writer.
/// RapidRoom never deletes a sidecar that holds only defaults: RapidRoom sidecars also carry
/// explicit unrated/unflagged choices, framing, denoise and stack membership.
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
    if !create && !primary.exists() {
        return Ok(false);
    }
    let _guard = lock_sidecar(&primary)?;
    if !create && !primary.exists() {
        return Ok(false);
    }
    let mut metadata = load_sidecar_unlocked(&primary);
    update(&mut metadata);
    let bytes = metadata_bytes_preserving_owned(&primary, &metadata)?;
    file_ops::write_file_atomically_unmerged(&primary, bytes)?;
    Ok(true)
}

pub fn read_exif_data(path: &str, file_bytes: &[u8]) -> HashMap<String, String> {
    read_exif_data_with_options(path, file_bytes, false)
}

pub fn read_exif_data_read_only(path: &str, file_bytes: &[u8]) -> HashMap<String, String> {
    read_exif_data_with_options(path, file_bytes, true)
}

fn read_exif_data_with_options(
    path: &str,
    file_bytes: &[u8],
    read_only: bool,
) -> HashMap<String, String> {
    let source_path = Path::new(path);

    if let Some(cached_exif) = read_rrexif_sidecar(source_path) {
        return cached_exif;
    }

    let exif_map = if is_video_file(path) {
        crate::video::ffmpeg::probe(source_path)
            .map(|info| info.as_exif())
            .unwrap_or_default()
    } else {
        read_exif_data_from_bytes(path, file_bytes)
    };
    if !read_only
        && !exif_map.is_empty()
        && let Ok(false) = update_primary_metadata(source_path, false, |metadata| {
            metadata.exif = Some(exif_map.clone());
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

    let primary = get_primary_sidecar_path(source_path);
    if primary.exists() {
        let Ok(_guard) = lock_sidecar(&primary) else {
            return;
        };
        if !primary.exists() {
            save_exif_to_rrcache(source_path, exif_map);
            return;
        }
        let mut metadata = load_sidecar_unlocked(&primary);
        if metadata.exif.is_none() {
            metadata.exif = Some(exif_map);
            if let Ok(bytes) = metadata_bytes_preserving_owned(&primary, &metadata) {
                let _ = file_ops::write_file_atomically_unmerged(&primary, bytes);
            }
        }
    } else {
        save_exif_to_rrcache(source_path, exif_map);
    }
}

#[cfg(test)]
mod card_mode_tests {
    use super::*;
    use crate::library::file_ops::card_mode_test_support::{CardMode, folders, snapshot};

    fn bloated_sidecar() -> String {
        format!(
            r#"{{"version":1,"rating":0,"adjustments":{{}},"exif":{{"MakerNote":"{}"}}}}"#,
            "x".repeat(2000)
        )
    }

    #[test]
    fn sidecar_auto_heal_refuses_the_card() {
        let f = folders();
        let card_sidecar = f.dcim.join("IMG_0001.jpg.rrdata");
        let library_sidecar = f.library.join("IMG_0001.jpg.rrdata");
        fs::write(&card_sidecar, bloated_sidecar()).unwrap();
        fs::write(&library_sidecar, bloated_sidecar()).unwrap();
        {
            let _mode = CardMode::on(&f.card);
            let before = snapshot(&f.card);
            let meta = load_sidecar(&card_sidecar);
            assert!(meta.exif.unwrap()["MakerNote"].len() < 500);
            assert_eq!(snapshot(&f.card), before);
        }
        let _mode = CardMode::off();
        load_sidecar(&library_sidecar);
        assert!(fs::read_to_string(&library_sidecar).unwrap().len() < 1000);
    }

    fn save_exif(image_path: &Path, metadata: &ImageMetadata) -> std::io::Result<bool> {
        update_primary_metadata(image_path, true, |current| {
            current.exif = metadata.exif.clone()
        })
    }

    #[test]
    fn exif_sidecar_save_refuses_the_card() {
        let f = folders();
        let metadata = ImageMetadata {
            exif: Some(HashMap::from([("Make".to_string(), "Canon".to_string())])),
            ..Default::default()
        };
        {
            let _mode = CardMode::on(&f.card);
            let before = snapshot(&f.card);
            assert!(save_exif(&f.dcim.join("IMG_0001.jpg"), &metadata).is_err());
            assert!(save_exif(&f.dcim.join("IMG_0002.jpg"), &metadata).is_err());
            assert_eq!(snapshot(&f.card), before);
        }
        let _mode = CardMode::off();
        save_exif(&f.library.join("IMG_0001.jpg"), &metadata).unwrap();
        assert!(
            fs::read_to_string(f.library.join("IMG_0001.jpg.rrdata"))
                .unwrap()
                .contains("Canon")
        );
    }
}

#[cfg(test)]
mod export_framing_sidecar_transactions {
    use super::*;
    use crate::library::sidecars::parse_virtual_path;
    use serde_json::json;

    #[test]
    fn framing_and_stale_edit_saves_preserve_each_others_owned_fields() {
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("photo.jpg");
        let (_, primary) = parse_virtual_path(raw.to_str().unwrap());
        let (_, copy) = parse_virtual_path(&format!("{}?vc=1", raw.display()));
        let original = json!({"version":1,"adjustments":{"exposure":0,"crop":{"x":12,"y":8,"width":400,"height":300}},"rating":4,"flag":"pick","tags":["trip"],"unknown":{"preserve":true}});
        file_ops::write_file_atomically(&primary, serde_json::to_vec(&original).unwrap()).unwrap();
        file_ops::write_file_atomically(&copy, serde_json::to_vec(&original).unwrap()).unwrap();
        let mut old_editor_snapshot = original.clone();
        update_export_framing(&primary, |_| {
            Ok(json!({"instagram":{"version":1,"frame":{"x":0.2}}}))
        })
        .unwrap();
        let after_frame: Value = serde_json::from_slice(&fs::read(&primary).unwrap()).unwrap();
        let mut without_frame = after_frame.clone();
        without_frame
            .as_object_mut()
            .unwrap()
            .remove("exportFraming");
        assert_eq!(without_frame, original);
        old_editor_snapshot["adjustments"]["exposure"] = json!(1.2);
        // This save began before the framing transaction and finishes afterward.
        file_ops::write_file_atomically(
            &primary,
            serde_json::to_vec(&old_editor_snapshot).unwrap(),
        )
        .unwrap();
        let saved: Value = serde_json::from_slice(&fs::read(&primary).unwrap()).unwrap();
        assert_eq!(saved["adjustments"], old_editor_snapshot["adjustments"]);
        assert_eq!(saved["exportFraming"], after_frame["exportFraming"]);
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(&copy).unwrap()).unwrap(),
            original
        );
        update_export_framing(&primary, |_| {
            Ok(json!({"instagram":{"version":1,"frame":{"x":0.3}}}))
        })
        .unwrap();
        let saved: Value = serde_json::from_slice(&fs::read(&primary).unwrap()).unwrap();
        assert_eq!(saved["adjustments"], old_editor_snapshot["adjustments"]);
        assert_eq!(saved["rating"], original["rating"]);
        assert_eq!(saved["unknown"], original["unknown"]);
    }

    #[test]
    fn framing_refuses_to_replace_unreadable_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let sidecar = dir.path().join("photo.jpg.rrdata");
        fs::write(&sidecar, b"{ broken sidecar").unwrap();
        assert!(update_export_framing(&sidecar, |_| Ok(json!({"instagram":null}))).is_err());
        assert_eq!(fs::read(sidecar).unwrap(), b"{ broken sidecar");
    }
}

#[cfg(test)]
mod unreadable_sidecar_tests {
    use super::*;
    use crate::library::sidecars::parse_virtual_path;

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
        let opened = load_sidecar_with_exif(&sidecar, &source);
        assert_eq!(opened.adjustments["exposure"], 0.4);
        assert_eq!(fs::read(&sidecar).unwrap(), before, "opening never writes");
        let exif = std::collections::HashMap::from([("Make".to_string(), "SONY".to_string())]);
        update_sidecar_file(&sidecar, |metadata| metadata.exif = Some(exif.clone())).unwrap();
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
            let loaded = load_sidecar_with_exif(&sidecar, &source);
            assert!(loaded.adjustments.is_null(), "reads fall back to defaults");
            assert!(update_sidecar_file(&sidecar, |m| m.rating = 3).is_err());
            assert!(set_sidecar_flag_for_test(&sidecar).is_err());
            assert_eq!(fs::read(&sidecar).unwrap(), bytes, "original bytes kept");
            fs::write(
                &sidecar,
                r#"{"version":1,"rating":0,"adjustments":{"exposure":2}}"#,
            )
            .unwrap();
            assert!(update_sidecar_file(&sidecar, |m| m.rating = 3).is_ok());
            assert_eq!(load_sidecar(&sidecar).rating, 3);
        }
    }

    fn set_sidecar_flag_for_test(sidecar: &Path) -> std::io::Result<()> {
        let _guard = lock_sidecar(sidecar)?;
        file_ops::write_file_atomically_unmerged(sidecar, b"{}")
    }

    #[test]
    fn a_blank_sidecar_is_ordinary_defaults_and_stays_writable() {
        let dir = tempfile::tempdir().unwrap();
        let (_, sidecar) = photo(dir.path());
        fs::write(&sidecar, "  \n").unwrap();
        assert!(load_sidecar(&sidecar).adjustments.is_null());
        assert!(update_sidecar_file(&sidecar, |m| m.rating = 2).is_ok());
    }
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
