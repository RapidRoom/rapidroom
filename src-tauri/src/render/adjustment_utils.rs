use image::DynamicImage;
use std::borrow::Cow;
use std::collections::HashMap;

use crate::app::state::AppState;
use crate::decode::as_shot::AsShot;
use crate::decode::baseline_exposure::BaselineOptions;
#[cfg(test)]
use crate::render::geometry::apply_geometry_warp;
use crate::render::geometry::{
    IntoCowImage, apply_coarse_rotation, apply_crop, apply_flip, apply_rotation, crop_in_pixels,
};
use serde_json::{Value, json};
use std::sync::OnceLock;

const EFFECT_MAP_KEYS: [&str; 4] = [
    "lensBlurDepthMap",
    "fogDepthMap",
    "motionBlurDepthMap",
    "relightNormalMap",
];
const CACHED_EFFECT_MAP_PREFIX: &str = "__cached__:";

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
                    } else {
                        if let Some(cached_data) = cache.get(&id) {
                            params.insert(key.to_string(), cached_data.clone());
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
                let has_data = patch.get("patchData").is_some_and(|v| !v.is_null());

                if has_data {
                    if let Some(data) = patch.get("patchData") {
                        cache.insert(id.clone(), data.clone());
                    }
                } else {
                    if let Some(cached_data) = cache.get(&id) {
                        patch["patchData"] = cached_data.clone();
                    }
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
            .and_then(|v| v.strip_prefix(CACHED_EFFECT_MAP_PREFIX))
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

pub fn default_adjustments(path: &std::path::Path) -> Value {
    let mut adjustments = base_default_adjustments();
    crate::adjustments::develop_defaults::apply_overlay(&mut adjustments, path);
    crate::decode::raw_processing::apply_camera_crop_default_from_path(&mut adjustments, path);
    adjustments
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
        && map.iter().all(|(key, value)| match key.as_str() {
            BASELINE_EXPOSURE_KEY => true,
            "activeTools" => is_null_or_all_true(value),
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

pub fn effective_baseline_exposure(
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
mod baseline_eligibility_tests {
    use super::*;
    use crate::decode::baseline_exposure::RawExposure;
    use crate::decode::white_balance::WhiteBalance;
    use crate::render::options::RenderOptions;
    use crate::render::uniforms::get_all_adjustments_from_json;

    #[test]
    fn legacy_edits_keep_their_exposure_while_new_edits_follow_processing_settings() {
        let as_shot = AsShot {
            white_balance: WhiteBalance::reference(),
            exposure: RawExposure {
                scene_referred: true,
                dng_baseline: Some(0.25),
                highlight_preservation: 0.66,
                camera_baseline: None,
            },
            source_peak: 1.0,
        };
        let render = RenderOptions {
            tonemapper_override: None,
            non_raw_tonemapper_override: None,
            baseline: BaselineOptions {
                baseline_exposure: Some(0.7),
                compensate_highlight_preservation: true,
            },
            output_space: crate::render::color_space::OutputColorSpace::default(),
            headroom: crate::render::hdr::Headroom::SDR,
        };
        let legacy = json!({"exposure":0.8});
        let legacy_render = get_all_adjustments_from_json(&legacy, true, as_shot, render);
        assert!((legacy_render.global.exposure - 1.0).abs() < 1e-6);
        let mut fresh = legacy.clone();
        mark_baseline_exposure(&mut fresh);
        let fresh_render = get_all_adjustments_from_json(&fresh, true, as_shot, render);
        // DNG BaselineExposure (0.25) replaces the fixed baseline (0.7), plus highlight preservation (0.66).
        assert!((fresh_render.global.exposure - 1.91).abs() < 1e-6);
        let mut without_dng = as_shot;
        without_dng.exposure.dng_baseline = None;
        let non_dng_render = get_all_adjustments_from_json(&fresh, true, without_dng, render);
        assert!((non_dng_render.global.exposure - 2.36).abs() < 1e-6);
        assert_eq!(fresh["exposure"], legacy["exposure"]);
        assert_eq!(
            effective_baseline_exposure(&legacy, as_shot, render.baseline),
            0.0
        );
        assert!(
            (effective_baseline_exposure(
                &fresh,
                as_shot,
                BaselineOptions {
                    baseline_exposure: None,
                    compensate_highlight_preservation: true,
                }
            ) - 0.66)
                .abs()
                < 1e-6
        );
        assert_eq!(
            effective_baseline_exposure(&fresh, as_shot, BaselineOptions::default()),
            0.0
        );
    }
}

#[cfg(test)]
mod percent_crop_tests {
    use super::*;
    use image::{ImageBuffer, Rgb};
    use serde_json::json;

    #[test]
    fn saved_percent_crop_matches_oriented_pixel_image_and_mask_offset() {
        let source = DynamicImage::ImageRgb8(ImageBuffer::from_fn(80, 60, |x, y| {
            Rgb([x as u8, y as u8, (x + y) as u8])
        }));
        for steps in 0..4 {
            let (width, height) = if steps % 2 == 1 {
                (60.0, 80.0)
            } else {
                (80.0, 60.0)
            };
            for rotation in [0.0, 5.0, -5.0] {
                let percent = json!({
                    "orientationSteps": steps, "rotation": rotation,
                    "flipHorizontal": true,
                    "crop": {"unit":"%", "x":10, "y":20, "width":50, "height":40}
                });
                let mut pixel = percent.clone();
                pixel["crop"] = json!({"unit":"px", "x":width/10.0, "y":height/5.0, "width":width/2.0, "height":height*0.4});
                let (actual, offset) = apply_spatial_transformations(&source, &percent);
                let (expected, expected_offset) = apply_spatial_transformations(&source, &pixel);
                assert_eq!(
                    actual.to_rgb8(),
                    expected.to_rgb8(),
                    "steps={steps} rotation={rotation}"
                );
                assert_eq!(offset, expected_offset);
                assert_eq!(actual.width(), (width / 2.0) as u32);
                assert_eq!(actual.height(), (height * 0.4) as u32);
                let mut implicit = pixel;
                implicit["crop"].as_object_mut().unwrap().remove("unit");
                assert_eq!(
                    apply_spatial_transformations(&source, &implicit)
                        .0
                        .to_rgb8(),
                    expected.to_rgb8()
                );
            }
        }
    }

    #[test]
    fn resized_render_retains_percent_coordinates_until_image_dimensions_are_known() {
        let source = DynamicImage::new_rgb8(40, 30);
        let percent = json!({"unit":"%", "x":10, "y":20, "width":50, "height":40});
        let pixel = json!({"unit":"px", "x":8, "y":12, "width":40, "height":24});
        let percent_scaled = crate::render::geometry::scale_crop_value(&percent, 0.5);
        let pixel_scaled = crate::render::geometry::scale_crop_value(&pixel, 0.5);
        let (actual, offset) =
            apply_spatial_transformations(&source, &json!({"crop":percent_scaled}));
        let (expected, expected_offset) =
            apply_spatial_transformations(&source, &json!({"crop":pixel_scaled}));
        assert_eq!(actual.to_rgb8(), expected.to_rgb8());
        assert_eq!((actual.width(), actual.height()), (20, 12));
        assert_eq!(offset, expected_offset);
        assert_eq!(
            percent,
            json!({"unit":"%", "x":10, "y":20, "width":50, "height":40})
        );
    }
}
