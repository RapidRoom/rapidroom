use image::DynamicImage;
use std::borrow::Cow;
use std::collections::HashMap;

use crate::adjustments::dcp::library::{CAMERA_PROFILE_AMOUNT_KEY, CAMERA_PROFILE_KEY};
use crate::adjustments::negative_conversion;
use crate::app::state::AppState;
use crate::decode::as_shot::AsShot;
use crate::decode::baseline_exposure::{BaselineOptions, RawExposure};
use crate::decode::camera_match::CameraMatch;
#[cfg(test)]
use crate::render::geometry::apply_geometry_warp;
use crate::render::geometry::{
    IntoCowImage, apply_coarse_rotation, apply_crop, apply_flip, apply_rotation, crop_in_pixels,
};
use crate::render::options::RenderOptions;
use crate::render::rapidroom_color_fit::{COLOR_FIT_KEY, COLOR_FIT_VERSION, SAME_WITHOUT_EDITS};
use serde_json::{Value, json};
use std::sync::OnceLock;

const EFFECT_MAP_KEYS: [&str; 4] = [
    "lensBlurDepthMap",
    "fogDepthMap",
    "motionBlurDepthMap",
    "relightNormalMap",
];
const CACHED_PREFIX: &str = "__cached__:";

pub fn hydrate_sub_masks(
    sub_masks: &mut Vec<serde_json::Value>,
    cache: &mut HashMap<String, serde_json::Value>,
) {
    for sub_mask in sub_masks {
        let id = sub_mask
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();

        if id.is_empty() {
            continue;
        }

        let scale_id = format!("maskScale:{id}");
        if let Some(params) = sub_mask
            .get_mut("parameters")
            .and_then(|p| p.as_object_mut())
        {
            let keys_to_check = ["mask_data_base64", "maskDataBase64"];
            for key in keys_to_check {
                if params.contains_key(key) {
                    let val = params.get(key).unwrap();
                    if !val.is_null() {
                        cache.insert(id.clone(), val.clone());
                        match params.get("maskScale") {
                            Some(scale) => cache.insert(scale_id.clone(), scale.clone()),
                            None => cache.remove(&scale_id),
                        };
                    } else {
                        if let Some(cached_data) = cache.get(&id) {
                            params.insert(key.to_string(), cached_data.clone());
                            match cache.get(&scale_id) {
                                Some(scale) => params.insert("maskScale".into(), scale.clone()),
                                None => params.remove("maskScale"),
                            };
                        }
                    }
                }
            }
        }
    }
}

pub fn hydrate_adjustments(state: &tauri::State<AppState>, adjustments: &mut serde_json::Value) {
    let mut cache = state.patch_cache.lock().unwrap();

    if let Some(patches) = adjustments
        .get_mut("aiPatches")
        .and_then(|v| v.as_array_mut())
    {
        for patch in patches {
            let id = patch
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();

            if !id.is_empty() {
                let data = &patch["patchData"];
                let is_cached = data
                    .as_str()
                    .is_some_and(|data| data.starts_with(CACHED_PREFIX));

                if is_cached {
                    patch["patchData"] = cache.get(&id).cloned().unwrap_or(Value::Null);
                } else if !data.is_null() {
                    cache.insert(id, data.clone());
                }
            }

            if let Some(sub_masks) = patch.get_mut("subMasks").and_then(|v| v.as_array_mut()) {
                hydrate_sub_masks(sub_masks, &mut cache);
            }
        }
    }

    if let Some(masks) = adjustments.get_mut("masks").and_then(|v| v.as_array_mut()) {
        for mask_container in masks {
            if let Some(sub_masks) = mask_container
                .get_mut("subMasks")
                .and_then(|v| v.as_array_mut())
            {
                hydrate_sub_masks(sub_masks, &mut cache);
            }
        }
    }

    let effect_map_ids = adjustments
        .as_object_mut()
        .and_then(|obj| obj.remove("effectMapIds"));

    for key in EFFECT_MAP_KEYS {
        let cached_id = adjustments
            .get(key)
            .and_then(|v| v.as_str())
            .and_then(|v| v.strip_prefix(CACHED_PREFIX))
            .map(str::to_owned);

        if let Some(id) = cached_id {
            adjustments[key] = cache
                .get(&format!("effectMap:{}", id))
                .cloned()
                .unwrap_or(serde_json::Value::Null);
        } else if let Some(id) = effect_map_ids
            .as_ref()
            .and_then(|ids| ids.get(key))
            .and_then(|v| v.as_u64())
            && let Some(value) = adjustments.get(key).filter(|v| v.is_string())
        {
            cache.insert(format!("effectMap:{}", id), value.clone());
        }
    }
}

pub fn apply_orientation_and_flip<'a, I: IntoCowImage<'a>>(
    image: I,
    adjustments: &serde_json::Value,
) -> Cow<'a, DynamicImage> {
    let orientation_steps = adjustments["orientationSteps"].as_u64().unwrap_or(0) as u8;
    let flip_horizontal = adjustments["flipHorizontal"].as_bool().unwrap_or(false);
    let flip_vertical = adjustments["flipVertical"].as_bool().unwrap_or(false);

    let coarse_rotated_image = apply_coarse_rotation(image.into_cow(), orientation_steps);
    apply_flip(coarse_rotated_image, flip_horizontal, flip_vertical)
}

pub fn apply_spatial_transformations<'a, I: IntoCowImage<'a>>(
    image: I,
    adjustments: &serde_json::Value,
) -> (Cow<'a, DynamicImage>, (f32, f32)) {
    let rotation_degrees = adjustments["rotation"].as_f64().unwrap_or(0.0) as f32;

    let flipped_image = apply_orientation_and_flip(image, adjustments);
    let rotated_image = apply_rotation(flipped_image, rotation_degrees);

    let crop_data = crop_in_pixels(
        &adjustments["crop"],
        rotated_image.width() as f64,
        rotated_image.height() as f64,
    );
    let crop_json = serde_json::to_value(crop_data).unwrap_or(serde_json::Value::Null);
    let cropped_image = apply_crop(rotated_image, &crop_json);

    let unscaled_crop_offset = crop_data.map_or((0.0, 0.0), |c| (c.x as f32, c.y as f32));

    (cropped_image, unscaled_crop_offset)
}

pub fn transformed_dimensions(
    width: u32,
    height: u32,
    adjustments: &serde_json::Value,
) -> (u32, u32) {
    let orientation_steps = adjustments["orientationSteps"].as_u64().unwrap_or(0) as u8;
    let (w, h) = if matches!(orientation_steps, 1 | 3) {
        (height, width)
    } else {
        (width, height)
    };

    let crop = crop_in_pixels(&adjustments["crop"], w as f64, h as f64);
    crop.and_then(|c| {
        let (x, y) = (c.x.round() as u32, c.y.round() as u32);
        let (crop_w, crop_h) = (c.width.round() as u32, c.height.round() as u32);
        (crop_w > 0 && crop_h > 0 && x < w && y < h)
            .then(|| ((w - x).min(crop_w), (h - y).min(crop_h)))
    })
    .unwrap_or((w, h))
}

#[cfg(test)]
pub fn apply_all_transformations<'a, I: IntoCowImage<'a>>(
    image: I,
    adjustments: &serde_json::Value,
) -> (Cow<'a, DynamicImage>, (f32, f32)) {
    let start_time = std::time::Instant::now();
    let image = image.into_cow();

    let warped_image = apply_geometry_warp(image, "", adjustments);
    let (cropped_image, unscaled_crop_offset) =
        apply_spatial_transformations(warped_image, adjustments);

    let total_duration = start_time.elapsed();
    log::info!("apply_all_transformations took {:.2?}", total_duration);

    (cropped_image, unscaled_crop_offset)
}

const BASELINE_EXPOSURE_KEY: &str = "baselineExposure";
const CAMERA_EXPOSURE_COMPENSATION_KEY: &str = "cameraExposureCompensation";
pub const CAMERA_MATCH_KEY: &str = "cameraMatch";
pub const CAMERA_MATCH_AMOUNT_KEY: &str = "cameraMatchAmount";

/// How much of Match Camera shows, 0 to 1. Edits without the value have all of it.
pub fn camera_match_amount(adjustments: &Value) -> f32 {
    adjustments[CAMERA_MATCH_AMOUNT_KEY]
        .as_f64()
        .map_or(1.0, |percent| (percent / 100.0).clamp(0.0, 1.0) as f32)
}

pub fn mark_baseline_exposure(adjustments: &mut Value) {
    if let Some(object) = adjustments.as_object_mut() {
        object.insert(BASELINE_EXPOSURE_KEY.to_string(), Value::Bool(true));
    }
}

/// RapidRoom: the fresh-photo exposure policy before develop defaults are applied.
pub fn base_default_adjustments() -> Value {
    let mut adjustments = json!({});
    mark_baseline_exposure(&mut adjustments);
    adjustments[CAMERA_EXPOSURE_COMPENSATION_KEY] = Value::Bool(true);
    adjustments
}

/// `default_adjustments` without the in-camera crop, which only the raw's header holds.
pub fn uncropped_default_adjustments(path: &std::path::Path) -> Value {
    let mut adjustments = base_default_adjustments();
    crate::adjustments::develop_defaults::apply_overlay(&mut adjustments, path);
    crate::render::rapidroom_color_fit::mark_unedited(&mut adjustments, path);
    adjustments
}

pub fn default_adjustments(path: &std::path::Path) -> Value {
    let mut adjustments = uncropped_default_adjustments(path);
    crate::decode::raw_processing::apply_camera_crop_default_from_path(&mut adjustments, path);
    adjustments
}

/// The source's Match Camera Amount and camera profile, so a picture made from it starts from the
/// same look.
pub fn copy_camera_look(source: &Value, target: &mut Value) {
    for key in [
        CAMERA_MATCH_AMOUNT_KEY,
        CAMERA_PROFILE_KEY,
        CAMERA_PROFILE_AMOUNT_KEY,
    ] {
        if let Some(value) = source.get(key) {
            target[key] = value.clone();
        }
    }
}

pub fn copy_exposure_policy(source: &Value, target: &mut Value) {
    for key in [BASELINE_EXPOSURE_KEY, CAMERA_EXPOSURE_COMPENSATION_KEY] {
        target[key] = Value::Bool(
            source.is_null() || source.get(key).and_then(Value::as_bool).unwrap_or(false),
        );
    }
}

pub fn differs_from_default(adjustments: &Value, key: &str, path: &std::path::Path) -> bool {
    let factory = default_adjustment_values().and_then(|factory| factory.get(key));
    let overlay = crate::adjustments::develop_defaults::overlay(path);
    let stored = adjustments.get(key).filter(|v| !v.is_null()).or(factory);
    let default = overlay.get(key).or(factory);
    match (stored, default) {
        (Some(stored), Some(default)) => !json_values_equal(stored, default),
        (stored, default) => stored != default,
    }
}

pub fn factory_adjustments() -> Option<&'static serde_json::Map<String, Value>> {
    default_adjustment_values()
}

pub fn neutral_adjustments() -> Value {
    let mut adjustments = default_adjustment_values()
        .cloned()
        .map_or_else(|| json!({}), Value::Object);
    mark_baseline_exposure(&mut adjustments);
    adjustments
}

pub fn is_unedited(adjustments: &Value) -> bool {
    match adjustments {
        Value::Null => true,
        Value::Object(map) => {
            map.get(BASELINE_EXPOSURE_KEY).and_then(Value::as_bool) == Some(true)
                && map.iter().all(|(key, value)| match key.as_str() {
                    BASELINE_EXPOSURE_KEY => true,
                    CAMERA_EXPOSURE_COMPENSATION_KEY => value.as_bool() == Some(true),
                    COLOR_FIT_KEY => {
                        matches!(value.as_u64(), Some(SAME_WITHOUT_EDITS | COLOR_FIT_VERSION))
                    }
                    _ => false,
                })
        }
        _ => false,
    }
}

fn default_adjustment_values() -> Option<&'static serde_json::Map<String, Value>> {
    static DEFAULTS: OnceLock<Option<serde_json::Map<String, Value>>> = OnceLock::new();
    DEFAULTS
        .get_or_init(|| {
            serde_json::from_str(include_str!("../../../src/utils/defaultAdjustments.json"))
                .map_err(|e| log::error!("Failed to parse defaultAdjustments.json: {}", e))
                .ok()
        })
        .as_ref()
}

fn json_values_equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(x, y)| json_values_equal(x, y))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(key, x)| y.get(key).is_some_and(|y| json_values_equal(x, y)))
        }
        _ => a == b,
    }
}

fn is_null_or_all_true(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Object(map) => map.values().all(|v| v.as_bool() == Some(true)),
        _ => false,
    }
}

pub fn is_default_adjustments(adjustments: &Value, path: &std::path::Path) -> bool {
    let map = match adjustments {
        Value::Null => return true,
        Value::Object(map) => map,
        _ => return false,
    };
    let Some(factory) = default_adjustment_values() else {
        return false;
    };
    let overlay = crate::adjustments::develop_defaults::overlay(path);

    if map.get(BASELINE_EXPOSURE_KEY).and_then(Value::as_bool) != Some(true) {
        return false;
    }

    let overlay_satisfied = overlay.iter().all(|(key, value)| {
        map.contains_key(key)
            || factory
                .get(key)
                .is_some_and(|factory| json_values_equal(value, factory))
    });

    overlay_satisfied
        && crate::render::rapidroom_color_fit::is_as_unedited(adjustments, path)
        && map.iter().all(|(key, value)| match key.as_str() {
            BASELINE_EXPOSURE_KEY | COLOR_FIT_KEY => true,
            "activeTools" => is_null_or_all_true(value),
            // The defaults as 2.9 saved them. Version 3 of the Auto lens correction only finds
            // more lenses.
            "cameraLensCorrectionVersion" if overlay.contains_key(key) => {
                value.as_u64().is_some_and(|version| {
                    version >= crate::adjustments::rapidroom_lens::EMBEDDED_LENS_POLICY_VERSION
                })
            }
            _ => overlay
                .get(key)
                .or_else(|| factory.get(key))
                .is_some_and(|default| json_values_equal(value, default)),
        })
}

fn uses_baseline_exposure(adjustments: &Value) -> bool {
    adjustments.is_null()
        || adjustments
            .get(BASELINE_EXPOSURE_KEY)
            .and_then(Value::as_bool)
            .unwrap_or(false)
}

fn effective_baseline_exposure(
    adjustments: &Value,
    as_shot: AsShot,
    options: BaselineOptions,
) -> f32 {
    if uses_baseline_exposure(adjustments) {
        let camera_compensation = adjustments.is_null()
            || adjustments
                .get(CAMERA_EXPOSURE_COMPENSATION_KEY)
                .and_then(Value::as_bool)
                .unwrap_or(false);
        if camera_compensation {
            as_shot
                .exposure
                .camera_compensation(options.compensate_highlight_preservation)
        } else {
            as_shot.exposure.compensation(options)
        }
    } else {
        0.0
    }
}

#[derive(Clone, Copy)]
pub struct BaseLook {
    pub agx: bool,
    pub exposure: f32,
    pub camera_match: Option<CameraMatch>,
    /// How much of the match shows over the unmatched rendering; 1 without a match.
    pub camera_amount: f32,
}

/// A converted negative is rendered like any other non-raw photo.
pub fn rendered_as(
    adjustments: &Value,
    is_raw: bool,
    as_shot: AsShot,
    render: RenderOptions,
) -> (bool, AsShot, RenderOptions) {
    if !negative_conversion::is_enabled(adjustments) {
        return (is_raw, as_shot, render);
    }
    (
        false,
        AsShot {
            exposure: AsShot::reference().exposure,
            ..as_shot
        },
        RenderOptions {
            tonemapper_override: render.non_raw_tonemapper_override,
            ..render
        },
    )
}

/// Lightroom brightens every camera by a value of its own before the profile. This stands in for
/// cameras whose value nobody told us. It rests on five photos, one per camera, measured on the
/// scale of our raws: three Sony (0.25 EV each), a Canon EOS R6 Mark II (0.32) and a Nikon Zf
/// (0.40). A measured value for a camera should replace it.
const TYPICAL_PROFILE_START: f32 = 0.3;

/// The values in `camera_baseline` (decode/baseline_exposure.rs) are Adobe's, for raws that are
/// white at 16383. Ours are white where the camera says, at 15360 for both cameras in that list,
/// which makes the same photo brighter by log2((16383 - 512) / (15360 - 512)).
const CAMERA_WHITE_EXCESS: f32 = 0.096;

/// The exposure Lightroom starts from under a profile. A DNG states its own, on its own scale.
fn profile_start(exposure: RawExposure) -> f32 {
    match (exposure.dng_baseline, exposure.camera_baseline) {
        (Some(stated), _) => stated,
        (None, Some(adobe)) => adobe - CAMERA_WHITE_EXCESS,
        (None, None) => TYPICAL_PROFILE_START,
    }
}

pub fn base_look(
    adjustments: &Value,
    is_raw: bool,
    as_shot: AsShot,
    render: RenderOptions,
) -> BaseLook {
    let unmatched = || effective_baseline_exposure(adjustments, as_shot, render.baseline);
    if crate::adjustments::dcp::library::has_profile(adjustments, is_raw, as_shot) {
        // The profile brings its own tone curve, and the exposure Lightroom starts from.
        let exposure = as_shot.exposure;
        let profiled = profile_start(exposure)
            + if render.baseline.compensate_highlight_preservation {
                exposure.highlight_preservation
            } else {
                0.0
            };
        let amount = crate::adjustments::dcp::library::profile_amount(adjustments);
        return BaseLook {
            agx: false,
            exposure: unmatched() + (profiled - unmatched()) * amount,
            camera_match: None,
            camera_amount: 1.0,
        };
    }
    let agx = render
        .tonemapper_override
        .map_or_else(|| adjustments["toneMapper"] == "agx", |mode| mode == 1);
    let amount = camera_match_amount(adjustments);
    // None of it is the same as Match Camera off.
    let camera_match = as_shot.camera_match.filter(|_| {
        negative_conversion::effective_is_raw(is_raw, adjustments)
            && adjustments[CAMERA_MATCH_KEY] == true
            && amount > 0.0
    });
    let exposure = match &camera_match {
        Some(camera_match) if amount < 1.0 => {
            let off = unmatched();
            off + (camera_match.color(agx).exposure - off) * amount
        }
        Some(camera_match) => camera_match.color(agx).exposure,
        None => unmatched(),
    };
    BaseLook {
        agx,
        exposure,
        camera_amount: if camera_match.is_some() { amount } else { 1.0 },
        camera_match,
    }
}

fn is_section_visible(adjustments: &serde_json::Value, section: &str) -> bool {
    adjustments
        .get("sectionVisibility")
        .and_then(|v| v.get(section))
        .and_then(|s| s.as_bool())
        .unwrap_or(true)
}

// Sections and their leaf tool ids, the keys of `activeTools` (ADJUSTMENT_SECTION_TOOLS in
// src/utils/adjustments.ts, with subTools expanded).
pub(crate) const LEGACY_SECTION_TOOLS: &[(&str, &[&str])] = &[
    ("basic", &["basic"]),
    ("curves", &["curves"]),
    (
        "color",
        &[
            "whiteBalance",
            "colorPresence",
            "hue",
            "colorGrading",
            "colorMixer",
            "colorCalibration",
        ],
    ),
    (
        "details",
        &[
            "sharpening",
            "presence",
            "noiseReduction",
            "superResolution",
            "shakeReduction",
            "chromaticAberration",
            "negativeConversion",
        ],
    ),
    (
        "effects",
        &[
            "creative",
            "motionBlur",
            "pixelate",
            "lensBlur",
            "relight",
            "fog",
            "lut",
            "vignette",
            "grain",
        ],
    ),
];

pub fn is_tool_active(adjustments: &serde_json::Value, tool: &str) -> bool {
    match adjustments.get("activeTools").and_then(Value::as_object) {
        Some(active_tools) => active_tools
            .get(tool)
            .and_then(|active| active.as_bool())
            .unwrap_or(true),
        None => {
            LEGACY_SECTION_TOOLS
                .iter()
                .find(|(_, tools)| tools.contains(&tool))
                .is_none_or(|(section, _)| is_section_visible(adjustments, section))
                && is_section_visible(adjustments, tool)
        }
    }
}

#[cfg(feature = "mcp")]
pub fn apply_section_visibility(
    active_tools: &mut serde_json::Map<String, serde_json::Value>,
    visibility: &serde_json::Map<String, serde_json::Value>,
) {
    for (section, tools) in LEGACY_SECTION_TOOLS {
        for tool in *tools {
            if let Some(active) = visibility
                .get(*tool)
                .or_else(|| visibility.get(*section))
                .and_then(Value::as_bool)
            {
                let active = active
                    && visibility
                        .get(*section)
                        .and_then(Value::as_bool)
                        .unwrap_or(true);
                active_tools.insert(tool.to_string(), json!(active));
            }
        }
    }
}

pub fn active_tools(adjustments: &serde_json::Value) -> serde_json::Map<String, serde_json::Value> {
    match adjustments
        .get("activeTools")
        .and_then(|tools| tools.as_object())
    {
        Some(active_tools) => active_tools.clone(),
        None => LEGACY_SECTION_TOOLS
            .iter()
            .flat_map(|(_, tools)| tools.iter())
            .map(|tool| (tool.to_string(), json!(is_tool_active(adjustments, tool))))
            .collect(),
    }
}

pub fn is_effect_enabled(adjustments: &serde_json::Value, tool: &str, enabled_key: &str) -> bool {
    adjustments[enabled_key].as_bool().unwrap_or(false) && is_tool_active(adjustments, tool)
}

#[cfg(test)]
#[path = "rapidroom_camera_amount_tests.rs"]
mod camera_amount_tests;

#[cfg(test)]
#[path = "rapidroom_adjustment_utils_baseline_eligibility_tests.rs"]
mod baseline_eligibility_tests;

#[cfg(test)]
#[path = "rapidroom_adjustment_utils_percent_crop_tests.rs"]
mod percent_crop_tests;
