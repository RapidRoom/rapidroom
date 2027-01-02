//! What a Lightroom preset has and RapidRoom leaves out. The preset stays usable and says it.
//!
//! The outcome of each setting comes from the import report of a photo's edit, so a preset and an
//! edit follow one rule. Here only the values that change nothing are sorted out.

use crate::integrations::lightroom_report::{Outcome, outcomes};
use crate::library::preset_converter::{
    is_lost_camera_profile, lightroom_settings_not_transferred, scalar_attributes,
};
use crate::library::presets::{Preset, PresetItem};
use crate::library::rapidroom_lightroom_numbers::LIGHTROOM_NUMBERS_KEY;
use crate::metadata::xmp_dom::{CRS, PhotoProperty, has_lens_blur, photo_looks, photo_properties};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

/// `unavailable_reason` of a preset with nothing that RapidRoom can use.
pub const NOTHING_USABLE: &str = "nothingUsable";
/// The same for one that an older version imported. It may have left out more than this one.
pub const IMPORT_AGAIN: &str = "importAgain";

const CAMERA_PROFILE: &str = "cameraProfile";
/// An older version noted only a part of what it left out.
const OLDER_IMPORT: &str = "olderImport";

/// In the order in which they are named. The interface has the words for them.
const KEYS: [&str; 20] = [
    CAMERA_PROFILE,
    "profileLook",
    "masks",
    "aiMasks",
    "calibration",
    "pointColor",
    "whiteBalance",
    "autoTone",
    "crop",
    "perspective",
    "lens",
    "retouch",
    "sharpening",
    "noise",
    "vignette",
    "aiDenoise",
    "hdr",
    "fineSettings",
    "other",
    OLDER_IMPORT,
];

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct LeftOut {
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl LeftOut {
    fn new(key: &str) -> Self {
        Self {
            key: key.into(),
            name: None,
        }
    }

    fn named(key: &str, name: &str) -> Self {
        Self {
            key: key.into(),
            name: Some(name.chars().take(128).collect()),
        }
    }

    pub fn camera_profile(&self) -> Option<&str> {
        self.name.as_deref().filter(|_| self.key == CAMERA_PROFILE)
    }
}

#[derive(Serialize, Debug, Default, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PresetImportSummary {
    pub imported: usize,
    pub partly: usize,
    pub blocked: usize,
    /// How many of the `partly` ones miss each thing, in the order of `KEYS`.
    pub left_out: Vec<(String, usize)>,
}

impl PresetImportSummary {
    pub fn count(&mut self, items: &[PresetItem]) {
        let presets = items.iter().flat_map(|item| match item {
            PresetItem::Preset(preset) => std::slice::from_ref(preset),
            PresetItem::Folder(folder) => folder.children.as_slice(),
        });
        for preset in presets {
            self.imported += 1;
            if preset.unavailable_reason.is_some() {
                self.blocked += 1;
                continue;
            }
            self.partly += usize::from(!preset.left_out.is_empty());
            for key in KEYS {
                if preset.left_out.iter().any(|item| item.key == key) {
                    match self.left_out.iter_mut().find(|(known, _)| known == key) {
                        Some((_, count)) => *count += 1,
                        None => self.left_out.push((key.into(), 1)),
                    }
                }
            }
        }
        self.left_out.sort_by_key(|(key, _)| position(key));
    }
}

fn position(key: &str) -> usize {
    KEYS.iter()
        .position(|known| *known == key)
        .unwrap_or(KEYS.len())
}

fn is_true(value: &str) -> bool {
    value.eq_ignore_ascii_case("true") || value == "1"
}

/// Lightroom writes `ConvertToGrayscale="False"` into every preset, also into one that only holds a
/// profile.
fn does_nothing(adjustments: &Value) -> bool {
    adjustments.as_object().is_none_or(|settings| {
        settings
            .iter()
            .all(|(key, value)| key == "monochromeEnabled" && value == &Value::Bool(false))
    })
}

/// Whether a setting that RapidRoom has no control for would have changed the photo.
fn has_effect(field: &str, value: &str, settings: &HashMap<String, String>) -> bool {
    let number = |key: &str| settings.get(key).and_then(|v| v.parse::<f64>().ok());
    let is_off = |key: &str| number(key) == Some(0.0);
    let belongs_to = [
        ("Sharpen", "Sharpness"),
        ("Luminance", "LuminanceSmoothing"),
        ("ColorNoise", "ColorNoiseReduction"),
        ("PostCropVignette", "PostCropVignetteAmount"),
        ("Grain", "GrainAmount"),
    ];
    if belongs_to
        .iter()
        .any(|(prefix, amount)| field.starts_with(prefix) && is_off(amount))
        || field == "VignetteMidpoint" && number("VignetteAmount").is_none_or(|v| v == 0.0)
        || ["HDR", "SDR"].iter().any(|p| field.starts_with(p))
            && settings
                .get("HDREditMode")
                .is_none_or(|v| !is_true(v) && number("HDREditMode").is_none_or(|n| n == 0.0))
    {
        return false;
    }
    let neutral = match field {
        "SharpenRadius" => 1.0,
        "SharpenDetail" => 25.0,
        "LuminanceSmoothingDetail"
        | "LuminanceNoiseReductionDetail"
        | "LuminanceSmoothingSmoothness"
        | "ColorNoiseReductionDetail"
        | "ColorNoiseReductionSmoothness" => 50.0,
        "CurveRefineSaturation" | "PerspectiveScale" => 100.0,
        // 0 and 1 are the two names that Lightroom has for its standard style.
        "PostCropVignetteStyle" if value == "1" => return false,
        _ => 0.0,
    };
    match value.parse::<f64>() {
        Ok(number) => number != neutral,
        Err(_) => !["", "false", "none", "off"]
            .iter()
            .any(|off| value.eq_ignore_ascii_case(off)),
    }
}

/// Files and switches of the preset itself, which say nothing about the picture.
fn is_about_the_file(field: &str) -> bool {
    [
        "Table_",
        "Requires",
        "ShowIn",
        "ToggleStyle",
        "DefaultAuto",
        "AutoToneDigest",
    ]
    .iter()
    .any(|prefix| field.starts_with(prefix))
        || matches!(
            field,
            "Tables"
                | "Treatment"
                | "CompatibleVersion"
                | "OverrideLookVignette"
                | "AutoWhiteVersion"
                | "GrainSeed"
                | "RGBTableAmount"
                | "Stubbed"
        )
}

fn left_out_setting(
    field: &str,
    reason: &str,
    property: &PhotoProperty,
    settings: &HashMap<String, String>,
) -> Option<LeftOut> {
    if matches!(
        reason,
        "asShot" | "disabled" | "superseded" | "inactive" | "alreadyApplied"
    ) || is_about_the_file(field)
    {
        return None;
    }
    let text = match property {
        PhotoProperty::Scalar(value) => Some(value.as_str()),
        _ => None,
    };
    match field {
        CAMERA_PROFILE_FIELD => {
            return text
                .filter(|name| is_lost_camera_profile(name))
                .map(|name| LeftOut::named(CAMERA_PROFILE, name));
        }
        "HasCrop" | "LensProfileEnable" => {
            let key = if field == "HasCrop" { "crop" } else { "lens" };
            return text.filter(|v| is_true(v)).map(|_| LeftOut::new(key));
        }
        // "Custom" alone carries no value. The others are a choice that Lightroom works out.
        "WhiteBalance" => {
            return text
                .filter(|v| !v.eq_ignore_ascii_case("Custom"))
                .map(|_| LeftOut::new("whiteBalance"));
        }
        // It has its own reader: whether it is on stands inside.
        "LensBlur" => return None,
        // The switch of each of these groups has its own line above or below.
        _ if ["Crop", "LensProfile", "Upright"]
            .iter()
            .any(|prefix| field.starts_with(prefix)) =>
        {
            return None;
        }
        _ => {}
    }
    if text.is_some_and(|value| !has_effect(field, value, settings)) {
        return None;
    }
    Some(match reason {
        "sharpenCompanion" => LeftOut::new("sharpening"),
        "noiseCompanion" => LeftOut::new("noise"),
        "vignetteCompanion" => LeftOut::new("vignette"),
        "calibration" => LeftOut::new("calibration"),
        "perspective" => LeftOut::new("perspective"),
        "manualLens" => LeftOut::new("lens"),
        "retouch" => LeftOut::new("retouch"),
        "aiEnhancement" => LeftOut::new("aiDenoise"),
        "pointColor" => LeftOut::new("pointColor"),
        "whiteBalanceBaseline" => LeftOut::new("whiteBalance"),
        _ if field == "RGBTable" => LeftOut::new("profileLook"),
        _ if field.starts_with("HDR") || field.starts_with("SDR") => LeftOut::new("hdr"),
        _ if field.starts_with("Auto") => LeftOut::new("autoTone"),
        _ => LeftOut::named("other", field),
    })
}

/// Lightroom itself uses these two only on photos that are not raw.
fn is_used_on_jpeg(field: &str, adjustments: &Value) -> bool {
    let key = match field {
        "IncrementalTemperature" => "temperature",
        "IncrementalTint" => "tint",
        _ => return false,
    };
    !adjustments[LIGHTROOM_NUMBERS_KEY]["photo"]["jpeg"]["values"][key].is_null()
}

const CAMERA_PROFILE_FIELD: &str = "CameraProfile";

/// A name from the import reports of edits, or a field that only the `.lrtemplate` reader saw.
fn reported(name: &str) -> Option<LeftOut> {
    Some(match name {
        "cameraProfile" | "profileLook" | "masks" | "aiMasks" | "pointColor" | "whiteBalance"
        | "aiDenoise" => LeftOut::new(name),
        "maskBrushTable" | "localAdjustments" | "brushDabParameters" => LeftOut::new("masks"),
        "lensProfile" => LeftOut::new("lens"),
        "unsupportedDevelopSettings" => LeftOut::new("fineSettings"),
        _ if name.starts_with("Retouch") => LeftOut::new("retouch"),
        _ if name.is_empty() => return None,
        _ => LeftOut::named("other", name),
    })
}

fn sorted(mut items: Vec<LeftOut>) -> Vec<LeftOut> {
    items.sort_by_key(|item| position(&item.key));
    let mut kept: Vec<LeftOut> = Vec::new();
    for item in items {
        // A name says more than the bare kind, and each kind but "other" is named once.
        let known = kept
            .iter_mut()
            .find(|k| k.key == item.key && (item.key != "other" || k.name == item.name));
        match known {
            Some(known) if known.name.is_none() => known.name = item.name,
            Some(_) => {}
            None => kept.push(item),
        }
    }
    kept
}

/// Notes in a converted preset what the file has besides. `unsupported` comes from the reader of
/// `.lrtemplate` files.
pub fn note_left_out(preset: &mut Preset, xmp: &str, unsupported: &[String]) {
    let mut items: Vec<LeftOut> = Vec::new();
    if let Ok(properties) = photo_properties(xmp, CRS) {
        let settings = scalar_attributes(&properties);
        items.extend(
            outcomes(&properties, preset, false)
                .into_iter()
                .filter(|(field, outcome, _)| {
                    *outcome == Outcome::Ignored && !is_used_on_jpeg(field, &preset.adjustments)
                })
                .filter_map(|(field, _, reason)| {
                    left_out_setting(field, reason, &properties[field], &settings)
                }),
        );
        if settings.get("LookTable").is_some_and(|v| !v.is_empty()) {
            items.push(LeftOut::new("profileLook"));
        }
    }
    if has_lens_blur(xmp) {
        items.push(LeftOut::named("other", "LensBlur"));
    }
    items.extend(
        photo_looks(xmp)
            .unwrap_or_default()
            .into_iter()
            .filter(|look| look.amount > 0.0)
            .map(|look| LeftOut {
                key: "profileLook".into(),
                name: look.name,
            }),
    );
    // These two are worked out field by field above.
    items.extend(
        lightroom_settings_not_transferred(xmp, preset)
            .into_iter()
            .chain(unsupported.iter().map(String::as_str))
            .filter(|name| !matches!(*name, "unsupportedDevelopSettings" | "whiteBalance"))
            .filter_map(reported),
    );
    preset.left_out = sorted(items);
    if does_nothing(&preset.adjustments) {
        preset.unavailable_reason = Some(NOTHING_USABLE.into());
    }
}

/// Up to 2.12 one setting that could not be taken over blocked the whole preset. Everything else had
/// been converted and saved all the same, so such a preset becomes usable as it is.
pub fn release_old_block(preset: &mut Preset) {
    let Some(reason) = preset.unavailable_reason.as_deref() else {
        return;
    };
    let mut items = if let Some(profile) = reason.strip_prefix("Requires camera profile: ") {
        is_lost_camera_profile(profile)
            .then(|| LeftOut::named(CAMERA_PROFILE, profile))
            .into_iter()
            .collect()
    } else if let Some(names) = reason.strip_prefix("Settings not supported: ") {
        names.split(", ").filter_map(reported).collect::<Vec<_>>()
    } else {
        return;
    };
    items.push(LeftOut::new(OLDER_IMPORT));
    preset.left_out = sorted(items);
    preset.unavailable_reason = does_nothing(&preset.adjustments).then(|| IMPORT_AGAIN.to_string());
}

#[cfg(test)]
#[path = "rapidroom_preset_left_out_tests.rs"]
mod tests;
