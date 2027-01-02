//! The numbers of a Lightroom preset, and what they become on a photo.
//!
//! Lightroom's numbers mean something else on a raw photo than on a JPEG, and a preset doesn't know its
//! photos. So it keeps the numbers of the file (`adjustments` still holds them as they are) and, in one
//! entry among them, what the import of a photo's edit makes of them for each kind of photo.
//! `mixPresetAdjustments` in presetAmount.ts and the develop defaults pick the right ones.
//! A preset without this entry is used as it is.

use crate::decode::as_shot::{Light, as_shot_for};
use crate::decode::white_balance::{
    MAX_TEMPERATURE, MAX_TINT, MIN_TEMPERATURE, MIRED_PER_RELATIVE_UNIT, TINT_PER_RELATIVE_UNIT,
};
use crate::library::preset_converter::{
    BASIC_MAPPINGS, XmpImageKind, convert_for_photo, scalar_attributes, xmp_image_kind_for_path,
};
use crate::metadata::xmp_dom::{CRS, photo_properties};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::path::Path;

/// It lies among the adjustments because older versions refuse a photo's Styles with a field they don't
/// know, but pass an unknown adjustment on.
pub const LIGHTROOM_NUMBERS_KEY: &str = "lightroomNumbers";
const WHITE_BALANCE_KEY: &str = "whiteBalance";
/// A kelvin value is a distance from here where the photo doesn't say its own.
const PRESET_TEMPERATURE: f64 = 5500.0;

/// (setting, neutral, lowest, highest), with Lightroom's own limits.
const NUMBERS: [(&str, f64, f64, f64); 19] = [
    ("Exposure2012", 0.0, -5.0, 5.0),
    ("Contrast2012", 0.0, -100.0, 100.0),
    ("Highlights2012", 0.0, -100.0, 100.0),
    ("Shadows2012", 0.0, -100.0, 100.0),
    ("Whites2012", 0.0, -100.0, 100.0),
    ("Blacks2012", 0.0, -100.0, 100.0),
    ("Clarity2012", 0.0, -100.0, 100.0),
    ("Dehaze", 0.0, -100.0, 100.0),
    ("Vibrance", 0.0, -100.0, 100.0),
    ("Saturation", 0.0, -100.0, 100.0),
    ("IncrementalTemperature", 0.0, -100.0, 100.0),
    ("IncrementalTint", 0.0, -100.0, 100.0),
    ("Exposure", 0.0, -5.0, 5.0),
    ("Brightness", 50.0, 0.0, 150.0),
    ("Contrast", 25.0, -50.0, 100.0),
    ("HighlightRecovery", 0.0, 0.0, 100.0),
    ("FillLight", 0.0, 0.0, 100.0),
    ("Shadows", 5.0, 0.0, 100.0),
    ("Clarity", 0.0, -100.0, 100.0),
];
/// Not weaker at a smaller Amount, or (the kelvin value) mixed with the photo's own by the interface.
/// `AsShotTemperature` and `AsShotTint` are left out: they belong to the photo the preset was made with.
const FIXED: [&str; 6] = [
    "ProcessVersion",
    "WhiteBalance",
    "Temperature",
    "Tint",
    "PostCropVignetteAmount",
    "PostCropVignetteRoundness",
];

type Settings = HashMap<String, String>;

const KINDS: [(&str, XmpImageKind); 3] = [
    ("raw", XmpImageKind::Raw),
    ("jpeg", XmpImageKind::RenderedJpeg),
    ("other", XmpImageKind::Rendered),
];

pub(crate) fn kind_of(path: &Path) -> &'static str {
    let kind = xmp_image_kind_for_path(path);
    KINDS.iter().find(|(_, known)| *known == kind).unwrap().0
}

/// `settings` at this Amount, as Lightroom's own Amount makes them weaker or stronger.
fn at_amount(settings: &Settings, percent: u32) -> Settings {
    let mut scaled = settings.clone();
    for (key, neutral, lowest, highest) in NUMBERS {
        if let Some(value) = settings.get(key)
            && let Ok(number) = value.trim_start_matches('+').parse::<f64>()
        {
            let number = neutral + (number - neutral) * f64::from(percent) / 100.0;
            scaled.insert(key.into(), number.clamp(lowest, highest).to_string());
        }
    }
    scaled
}

fn converted(settings: &Settings, kind: Option<XmpImageKind>) -> Map<String, Value> {
    let mut values = Map::new();
    for (setting, key) in BASIC_MAPPINGS {
        if NUMBERS.iter().any(|(number, ..)| number == setting)
            && let Some(number) = settings
                .get(*setting)
                .and_then(|value| value.trim_start_matches('+').parse::<f64>().ok())
                .filter(|number| number.is_finite())
        {
            values.insert((*key).into(), json!(number));
        }
    }
    let for_preset = kind.is_none();
    convert_for_photo(
        settings,
        &mut values,
        kind,
        for_preset.then_some(PRESET_TEMPERATURE),
        !for_preset,
    );
    values
}

/// What a photo of this kind gets. Deep Blacks also move the Shadows of a JPEG, to fit an edit that is complete.
/// A preset that doesn't name the Shadows leaves them to the photo.
fn values_for(settings: &Settings, kind: XmpImageKind) -> Map<String, Value> {
    let mut values = converted(settings, Some(kind));
    if !converted(settings, None).contains_key("shadows") {
        values.remove("shadows");
    }
    values
}

/// Only the temperature or only the tint, as `{"temperature": 4000}`. Lightroom sets that one and leaves the
/// other one as the photo has it.
fn lone_white_balance(settings: &Settings) -> Option<Map<String, Value>> {
    if is_as_shot(settings) {
        return None;
    }
    let number = |key: &str| {
        let value = settings.get(key)?.trim_start_matches('+');
        value.parse::<f64>().ok().filter(|value| value.is_finite())
    };
    let (key, value) = match (number("Temperature").filter(|k| *k > 0.0), number("Tint")) {
        (Some(kelvin), None) => (
            "temperature",
            kelvin.clamp(MIN_TEMPERATURE, MAX_TEMPERATURE),
        ),
        (None, Some(tint)) => ("tint", tint.clamp(-MAX_TINT, MAX_TINT)),
        _ => return None,
    };
    Some(Map::from_iter([(key.to_string(), json!(value))]))
}

/// Temperature or tint alone as a distance, for where the photo's own white balance is not known.
fn add_lone_white_balance(settings: &Settings, values: &mut Map<String, Value>) {
    if values.contains_key("whiteBalance") {
        return;
    }
    let as_distance = converted(settings, None);
    for key in ["temperature", "tint"] {
        if let Some(value) = as_distance.get(key) {
            values.insert(key.into(), value.clone());
        }
    }
}

const STEP: usize = 5;
const STRONGEST: usize = 200;

/// Leaves out the points that lie on a straight line between their neighbors.
fn needed_points(points: &[(f64, f64)], tolerance: f64) -> Vec<(f64, f64)> {
    let [(from_x, from_y), .., (to_x, to_y)] = *points else {
        return points.to_vec();
    };
    let distance =
        |(x, y): (f64, f64)| (y - from_y - (to_y - from_y) * (x - from_x) / (to_x - from_x)).abs();
    let Some((index, _)) = points
        .iter()
        .enumerate()
        .filter(|(_, point)| distance(**point) > tolerance)
        .max_by(|(_, a), (_, b)| distance(**a).total_cmp(&distance(**b)))
    else {
        return vec![(from_x, from_y), (to_x, to_y)];
    };
    let mut left = needed_points(&points[..=index], tolerance);
    left.pop();
    left.extend(needed_points(&points[index..], tolerance));
    left
}

/// The values that are not simply half as large at half the Amount: `[[Amount, value], ...]`.
fn amounts_for(
    settings: &Settings,
    kind: XmpImageKind,
    values: &Map<String, Value>,
) -> Map<String, Value> {
    let samples: Vec<(f64, Map<String, Value>)> = (0..=STRONGEST)
        .step_by(STEP)
        .map(|percent| {
            let scaled = at_amount(settings, percent as u32);
            (percent as f64, values_for(&scaled, kind))
        })
        .collect();
    let mut amounts = Map::new();
    for (key, value) in values {
        let Some(full) = value.as_f64() else { continue };
        if !NUMBERS_BECOME.contains(&key.as_str()) {
            continue;
        }
        let (limit, tolerance) = match key.as_str() {
            "exposure" | "brightness" => (5.0, 0.002),
            _ => (100.0, 0.05),
        };
        let points: Vec<(f64, f64)> = samples
            .iter()
            .map(|(percent, values)| {
                let value = values.get(key).and_then(Value::as_f64).unwrap_or(0.0);
                (*percent, value)
            })
            .collect();
        let is_straight = points.iter().all(|(percent, value)| {
            (value - (full * percent / 100.0).clamp(-limit, limit)).abs() <= tolerance
        });
        if !is_straight {
            let points: Vec<[f64; 2]> = needed_points(&points, tolerance)
                .into_iter()
                .map(|(percent, value)| [percent, (value * 1e4).round() / 1e4])
                .collect();
            amounts.insert(key.clone(), json!(points));
        }
    }
    amounts
}

const NUMBERS_BECOME: [&str; 13] = [
    "exposure",
    "brightness",
    "contrast",
    "highlights",
    "shadows",
    "whites",
    "blacks",
    "clarity",
    "dehaze",
    "vibrance",
    "saturation",
    "temperature",
    "tint",
];

fn is_as_shot(settings: &Settings) -> bool {
    settings
        .get("WhiteBalance")
        .is_some_and(|value| value.eq_ignore_ascii_case("As Shot"))
}

fn values_at_full(settings: &Settings, kind: XmpImageKind) -> Map<String, Value> {
    let mut values = values_for(settings, kind);
    if kind == XmpImageKind::Raw {
        add_lone_white_balance(settings, &mut values);
    }
    let vignette = settings
        .get("PostCropVignetteAmount")
        .and_then(|value| value.trim_start_matches('+').parse::<f64>().ok());
    if vignette.is_some_and(|amount| amount != 0.0)
        && !settings.contains_key("PostCropVignetteRoundness")
    {
        // As in the import: Lightroom's vignette follows the frame unless the file says otherwise.
        values.insert("vignetteRoundness".into(), json!(100));
    }
    values
}

fn values_by_kind(settings: &Settings) -> Map<String, Value> {
    let kinds = KINDS.iter().map(|(name, kind)| {
        let values = values_at_full(settings, *kind);
        let mut entry = json!({ "values": values });
        if *kind != XmpImageKind::Rendered {
            let amounts = amounts_for(settings, *kind, &values);
            if !amounts.is_empty() {
                entry["amounts"] = amounts.into();
            }
        }
        if *kind == XmpImageKind::Raw
            && let Some(named) = lone_white_balance(settings)
        {
            entry[WHITE_BALANCE_KEY] = named.into();
        }
        ((*name).to_string(), entry)
    });
    kinds.collect()
}

fn note(adjustments: &mut Value, settings: Settings) {
    let Some(adjustments) = adjustments.as_object_mut() else {
        return;
    };
    let photo = values_by_kind(&settings);
    let says_something = photo
        .values()
        .filter_map(|entry| entry["values"].as_object())
        .any(|values| !values.is_empty());
    if says_something {
        adjustments.insert(
            LIGHTROOM_NUMBERS_KEY.into(),
            json!({ "settings": settings, "photo": photo }),
        );
    } else {
        adjustments.remove(LIGHTROOM_NUMBERS_KEY);
    }
}

/// For a preset that was just read from a Lightroom file.
pub fn mark(adjustments: &mut Value, xmp: &str) {
    let Ok(properties) = photo_properties(xmp, CRS) else {
        return;
    };
    let settings = scalar_attributes(&properties)
        .into_iter()
        .filter(|(key, value)| {
            let is_number = NUMBERS.iter().any(|(number, ..)| number == key);
            !value.is_empty() && (is_number || FIXED.contains(&key.as_str()))
        })
        .collect();
    note(adjustments, settings);
}

/// The interface saves 1.0 as 1, which is another number for serde_json.
fn is_same(saved: &Value, value: &Value) -> bool {
    match (saved, value) {
        (Value::Number(saved), Value::Number(value)) => (saved.as_f64().zip(value.as_f64()))
            .is_some_and(|(saved, value)| (saved - value).abs() < 1e-9),
        (Value::Object(saved), Value::Object(value)) => {
            saved.len() == value.len()
                && saved
                    .iter()
                    .all(|(key, saved)| value.get(key).is_some_and(|value| is_same(saved, value)))
        }
        _ => saved == value,
    }
}

/// Works the values of a saved preset out again when the rules have changed since, or when it was
/// saved with fewer settings. Not for a photo's Styles: those keep what they were applied with.
pub fn renew(adjustments: &mut Value) {
    let Some(saved) = adjustments.get(LIGHTROOM_NUMBERS_KEY) else {
        return;
    };
    let mut settings =
        serde_json::from_value::<Settings>(saved["settings"].clone()).unwrap_or_default();
    let count = settings.len();
    for (setting, key) in BASIC_MAPPINGS
        .iter()
        .chain(&[("Temperature", "temperature"), ("Tint", "tint")])
    {
        let is_reset = is_as_shot(&settings) && ["temperature", "tint"].contains(key);
        if adjustments.get(*key).is_none() && !is_reset {
            settings.remove(*setting);
        }
    }
    let is_current = settings.len() == count
        && KINDS.iter().all(|(name, kind)| {
            is_same(
                &saved["photo"][name]["values"],
                &values_at_full(&settings, *kind).into(),
            )
        })
        && is_same(
            &saved["photo"]["raw"][WHITE_BALANCE_KEY],
            &lone_white_balance(&settings).into(),
        );
    if !is_current {
        note(adjustments, settings);
    }
}

/// Lightroom's own settings, for a file that goes back to Lightroom.
pub fn settings(adjustments: &Map<String, Value>) -> Option<Settings> {
    serde_json::from_value(adjustments.get(LIGHTROOM_NUMBERS_KEY)?["settings"].clone()).ok()
}

/// The adjustments that depend on the kind of photo.
pub fn keys(adjustments: &Map<String, Value>) -> Vec<&str> {
    adjustments
        .get(LIGHTROOM_NUMBERS_KEY)
        .and_then(|numbers| numbers["photo"].as_object())
        .into_iter()
        .flat_map(Map::values)
        .filter_map(|entry| entry["values"].as_object())
        .flat_map(|values| values.keys().map(String::as_str))
        .collect()
}

/// The adjustments for a photo of this kind, at full Amount. The same as `forPhoto` in
/// lightroomNumbers.ts.
pub fn for_photo(adjustments: &Map<String, Value>, kind: &str) -> Map<String, Value> {
    let Some(numbers) = adjustments.get(LIGHTROOM_NUMBERS_KEY) else {
        return adjustments.clone();
    };
    let mut result = adjustments.clone();
    result.remove(LIGHTROOM_NUMBERS_KEY);
    for key in keys(adjustments) {
        result.remove(key);
    }
    if let Some(values) = numbers["photo"][kind]["values"].as_object() {
        result.extend(values.clone());
    }
    result
}

/// The temperature, the tint or both that a preset names for a photo of this kind.
pub fn named_white_balance<'a>(
    adjustments: &'a Map<String, Value>,
    kind: &str,
) -> Option<&'a Value> {
    let photo = &adjustments.get(LIGHTROOM_NUMBERS_KEY)?["photo"][kind];
    [
        &photo[WHITE_BALANCE_KEY],
        &photo["values"][WHITE_BALANCE_KEY],
    ]
    .into_iter()
    .find(|named| named.is_object())
}

/// Sets what is named. The rest comes from the file of the photo. Where the file doesn't say its white
/// balance, the named values are a distance from `PRESET_TEMPERATURE` (#1370).
pub fn set_white_balance(values: &mut Map<String, Value>, named: &Value, path: &Path) {
    let as_shot = as_shot_for(&path.to_string_lossy(), &Value::Null);
    if as_shot.is_white_balance_assumed() {
        set_distance(values, named);
        return;
    }
    let mut white_balance = json!(as_shot.white_balance);
    if let (Some(white_balance), Some(named)) = (white_balance.as_object_mut(), named.as_object()) {
        white_balance.extend(named.clone());
    }
    values.insert("temperature".into(), json!(0));
    values.insert("tint".into(), json!(0));
    values.insert(WHITE_BALANCE_KEY.into(), white_balance);
}

/// The same as `distanceOf` in lightroomNumbers.ts.
fn set_distance(values: &mut Map<String, Value>, named: &Value) {
    let mired = |kelvin: f64| 1e6 / kelvin;
    let temperature = named["temperature"]
        .as_f64()
        .map(|kelvin| (mired(PRESET_TEMPERATURE) - mired(kelvin)) / MIRED_PER_RELATIVE_UNIT);
    let tint = named["tint"]
        .as_f64()
        .map(|tint| tint / TINT_PER_RELATIVE_UNIT);
    for (key, distance) in [("temperature", temperature), ("tint", tint)] {
        if let Some(distance) = distance {
            values.insert(key.into(), json!(distance.clamp(-100.0, 100.0)));
        }
    }
    values.insert(WHITE_BALANCE_KEY.into(), Value::Null);
}

/// For an imported edit. A merged DNG from before #1370 shows the assumed value in Lightroom as well, so an
/// edit made there fits it as it is.
/// For a raw that can't be read yet it is right as soon as it can.
pub fn fit_import(values: &mut Map<String, Value>, path: &Path) {
    if let Some(named) = values
        .get(WHITE_BALANCE_KEY)
        .filter(|v| v.is_object())
        .cloned()
        && as_shot_for(&path.to_string_lossy(), &Value::Null).light == Light::Unknown
    {
        set_distance(values, &named);
    }
}

/// A preset's adjustments in a file for `export --adjustments` follow the same rule.
pub fn resolve(adjustments: &Value, path: &Path) -> Value {
    let Some(adjustments) = adjustments.as_object() else {
        return adjustments.clone();
    };
    let kind = kind_of(path);
    let mut values = for_photo(adjustments, kind);
    if let Some(named) = named_white_balance(adjustments, kind) {
        set_white_balance(&mut values, named, path);
    }
    values.into()
}

#[cfg(test)]
#[path = "rapidroom_lightroom_numbers_tests.rs"]
mod tests;
