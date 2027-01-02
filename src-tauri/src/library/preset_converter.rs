use rawler::{decoders::RawDecodeParams, rawsource::RawSource};
use regex::Regex;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use uuid::Uuid;

use crate::decode::white_balance::{
    MAX_TEMPERATURE, MAX_TINT, MIN_TEMPERATURE, MIRED_PER_RELATIVE_UNIT, TINT_PER_RELATIVE_UNIT,
};
use crate::library::presets::Preset;
#[path = "rapidroom_preset_converter.rs"]
mod rapidroom_preset_converter;
#[cfg(test)]
pub use rapidroom_preset_converter::convert_xmp_sidecar_to_preset;
use rapidroom_preset_converter::*;
pub(crate) use rapidroom_preset_converter::{
    BASIC_MAPPINGS, RAPIDRAW_EV_PER_EXPOSURE_UNIT, UNNAMED_PRESET, XmpImageKind,
    adobe_camera_raw_already_applied, compose_luma_curve_with_looks, convert_for_photo,
    curve_points_as_f64, evaluate_rapidraw_curve, extract_namespaced_scalar,
    is_lost_camera_profile, is_mapped_xmp_scalar, orient_normalized_point,
    rapidroom_roundness_to_lightroom, rotate_point_clockwise, scalar_attributes,
    scales_lightroom_exposure_for_image, xmp_image_kind_for_path,
};
#[cfg(test)]
pub(crate) use rapidroom_preset_converter::{MAX_RAPIDRAW_CURVE_POINTS, parse_xmp_attributes};
pub use rapidroom_preset_converter::{
    convert_xmp_sidecar_to_preset_for_image,
    convert_xmp_sidecar_to_preset_for_image_with_mask_report, lightroom_settings_not_transferred,
    lightroom_settings_not_transferred_with_mask_summary,
};

#[derive(Copy, Clone, Debug)]
enum Num {
    I(i64),
    F(f64),
}

fn parse_num(s: &str) -> Option<Num> {
    if let Ok(i) = s.parse::<i64>() {
        Some(Num::I(i))
    } else if let Ok(f) = s.parse::<f64>() {
        Some(Num::F(f))
    } else {
        None
    }
}

fn num_to_json(num: Num) -> Option<Value> {
    match num {
        Num::I(i) => Some(Value::Number(i.into())),
        Num::F(f) => serde_json::Number::from_f64(f).map(Value::Number),
    }
}

fn get_attr_as_f64(attrs: &HashMap<String, String>, key: &str) -> Option<f64> {
    attrs
        .get(key)
        .and_then(|s| s.trim_start_matches('+').parse::<f64>().ok())
}

pub fn convert_xmp_to_preset(xmp_content: &str) -> Result<Preset, String> {
    convert_xmp_to_preset_with_crop(xmp_content, false, Some(5500.0), None, None, None, None)
}

#[cfg(test)]
#[path = "rapidroom_preset_converter_tests.rs"]
mod tests;
