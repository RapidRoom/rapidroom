use crate::library::presets::Preset;
use crate::metadata::xmp_payload::{Payload, ProjectedValue, Projection};
use serde::Serialize;
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use std::path::Path;

const CRS: &str = "http://ns.adobe.com/camera-raw-settings/1.0/";
const CURVES: &[&str] = &[
    "ToneCurvePV2012",
    "ToneCurvePV2012Red",
    "ToneCurvePV2012Green",
    "ToneCurvePV2012Blue",
];

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct NamedLoss {
    pub field: String,
    pub name: String,
    pub reason: &'static str,
    pub preserved_in_payload: bool,
}

pub(crate) struct Document {
    pub xml: String,
    pub losses: Vec<NamedLoss>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ExportReport {
    pub file_path: String,
    pub losses: Vec<NamedLoss>,
    pub written: bool,
}

pub(crate) fn export(
    image_path: &str,
    file_path: &str,
    adjustments: &Value,
    write: bool,
) -> Result<ExportReport, String> {
    let (image, _) = crate::library::sidecars::parse_virtual_path(image_path);
    let destination = Path::new(file_path);
    if !destination
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("xmp"))
    {
        return Err("Choose an .xmp sidecar destination".into());
    }
    let target = if destination.exists() {
        destination.canonicalize().map_err(|e| e.to_string())?
    } else {
        destination.to_path_buf()
    };
    if !target
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("xmp"))
    {
        return Err("The sidecar destination resolves to a different file type".into());
    }
    if write {
        crate::library::rapidroom_file_ops::ensure_card_writable(&image)?;
        crate::library::rapidroom_file_ops::ensure_card_writable(&target)?;
    }
    let _lock = crate::metadata::xmp::XMP_LOCK
        .lock()
        .map_err(|_| "XMP writer is unavailable")?;
    let existed = target.exists();
    let original = match crate::metadata::xmp_dom::read(&target) {
        Ok(content) => content,
        Err(_) if !target.exists() => crate::metadata::xmp_dom::SKELETON.into(),
        Err(error) => return Err(error),
    };
    let document = serialize(&original, adjustments, &image)?;
    if write {
        if target.exists() != existed
            || existed && crate::metadata::xmp_dom::read(&target)? != original
        {
            return Err("The sidecar changed during export; review it again before writing".into());
        }
        crate::library::file_ops::write_file_atomic(&target, document.xml.as_bytes())
            .map_err(|e| e.to_string())?;
    }
    Ok(ExportReport {
        file_path: file_path.into(),
        losses: document.losses,
        written: write,
    })
}

#[tauri::command]
pub(crate) async fn export_xmp_round_trip(
    image_path: String,
    file_path: String,
    adjustments: Value,
    write: bool,
) -> Result<ExportReport, String> {
    tauri::async_runtime::spawn_blocking(move || {
        export(&image_path, &file_path, &adjustments, write)
    })
    .await
    .map_err(|e| e.to_string())?
}

pub(crate) fn defaults() -> Result<Value, String> {
    let schema: Value =
        serde_json::from_str(include_str!("../../../rapidroom/adjustment-schema.json"))
            .map_err(|e| e.to_string())?;
    let parameters = schema["parameters"]
        .as_object()
        .ok_or("Invalid adjustment defaults")?;
    Ok(Value::Object(
        parameters
            .iter()
            .filter(|(key, _)| !key.contains('.'))
            .map(|(key, value)| (key.clone(), value["default"].clone()))
            .collect(),
    ))
}

fn scalar_keys() -> Vec<String> {
    let mut keys: Vec<String> = crate::library::preset_converter::BASIC_MAPPINGS
        .iter()
        .map(|(key, _)| (*key).into())
        .collect();
    keys.extend([
        "ProcessVersion".into(),
        "HasSettings".into(),
        "ToneCurveName2012".into(),
        "SplitToningBalance".into(),
    ]);
    keys.extend(
        crate::library::preset_converter::COLOR_GRADING_MAPPINGS
            .iter()
            .map(|(tag, _, _)| (*tag).into()),
    );
    for band in [
        "Red", "Orange", "Yellow", "Green", "Aqua", "Blue", "Purple", "Magenta",
    ] {
        for channel in [
            "HueAdjustment",
            "SaturationAdjustment",
            "LuminanceAdjustment",
        ] {
            keys.push(format!("{channel}{band}"));
        }
    }
    keys
}

const TIFF: &str = "http://ns.adobe.com/tiff/1.0/";
const TIFF_FRAME: &[&str] = &["ImageWidth", "ImageLength", "Orientation"];

/// Every Camera Raw scalar and list on the photo, not only the keys RapidRoom
/// writes: a Lightroom change to any of them must be visible on reimport.
fn record_projection(content: &str) -> Result<Projection, String> {
    let mut recorded = Projection::new();
    for (key, property) in
        crate::metadata::xmp_dom::photo_properties(content, CRS).map_err(|e| e.to_string())?
    {
        match property {
            crate::metadata::xmp_dom::PhotoProperty::Scalar(value) => {
                recorded.insert(
                    format!("crs:{key}"),
                    ProjectedValue::Scalar(value.trim().to_string()),
                );
            }
            crate::metadata::xmp_dom::PhotoProperty::List(items) => {
                recorded.insert(format!("crs:{key}"), ProjectedValue::Sequence(items));
            }
            crate::metadata::xmp_dom::PhotoProperty::Structured => {}
        }
    }
    for key in CURVES {
        if let Some(points) = crate::metadata::xmp_dom::image_sequence(content, CRS, key)
            .map_err(|e| e.to_string())?
        {
            recorded.insert(format!("crs:{key}"), ProjectedValue::Sequence(points));
        }
    }
    for key in TIFF_FRAME {
        if let Some(value) = crate::metadata::xmp_dom::image_property(content, TIFF, key)
            .map_err(|e| e.to_string())?
        {
            recorded.insert(
                format!("tiff:{key}"),
                ProjectedValue::Scalar(value.trim().to_string()),
            );
        }
    }
    Ok(recorded)
}

fn projection(content: &str, image: &Path) -> Result<Value, String> {
    let canonical =
        crate::metadata::xmp_dom::camera_raw_view(content).map_err(|e| e.to_string())?;
    Ok(
        crate::library::preset_converter::convert_xmp_sidecar_to_preset_for_image(
            &canonical, image,
        )?
        .adjustments,
    )
}

/// Values Lightroom writes for settings left untouched. Both readings in a
/// round trip assume them where a sidecar is silent, so Lightroom spelling
/// one out on save is not mistaken for an edit.
const LIGHTROOM_IMPLICIT: &[(&str, &str)] = &[
    ("WhiteBalance", "As Shot"),
    ("SharpenEdgeMasking", "0"),
    ("ConvertToGrayscale", "False"),
];

fn lightroom_reading(content: &str, image: &Path) -> Result<Value, String> {
    let mut missing = Vec::new();
    for (key, value) in LIGHTROOM_IMPLICIT {
        if crate::metadata::xmp_dom::image_property(content, CRS, key)
            .map_err(|e| e.to_string())?
            .is_none()
        {
            missing.push((*key, (*value).to_string()));
        }
    }
    if missing.is_empty() {
        return projection(content, image);
    }
    let owned: Vec<&str> = missing.iter().map(|(key, _)| *key).collect();
    let content =
        crate::metadata::xmp_dom::replace_image_properties(content, CRS, "crs", &owned, &missing)
            .map_err(|e| e.to_string())?;
    projection(&content, image)
}

fn display_name(field: &str) -> String {
    field
        .split('.')
        .map(|part| {
            if part.eq_ignore_ascii_case("hsl") || part.eq_ignore_ascii_case("lut") {
                return part.to_ascii_uppercase();
            }
            let mut words = String::new();
            for (index, letter) in part.chars().enumerate() {
                if index == 0 {
                    words.extend(letter.to_uppercase());
                } else {
                    if letter.is_uppercase() {
                        words.push(' ');
                    }
                    words.push(letter);
                }
            }
            words
        })
        .collect::<Vec<_>>()
        .join(" → ")
}

const CROP_FIELDS: &[&str] = &[
    "HasCrop",
    "CropLeft",
    "CropTop",
    "CropRight",
    "CropBottom",
    "CropAngle",
    "CropConstrainAspectRatio",
];

fn clear_crop(content: &str) -> Result<String, String> {
    crate::metadata::xmp_dom::replace_image_properties(
        content,
        CRS,
        "crs",
        CROP_FIELDS,
        &[("HasCrop", "False".into())],
    )
    .map_err(|e| e.to_string())
}

const LENS_FIELDS: &[&str] = &[
    "LensProfileEnable",
    "AutoLateralCA",
    "LensProfileDistortionScale",
    "LensProfileVignettingScale",
];

/// The native fields the lens projection represents; their losses are not
/// reported. A manually chosen lens model is still named: Lightroom picks
/// its own profile.
const PROJECTED_LENS_FIELDS: &[&str] = &[
    "lensCorrectionMode",
    "lensDistortionEnabled",
    "lensVignetteEnabled",
    "lensTcaEnabled",
    "lensDistortionAmount",
    "lensVignetteAmount",
];

/// Write whether a lens profile is in use, so Lightroom keeps that state
/// instead of filling in its own default (often "profile on") on import.
fn project_lens(content: &str, adjustments: &Value) -> Result<String, String> {
    let named = |key: &str| {
        adjustments[key]
            .as_str()
            .is_some_and(|value| !value.trim().is_empty())
    };
    let enabled = adjustments["lensCorrectionMode"].as_str() == Some("auto")
        || named("lensMaker") && named("lensModel");
    let switch = |key: &str| adjustments[key].as_bool().unwrap_or(true);
    let scale = |enabled: &str, amount: &str| {
        if switch(enabled) {
            adjustments[amount]
                .as_f64()
                .filter(|value| value.is_finite())
                .unwrap_or(100.0)
                .clamp(0.0, 200.0)
                .round()
        } else {
            0.0
        }
    };
    let flag = |on: bool| if on { "1" } else { "0" }.to_string();
    let mut values = vec![
        ("LensProfileEnable", flag(enabled)),
        ("AutoLateralCA", flag(enabled && switch("lensTcaEnabled"))),
    ];
    if enabled {
        values.push((
            "LensProfileDistortionScale",
            scale("lensDistortionEnabled", "lensDistortionAmount").to_string(),
        ));
        values.push((
            "LensProfileVignettingScale",
            scale("lensVignetteEnabled", "lensVignetteAmount").to_string(),
        ));
    }
    crate::metadata::xmp_dom::replace_image_properties(content, CRS, "crs", LENS_FIELDS, &values)
        .map_err(|e| e.to_string())
}

/// Name a profile when the sidecar has none. Lightroom otherwise applies its
/// default profile (Adobe Color, a Look with its own tone curve) on import and
/// writes that Look on save, which would read back as a Lightroom curve edit.
/// Adobe Standard has no Look and is the base RapidRoom's slider mapping is
/// calibrated against. A profile Lightroom already chose is left alone.
fn project_profile(content: &str) -> Result<String, String> {
    let chosen = crate::metadata::xmp_dom::image_property(content, CRS, "CameraProfile")
        .map_err(|e| e.to_string())?
        .is_some_and(|value| !value.trim().is_empty())
        || !crate::metadata::xmp_dom::photo_looks(content)
            .map_err(|e| e.to_string())?
            .is_empty();
    if chosen {
        return Ok(content.to_string());
    }
    crate::metadata::xmp_dom::replace_image_properties(
        content,
        CRS,
        "crs",
        &["CameraProfile"],
        &[("CameraProfile", "Adobe Standard".to_string())],
    )
    .map_err(|e| e.to_string())
}

fn project_crop(
    content: &str,
    adjustments: &Value,
    image: &Path,
) -> Result<(String, bool), String> {
    let Some(crop) = adjustments.get("crop").filter(|value| !value.is_null()) else {
        return clear_crop(content).map(|xml| (xml, true));
    };
    if adjustments["orientationSteps"].as_u64().unwrap_or(0) != 0
        || adjustments["flipHorizontal"].as_bool().unwrap_or(false)
        || adjustments["flipVertical"].as_bool().unwrap_or(false)
    {
        return clear_crop(content).map(|xml| (xml, false));
    }
    let property = |key: &str| {
        crate::metadata::xmp_dom::image_property(content, TIFF, key)
            .ok()
            .flatten()
            .and_then(|value| value.parse::<f64>().ok())
    };
    let frame = match (
        property("ImageWidth"),
        property("ImageLength"),
        property("Orientation"),
    ) {
        (Some(w), Some(h), Some(o)) => Some((w, h, o as u16)),
        _ => crate::library::preset_converter::photo_xmp_export_frame(image),
    };
    let Some((width, height, orientation)) = frame else {
        return clear_crop(content).map(|xml| (xml, false));
    };
    if !width.is_finite()
        || !height.is_finite()
        || width < 1.0
        || height < 1.0
        || !(1..=8).contains(&orientation)
    {
        return Err("Cannot project a crop with an invalid photo frame".into());
    }
    let (ow, oh) = if (5..=8).contains(&orientation) {
        (height, width)
    } else {
        (width, height)
    };
    let percent = match crop["unit"].as_str() {
        None | Some("px") => false,
        Some("%") => true,
        _ => return Err("Unsupported crop coordinate unit".into()),
    };
    let value = |key: &str, scale: f64| {
        crop[key]
            .as_f64()
            .filter(|v| v.is_finite())
            .map(|v| if percent { v * scale / 100.0 } else { v })
            .ok_or_else(|| format!("Invalid crop {key}"))
    };
    let (x, y, w, h) = (
        value("x", ow)?,
        value("y", oh)?,
        value("width", ow)?,
        value("height", oh)?,
    );
    if x < 0.0 || y < 0.0 || w <= 0.0 || h <= 0.0 || x + w > ow + 1e-6 || y + h > oh + 1e-6 {
        return Err("The crop lies outside the photo frame".into());
    }
    let angle = adjustments["rotation"].as_f64().unwrap_or(0.0);
    let first =
        crate::library::preset_converter::rotate_point_clockwise(x, y, ow / 2.0, oh / 2.0, -angle);
    let second = crate::library::preset_converter::rotate_point_clockwise(
        x + w,
        y + h,
        ow / 2.0,
        oh / 2.0,
        -angle,
    );
    let inverse_orientation = match orientation {
        6 => 8,
        8 => 6,
        other => other,
    };
    let first = crate::library::preset_converter::orient_normalized_point(
        first.0 / ow,
        first.1 / oh,
        inverse_orientation,
    );
    let second = crate::library::preset_converter::orient_normalized_point(
        second.0 / ow,
        second.1 / oh,
        inverse_orientation,
    );
    let (left, top, right, bottom) = (
        first.0.min(second.0),
        first.1.min(second.1),
        first.0.max(second.0),
        first.1.max(second.1),
    );
    if ![left, top, right, bottom, angle]
        .iter()
        .all(|v| v.is_finite())
        || left < 0.0
        || top < 0.0
        || right > 1.0
        || bottom > 1.0
    {
        return clear_crop(content).map(|xml| (xml, false));
    }
    let xml = crate::metadata::xmp_dom::replace_image_properties(
        content,
        TIFF,
        "tiff",
        &["ImageWidth", "ImageLength", "Orientation"],
        &[
            ("ImageWidth", width.to_string()),
            ("ImageLength", height.to_string()),
            ("Orientation", orientation.to_string()),
        ],
    )
    .map_err(|e| e.to_string())?;
    crate::metadata::xmp_dom::replace_image_properties(
        &xml,
        CRS,
        "crs",
        CROP_FIELDS,
        &[
            ("HasCrop", "True".into()),
            ("CropLeft", left.to_string()),
            ("CropTop", top.to_string()),
            ("CropRight", right.to_string()),
            ("CropBottom", bottom.to_string()),
            ("CropAngle", (-angle).to_string()),
            ("CropConstrainAspectRatio", "False".into()),
        ],
    )
    .map(|xml| (xml, true))
    .map_err(|e| e.to_string())
}

fn sanitize_adjustments(adjustments: &Value) -> Result<Value, String> {
    let mut sanitized = adjustments.clone();
    if let Some(path) = sanitized.get("lutPath").and_then(Value::as_str) {
        let basename = path
            .rsplit(['/', '\\'])
            .next()
            .filter(|name| !name.is_empty() && *name != "." && *name != "..")
            .ok_or("The LUT path must name a file")?;
        sanitized["lutPath"] = Value::String(basename.into());
    }
    Ok(sanitized)
}

pub(crate) fn serialize(
    content: &str,
    adjustments: &Value,
    image: &Path,
) -> Result<Document, String> {
    let adjustments = sanitize_adjustments(adjustments)?;
    crate::metadata::xmp_payload::validate_edit(&adjustments)?;
    let source_sha256 = crate::metadata::xmp_payload::source_sha256(image)?;
    let preset = Preset {
        id: String::new(),
        name: String::new(),
        description: None,
        adjustments: adjustments.clone(),
        include_masks: None,
        include_crop_transform: None,
        preset_type: None,
        favorite: None,
        camera_model_restriction: None,
        unavailable_reason: None,
        curve_preset: None,
    };
    let (projected, unsupported) = crate::library::preset_xmp::serialize(&preset)?;
    let keys = scalar_keys();
    let owned: Vec<&str> = keys.iter().map(String::as_str).collect();
    let mut values = Vec::new();
    for key in &owned {
        let existing_process = if *key == "ProcessVersion" {
            crate::metadata::xmp_dom::image_property(content, CRS, key)
                .map_err(|e| e.to_string())?
                .filter(|value| {
                    value
                        .parse::<f64>()
                        .is_ok_and(|v| v.is_finite() && v >= 11.0)
                })
        } else {
            None
        };
        if let Some(value) = existing_process.or(crate::metadata::xmp_dom::image_property(
            &projected, CRS, key,
        )
        .map_err(|e| e.to_string())?)
        {
            values.push((*key, value));
        }
    }
    let xml =
        crate::metadata::xmp_dom::replace_image_properties(content, CRS, "crs", &owned, &values)
            .map_err(|e| e.to_string())?;
    let has_look_curve = crate::library::preset_converter::has_nested_look_luma_curve(content);
    let original_luma = crate::metadata::xmp_dom::image_sequence(content, CRS, CURVES[0])
        .map_err(|e| e.to_string())?;
    if has_look_curve
        && original_luma.as_ref().is_some_and(|points| {
            points.iter().any(|point| {
                !point.split_once(',').is_some_and(|(x, y)| {
                    x.trim().parse::<u8>().is_ok() && y.trim().parse::<u8>().is_ok()
                })
            })
        })
    {
        return Err(
            "Cannot preserve an invalid outer curve beside a Lightroom profile Look".into(),
        );
    }
    let native_luma = adjustments
        .get("curves")
        .and_then(|curves| curves.get("luma"));
    let luma_loss = has_look_curve
        && native_luma.is_some()
        && projection(content, image)?
            .get("curves")
            .and_then(|curves| curves.get("luma"))
            != native_luma;
    let mut sequences = Vec::new();
    for key in CURVES {
        let points = if *key == CURVES[0] && has_look_curve {
            original_luma.clone()
        } else {
            crate::metadata::xmp_dom::image_sequence(&projected, CRS, key)
                .map_err(|e| e.to_string())?
        };
        if let Some(points) = points {
            sequences.push((*key, points));
        }
    }
    let xml =
        crate::metadata::xmp_dom::replace_image_sequences(&xml, CRS, "crs", CURVES, &sequences)
            .map_err(|e| e.to_string())?;
    let (xml, crop_projected) = project_crop(&xml, &adjustments, image)?;
    let xml = project_lens(&xml, &adjustments)?;
    let xml = project_profile(&xml)?;
    let recorded = record_projection(&xml)?;
    let lightroom = lightroom_view(lightroom_reading(&xml, image)?);
    let xml = crate::metadata::xmp_payload::embed(
        &xml,
        &Payload {
            adjustments: adjustments.clone(),
            source_sha256,
            projection: recorded,
            lightroom,
        },
    )?;
    let defaults = defaults()?;
    let mut losses = Vec::new();
    if luma_loss {
        losses.push(NamedLoss {
            field: "curves.luma".into(),
            name: "Luma curve with profile Look".into(),
            reason: "This sidecar has a profile Look tone curve. Its original Lightroom luma curve is retained; the changed RapidRoom luma curve is stored only in the full edit payload to avoid applying that Look twice.",
            preserved_in_payload: true,
        });
    }
    for field in unsupported {
        let root = field.split('.').next().unwrap_or(&field);
        if adjustments.get(root) == defaults.get(root)
            || adjustments.get(root).is_none()
            || PROJECTED_LENS_FIELDS.contains(&root)
        {
            continue;
        }
        if field == "crop" && crop_projected
            || field == "rotation"
                && crop_projected
                && adjustments.get("crop").is_some_and(|v| !v.is_null())
        {
            continue;
        }
        if field == "aspectRatio" {
            if adjustments.get("crop").is_none_or(Value::is_null) {
                continue;
            }
            losses.push(NamedLoss {
                field,
                name: "Crop aspect lock".into(),
                reason: "The RapidRoom aspect-lock preference is stored in the full edit payload; Lightroom chooses its own crop lock.",
                preserved_in_payload: true,
            });
        } else if field == "masks" {
            if let Some(masks) = adjustments["masks"].as_array() {
                for (index, mask) in masks.iter().enumerate() {
                    losses.push(NamedLoss {
                        field: format!("masks.{index}"),
                        name: mask["name"].as_str().filter(|s| !s.is_empty()).map_or_else(|| format!("Mask {}", index + 1), str::to_owned),
                        reason: "This RapidRoom mask is stored in the full edit payload; it is not projected as a Lightroom mask.",
                        preserved_in_payload: true,
                    });
                }
            }
        } else if field == "lutPath" {
            losses.push(NamedLoss {
                name: "LUT file".into(),
                field,
                reason: "Only the LUT basename is preserved; its external file is not embedded. Keep that LUT available when reopening the edit.",
                preserved_in_payload: true,
            });
        } else {
            losses.push(NamedLoss {
                name: display_name(&field),
                field,
                reason: "This setting is preserved in the RapidRoom payload but is not represented by this Lightroom projection.",
                preserved_in_payload: true,
            });
        }
    }
    Ok(Document { xml, losses })
}

#[derive(Debug, PartialEq)]
pub(crate) enum Restore {
    Absent,
    Restored(RestoredEdit),
    Ignored(String),
}

#[derive(Debug, PartialEq)]
pub(crate) struct RestoredEdit {
    pub adjustments: Value,
    /// Camera Raw fields whose Lightroom value reached the edit.
    pub applied_fields: BTreeSet<String>,
    /// Lightroom settings left unapplied: the RapidRoom edit holds its own
    /// value and the exported sidecar had none to tell an edit from a default.
    pub kept: Vec<KeptSetting>,
}

#[derive(Debug, PartialEq, Clone)]
pub(crate) struct KeptSetting {
    pub name: String,
    crs_prefixes: &'static [&'static str],
}

impl KeptSetting {
    pub(crate) fn covers(&self, field: &str) -> bool {
        self.crs_prefixes
            .iter()
            .any(|prefix| field.starts_with(prefix))
    }
}

/// Native settings the Camera Raw reader derives together. Each group is
/// merged as one so, for example, absolute and relative white balance never mix.
const MERGE_UNITS: &[(&str, &[&str], &[&str])] = &[
    (
        "white balance",
        &["temperature", "tint", "whiteBalance"],
        &[
            "Temperature",
            "Tint",
            "WhiteBalance",
            "IncrementalTemperature",
            "IncrementalTint",
        ],
    ),
    ("sharpening", &["sharpness"], &["Sharpness"]),
    (
        "sharpening masking",
        &["sharpnessThreshold"],
        &["SharpenEdgeMasking"],
    ),
    (
        "black and white",
        &["monochromeEnabled", "monochromeMix", "monochromeToning"],
        &["ConvertToGrayscale", "GrayMixer"],
    ),
    (
        "lens profile",
        &[
            "lensCorrectionMode",
            "lensDistortionEnabled",
            "lensVignetteEnabled",
            "lensTcaEnabled",
            "lensDistortionAmount",
            "lensVignetteAmount",
        ],
        &["LensProfile", "AutoLateralCA"],
    ),
    ("masks", &["masks"], &["MaskGroupBasedCorrections"]),
];

/// RapidRoom's reading of a sidecar, minus the mask ids the reader mints anew
/// on every read.
fn lightroom_view(mut converted: Value) -> Value {
    fn strip(value: &mut Value) {
        match value {
            Value::Object(object) => {
                object.remove("id");
                object.values_mut().for_each(strip);
            }
            Value::Array(items) => items.iter_mut().for_each(strip),
            _ => {}
        }
    }
    if let Some(masks) = converted.get_mut("masks") {
        strip(masks);
    }
    converted
}

/// Lightroom rewrites values on its own grid (two-decimal exposure, integer
/// sliders). A value is unchanged when both sides agree at the coarser
/// precision of the two strings.
fn scalar_equal(left: &str, right: &str) -> bool {
    let left = left.trim();
    let right = right.trim();
    if left == right {
        return true;
    }
    fn decimals(value: &str) -> i32 {
        value
            .split_once('.')
            .map_or(0, |(_, fraction)| fraction.len().min(9) as i32)
    }
    let parse = |value: &str| value.trim_start_matches('+').parse::<f64>();
    match (parse(left), parse(right)) {
        (Ok(l), Ok(r)) if l.is_finite() && r.is_finite() => {
            let scale = 10f64.powi(decimals(left).min(decimals(right)));
            ((l * scale).round() - (r * scale).round()).abs() < 0.5
        }
        _ => left.eq_ignore_ascii_case(right),
    }
}

fn projected_equal(left: Option<&ProjectedValue>, right: Option<&ProjectedValue>) -> bool {
    match (left, right) {
        (None, None) => true,
        (Some(ProjectedValue::Scalar(left)), Some(ProjectedValue::Scalar(right))) => {
            scalar_equal(left, right)
        }
        (Some(ProjectedValue::Sequence(left)), Some(ProjectedValue::Sequence(right))) => {
            left.len() == right.len()
                && left.iter().zip(right).all(|(left, right)| {
                    let left: Vec<_> = left.split(',').collect();
                    let right: Vec<_> = right.split(',').collect();
                    left.len() == right.len()
                        && left
                            .iter()
                            .zip(right)
                            .all(|(left, right)| scalar_equal(left, right))
                })
        }
        _ => false,
    }
}

fn adjustment_paths(key: &str) -> Vec<String> {
    if CROP_FIELDS.contains(&key) || TIFF_FRAME.contains(&key) {
        return vec!["crop".into(), "rotation".into()];
    }
    if let Some(curve) = CURVES.iter().position(|curve| *curve == key) {
        return vec![format!(
            "curves.{}",
            ["luma", "red", "green", "blue"][curve]
        )];
    }
    if key == "SplitToningBalance" {
        return vec!["colorGrading.balance".into()];
    }
    if let Some((_, native)) = crate::library::preset_converter::BASIC_MAPPINGS
        .iter()
        .find(|(crs, _)| *crs == key)
    {
        return vec![if *native == "blending" {
            "colorGrading.blending".into()
        } else {
            (*native).into()
        }];
    }
    if let Some((_, wheel, channel)) = crate::library::preset_converter::COLOR_GRADING_MAPPINGS
        .iter()
        .find(|(crs, _, _)| *crs == key)
    {
        return vec![format!("colorGrading.{wheel}.{channel}")];
    }
    for (prefix, channel) in [
        ("HueAdjustment", "hue"),
        ("SaturationAdjustment", "saturation"),
        ("LuminanceAdjustment", "luminance"),
    ] {
        if let Some(band) = key.strip_prefix(prefix) {
            let native = [
                "Red", "Orange", "Yellow", "Green", "Aqua", "Blue", "Purple", "Magenta",
            ]
            .into_iter()
            .position(|expected| expected == band)
            .map(|index| {
                [
                    "reds", "oranges", "yellows", "greens", "aquas", "blues", "purples", "magentas",
                ][index]
            });
            if let Some(native) = native {
                return vec![format!("hsl.{native}.{channel}")];
            }
        }
    }
    Vec::new()
}

fn adjustment_value<'a>(value: &'a Value, path: &str) -> Option<&'a Value> {
    path.split('.').try_fold(value, |value, key| value.get(key))
}

fn assign_adjustment(value: &mut Value, path: &str, replacement: Option<&Value>) {
    let (key, rest) = path.split_once('.').unwrap_or((path, ""));
    if !value.is_object() {
        *value = Value::Object(Map::new());
    }
    let object = value.as_object_mut().expect("adjustment object");
    if rest.is_empty() {
        if let Some(replacement) = replacement {
            object.insert(key.into(), replacement.clone());
        } else {
            object.remove(key);
        }
    } else {
        assign_adjustment(
            object.entry(key).or_insert_with(|| json!({})),
            rest,
            replacement,
        );
    }
}

/// Top-level native keys the recorded Camera Raw fields map onto.
fn recorded_roots() -> BTreeSet<String> {
    let mut keys = scalar_keys();
    keys.extend(
        CROP_FIELDS
            .iter()
            .chain(CURVES)
            .chain(TIFF_FRAME)
            .map(|key| key.to_string()),
    );
    keys.iter()
        .flat_map(|key| adjustment_paths(key))
        .filter_map(|path| path.split('.').next().map(str::to_owned))
        .collect()
}

/// JSON equality that treats `0` and `0.0` alike: the schema writes integer
/// defaults where the Camera Raw reader produces floats.
fn same_value(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Number(left), Value::Number(right)) => left.as_f64() == right.as_f64(),
        (Value::Array(left), Value::Array(right)) => {
            left.len() == right.len() && left.iter().zip(right).all(|(l, r)| same_value(l, r))
        }
        (Value::Object(left), Value::Object(right)) => {
            left.len() == right.len()
                && left
                    .iter()
                    .all(|(key, l)| right.get(key).is_some_and(|r| same_value(l, r)))
        }
        _ => left == right,
    }
}

fn is_default_value(value: Option<&Value>, default: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => true,
        Some(Value::Array(items)) if items.is_empty() => true,
        Some(value) => default.is_some_and(|default| same_value(value, default)),
    }
}

/// Three-way merge. Base: RapidRoom's reading of the sidecar as exported.
/// Ours: the payload. Theirs: RapidRoom's reading of the sidecar now. A
/// Lightroom change wins; a value Lightroom merely spelled out does not.
fn reconcile(
    payload: &Payload,
    current: &Projection,
    converted: &Value,
) -> Result<RestoredEdit, String> {
    let defaults = defaults()?;
    let base = &payload.lightroom;
    let theirs = lightroom_view(converted.clone());
    let mut restored = payload.adjustments.clone();
    let mut applied_fields = BTreeSet::new();

    // Fields RapidRoom writes: compare the raw values on Lightroom's grid.
    let keys: BTreeSet<_> = payload.projection.keys().chain(current.keys()).collect();
    let changed_fields: BTreeSet<&str> = keys
        .iter()
        .filter(|key| !projected_equal(payload.projection.get(**key), current.get(**key)))
        .filter_map(|key| key.strip_prefix("crs:"))
        .collect();
    for key in keys {
        if projected_equal(payload.projection.get(key), current.get(key)) {
            continue;
        }
        let Some(native_key) = key
            .strip_prefix("crs:")
            .or_else(|| key.strip_prefix("tiff:"))
        else {
            continue;
        };
        for path in adjustment_paths(native_key) {
            let value = adjustment_value(converted, &path);
            let before = adjustment_value(base, &path);
            if value
                .zip(before)
                .is_some_and(|(value, before)| same_value(value, before))
                || value == before
                || before.is_none() && is_default_value(value, adjustment_value(&defaults, &path))
            {
                continue;
            }
            assign_adjustment(&mut restored, &path, value);
            if let Some(field) = key.strip_prefix("crs:") {
                applied_fields.insert(field.to_string());
            }
        }
    }

    // Everything else the reader understands, merged per setting group.
    let roots = recorded_roots();
    let top_keys: BTreeSet<String> = [base, &theirs]
        .into_iter()
        .filter_map(Value::as_object)
        .flat_map(|object| object.keys().cloned())
        .filter(|key| !roots.contains(key))
        .collect();
    let mut merged = BTreeSet::new();
    let mut kept = Vec::new();
    for key in &top_keys {
        if merged.contains(key.as_str()) {
            continue;
        }
        let (name, members, crs_prefixes): (String, Vec<&str>, &'static [&'static str]) =
            MERGE_UNITS
                .iter()
                .find(|(_, members, _)| members.contains(&key.as_str()))
                .map_or_else(
                    || (display_name(key), vec![key.as_str()], &[][..]),
                    |(name, members, prefixes)| ((*name).into(), members.to_vec(), *prefixes),
                );
        merged.extend(members.iter().copied());
        let ours_view = lightroom_view(restored.clone());
        let pick = |value: &Value| -> Vec<Option<Value>> {
            members
                .iter()
                .map(|member| value.get(*member).cloned())
                .collect()
        };
        let (base_unit, their_unit, our_unit) = (pick(base), pick(&theirs), pick(&ours_view));
        if base_unit == their_unit {
            continue;
        }
        let is_default = |unit: &[Option<Value>]| {
            members
                .iter()
                .zip(unit)
                .all(|(member, value)| is_default_value(value.as_ref(), defaults.get(*member)))
        };
        let take_theirs = if members == ["masks"] {
            if our_unit == base_unit {
                true
            } else if is_default(&base_unit) {
                // Masks added in Lightroom after the export join RapidRoom's.
                let added = converted.get("masks").and_then(Value::as_array).cloned();
                if let Some(added) = added {
                    let masks = restored
                        .as_object_mut()
                        .ok_or("The RapidRoom edit must be an object")?
                        .entry("masks")
                        .or_insert_with(|| json!([]));
                    if let Some(masks) = masks.as_array_mut() {
                        masks.extend(added);
                    }
                }
                continue;
            } else {
                false
            }
        } else if base_unit.iter().any(Option::is_some) {
            true
        } else if is_default(&their_unit) {
            // Lightroom spelled out its default for a setting it never had.
            continue;
        } else {
            is_default(&our_unit) || our_unit == their_unit
        };
        if take_theirs {
            for member in &members {
                assign_adjustment(&mut restored, member, converted.get(*member));
            }
            applied_fields.extend(
                changed_fields
                    .iter()
                    .filter(|field| crs_prefixes.iter().any(|prefix| field.starts_with(prefix)))
                    .map(|field| field.to_string()),
            );
        } else {
            kept.push(KeptSetting { name, crs_prefixes });
        }
    }

    check_restorable(&restored)
        .map_err(|error| format!("the reconciled edit failed validation: {error}"))?;
    Ok(RestoredEdit {
        adjustments: restored,
        applied_fields,
        kept,
    })
}

/// A restored edit gets the same trust as a `.rrdata` sidecar: within the
/// payload bounds, with masks and AI patches the renderer can read. The MCP
/// schema is stricter on purpose and does not know every mask the GUI stores
/// (AI source stamps, text/face AI masks, pen, rectangle, match brush), so it
/// would throw away whole GUI edits here.
fn check_restorable(adjustments: &Value) -> Result<(), String> {
    crate::metadata::xmp_payload::validate_edit(adjustments)?;
    for key in ["masks", "aiPatches"] {
        let Some(value) = adjustments.get(key).filter(|value| !value.is_null()) else {
            continue;
        };
        let read = if key == "masks" {
            serde_json::from_value::<Vec<crate::masks::generation::MaskDefinition>>(value.clone())
                .map(drop)
        } else {
            serde_json::from_value::<Vec<crate::masks::generation::AiPatchDefinition>>(
                value.clone(),
            )
            .map(drop)
        };
        read.map_err(|error| format!("{key}: {error}"))?;
    }
    Ok(())
}

pub(crate) fn restore(content: &str, image: &Path) -> Result<Restore, String> {
    let payload = match crate::metadata::xmp_payload::read(content) {
        Ok(Some(payload)) => payload,
        Ok(None) => return Ok(Restore::Absent),
        Err(error) => return Ok(Restore::Ignored(error)),
    };
    if payload.source_sha256 != crate::metadata::xmp_payload::source_sha256(image)? {
        return Ok(Restore::Ignored(
            "the source image SHA-256 does not match".into(),
        ));
    }
    if let Err(error) = check_restorable(&payload.adjustments) {
        return Ok(Restore::Ignored(format!(
            "the full edit failed validation: {error}"
        )));
    }
    let current = record_projection(content)?;
    let converted = lightroom_reading(content, image)?;
    Ok(match reconcile(&payload, &current, &converted) {
        Ok(edit) => Restore::Restored(edit),
        Err(error) => Restore::Ignored(error),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn synthetic_edit() -> Value {
        json!({
            "exposure": 0.1234567,
            "contrast": 12,
            "halationAmount": 42,
            "hsl": {"reds": {"hue": 17.123456, "saturation": 30}},
            "colorGrading": {"shadows": {"hue": 220, "saturation": 18, "luminance": -4}},
            "curves": {"luma": [{"x":0,"y":0},{"x":127.4,"y":139.6},{"x":255,"y":250}]},
            "masks": [{"id":"painted-sky","name":"Painted sky","visible":true,"invert":false,"adjustments":{},"subMasks":[]}],
            "lutPath": "/owned/look.cube"
        })
    }

    fn restored(content: &str, image: &Path) -> Value {
        match restore(content, image).unwrap() {
            Restore::Restored(edit) => edit.adjustments,
            other => panic!("expected native restore, got {other:?}"),
        }
    }

    fn expected_native(adjustments: &Value) -> Value {
        let mut expected = adjustments.clone();
        expected["lutPath"] = json!("look.cube");
        expected
    }

    #[test]
    fn synthetic_round_trip_is_exact_and_image_mismatch_falls_back() {
        let directory = tempfile::tempdir().unwrap();
        let image = directory.path().join("photo.ARW");
        std::fs::write(&image, b"synthetic raw bytes").unwrap();
        let adjustments = synthetic_edit();
        let document = serialize(crate::metadata::xmp_dom::SKELETON, &adjustments, &image).unwrap();
        assert_eq!(
            restored(&document.xml, &image),
            expected_native(&adjustments)
        );
        std::fs::write(&image, b"different image bytes").unwrap();
        assert!(matches!(
            restore(&document.xml, &image).unwrap(),
            Restore::Ignored(reason) if reason.contains("SHA-256")
        ));
    }

    #[test]
    fn lightroom_projection_parses_back_and_named_losses_are_specific() {
        let directory = tempfile::tempdir().unwrap();
        let image = directory.path().join("photo.ARW");
        std::fs::write(&image, b"synthetic raw bytes").unwrap();
        let adjustments = synthetic_edit();
        let document = serialize(crate::metadata::xmp_dom::SKELETON, &adjustments, &image).unwrap();
        crate::metadata::xmp_dom::validate(&document.xml).unwrap();
        let projected = projection(&document.xml, &image).unwrap();
        assert_eq!(projected["exposure"], adjustments["exposure"]);
        assert_eq!(projected["contrast"], adjustments["contrast"]);
        assert_eq!(
            projected["colorGrading"]["shadows"],
            adjustments["colorGrading"]["shadows"]
        );
        assert_eq!(projected["curves"]["luma"][1], json!({"x":127,"y":140}));
        assert!(
            document
                .losses
                .iter()
                .any(|loss| loss.field == "halationAmount" && loss.name == "Halation Amount")
        );
        assert!(
            document
                .losses
                .iter()
                .any(|loss| loss.name == "Painted sky")
        );
        assert!(
            document
                .losses
                .iter()
                .any(|loss| loss.name == "LUT file" && loss.reason.contains("basename"))
        );
    }

    #[test]
    fn lightroom_exposure_change_wins_and_untouched_halation_is_restored() {
        let directory = tempfile::tempdir().unwrap();
        let image = directory.path().join("photo.ARW");
        std::fs::write(&image, b"synthetic raw bytes").unwrap();
        let document = serialize(
            crate::metadata::xmp_dom::SKELETON,
            &json!({"exposure":0.1234567,"halationAmount":42}),
            &image,
        )
        .unwrap();
        let changed = crate::metadata::xmp_dom::replace_image_properties(
            &document.xml,
            CRS,
            "crs",
            &["Exposure2012"],
            &[("Exposure2012", "1.5".into())],
        )
        .unwrap();
        let restored = restored(&changed, &image);
        assert_eq!(restored["exposure"], json!(1.5));
        assert_eq!(restored["halationAmount"], json!(42));
    }

    #[test]
    fn lightroom_nested_curve_and_hsl_changes_win() {
        let directory = tempfile::tempdir().unwrap();
        let image = directory.path().join("photo.ARW");
        std::fs::write(&image, b"synthetic raw bytes").unwrap();
        let document = serialize(
            crate::metadata::xmp_dom::SKELETON,
            &json!({
                "curves":{"luma":[{"x":0,"y":0},{"x":128,"y":140},{"x":255,"y":255}]},
                "hsl":{"reds":{"hue":10,"saturation":20}},
                "halationAmount":42
            }),
            &image,
        )
        .unwrap();
        let changed = crate::metadata::xmp_dom::replace_image_sequences(
            &document.xml,
            CRS,
            "crs",
            &["ToneCurvePV2012"],
            &[(
                "ToneCurvePV2012",
                vec!["0, 0".into(), "20, 40".into(), "255, 255".into()],
            )],
        )
        .unwrap();
        let changed = crate::metadata::xmp_dom::replace_image_properties(
            &changed,
            CRS,
            "crs",
            &["HueAdjustmentRed"],
            &[("HueAdjustmentRed", "25".into())],
        )
        .unwrap();
        let projected = projection(&changed, &image).unwrap();
        let restored = restored(&changed, &image);
        assert_eq!(restored["curves"]["luma"], projected["curves"]["luma"]);
        assert_eq!(
            restored["hsl"]["reds"]["hue"],
            projected["hsl"]["reds"]["hue"]
        );
        assert_eq!(restored["hsl"]["reds"]["saturation"], json!(20));
        assert_eq!(restored["halationAmount"], json!(42));
    }

    #[test]
    fn lightroom_crop_change_wins() {
        let directory = tempfile::tempdir().unwrap();
        let image = directory.path().join("photo.ARW");
        std::fs::write(&image, b"synthetic raw bytes").unwrap();
        let source = format!(
            r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:tiff="{TIFF}" tiff:ImageWidth="6000" tiff:ImageLength="4000" tiff:Orientation="1"/></rdf:RDF>"#
        );
        let document = serialize(
            &source,
            &json!({"crop":{"unit":"px","x":100,"y":100,"width":1000,"height":500},"rotation":0,"halationAmount":42}),
            &image,
        )
        .unwrap();
        let changed = crate::metadata::xmp_dom::replace_image_properties(
            &document.xml,
            CRS,
            "crs",
            &["CropLeft", "CropRight"],
            &[("CropLeft", "0.2".into()), ("CropRight", "0.8".into())],
        )
        .unwrap();
        let restored = restored(&changed, &image);
        assert_eq!(restored["crop"]["x"], json!(1200.0));
        assert_eq!(restored["crop"]["width"], json!(3600.0));
        assert_eq!(restored["crop"]["y"], json!(100.0));
        assert_eq!(restored["crop"]["height"], json!(500.0));
        assert_eq!(restored["halationAmount"], json!(42));
    }

    #[test]
    fn unprojectable_crop_clears_stale_lightroom_crop_fields() {
        let directory = tempfile::tempdir().unwrap();
        let image = directory.path().join("photo.ARW");
        std::fs::write(&image, b"synthetic raw bytes").unwrap();
        let source = format!(
            r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:crs="{CRS}" crs:HasCrop="True" crs:CropLeft="0.1" crs:CropRight="0.9"/></rdf:RDF>"#
        );
        let document = serialize(
            &source,
            &json!({"orientationSteps":1,"crop":{"unit":"px","x":100,"y":100,"width":1000,"height":500}}),
            &image,
        )
        .unwrap();
        assert_eq!(
            crate::metadata::xmp_dom::image_property(&document.xml, CRS, "HasCrop")
                .unwrap()
                .as_deref(),
            Some("False")
        );
        assert_eq!(
            crate::metadata::xmp_dom::image_property(&document.xml, CRS, "CropLeft").unwrap(),
            None
        );
        assert!(document.losses.iter().any(|loss| loss.field == "crop"));
    }

    #[test]
    fn lut_is_a_basename_while_prompts_and_patch_pixels_round_trip() {
        let directory = tempfile::tempdir().unwrap();
        let image = directory.path().join("photo.ARW");
        std::fs::write(&image, b"synthetic raw bytes").unwrap();
        let adjustments = json!({
            "lutPath":"/private/user/look.cube",
            "aiPatches":[{"id":"patch","name":"Sign","visible":true,"invert":false,"subMasks":[],
                "prompt":"remove the sign","patchData":{"color":"YWJj","mask":"YWJj"}}]
        });
        let document = serialize(crate::metadata::xmp_dom::SKELETON, &adjustments, &image).unwrap();
        let restored = restored(&document.xml, &image);
        assert_eq!(restored["lutPath"], json!("look.cube"));
        assert_eq!(restored["aiPatches"][0]["prompt"], json!("remove the sign"));
        assert_eq!(
            restored["aiPatches"][0]["patchData"]["color"],
            json!("YWJj")
        );
        assert_eq!(restored["aiPatches"][0]["patchData"]["mask"], json!("YWJj"));
    }

    #[test]
    fn foreign_packet_bytes_and_namespace_bindings_survive() {
        let directory = tempfile::tempdir().unwrap();
        let image = directory.path().join("photo.ARW");
        std::fs::write(&image, b"synthetic raw bytes").unwrap();
        let foreign = "<other:keep xmlns:other=\"urn:other\" data=\"raw &amp; spelling\"><![CDATA[untouched <text>]]></other:keep>";
        let source = format!(
            "<?xpacket begin=\"\"?><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:Description rdf:about=\"\">{foreign}</rdf:Description></rdf:RDF><?xpacket end=\"w\"?>"
        );
        let first = serialize(&source, &json!({"exposure":0.5}), &image).unwrap();
        assert!(first.xml.contains(foreign));
        assert!(first.xml.ends_with("<?xpacket end=\"w\"?>"));
        let second = serialize(&first.xml, &json!({"exposure":0.5}), &image).unwrap();
        assert!(second.xml.contains(foreign));
        assert_eq!(restored(&second.xml, &image), json!({"exposure":0.5}));
    }

    #[test]
    #[ignore = "set RAPIDROOM_CC0_RAW to a read-only CC0 raw file"]
    fn cc0_raw_round_trip_is_exact_and_lightroom_projection_parses() {
        let image = std::env::var("RAPIDROOM_CC0_RAW").expect("RAPIDROOM_CC0_RAW");
        let image = Path::new(&image);
        let adjustments = synthetic_edit();
        let document = serialize(crate::metadata::xmp_dom::SKELETON, &adjustments, image).unwrap();
        assert_eq!(
            restored(&document.xml, image),
            expected_native(&adjustments)
        );
        let projected = projection(&document.xml, image).unwrap();
        assert_eq!(projected["exposure"], adjustments["exposure"]);
        assert!(
            document
                .losses
                .iter()
                .any(|loss| loss.name == "Painted sky")
        );
    }

    #[test]
    fn ordinary_metadata_sync_preserves_the_native_edit_payload() {
        let _card = crate::library::file_ops::card_mode_test_support::CardMode::off();
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("sample.arw");
        let xmp = raw.with_extension("xmp");
        std::fs::write(&raw, b"raw bytes").unwrap();
        let adjustments = json!({"exposure":0.1234567,"halationAmount":23});
        let document = serialize(crate::metadata::xmp_dom::SKELETON, &adjustments, &raw).unwrap();
        std::fs::write(&xmp, document.xml).unwrap();
        let metadata = crate::metadata::sidecar::ImageMetadata {
            rating: 3,
            tags: Some(vec![format!(
                "{}red",
                crate::library::tagging::COLOR_TAG_PREFIX
            )]),
            ..Default::default()
        };
        crate::metadata::xmp::sync_metadata_to_xmp(
            &raw,
            &raw.with_extension("arw.rrdata"),
            &metadata,
            true,
        );
        let content = crate::metadata::xmp_dom::read(&xmp).unwrap();
        assert_eq!(crate::metadata::xmp::extract_xmp_rating(&content), Some(3));
        assert_eq!(
            crate::metadata::xmp::extract_xmp_label(&content).as_deref(),
            Some("Red")
        );
        assert_eq!(
            restore(&content, &raw).unwrap(),
            Restore::Restored(RestoredEdit {
                adjustments,
                applied_fields: BTreeSet::new(),
                kept: Vec::new(),
            })
        );
    }
    fn lightroom_save(content: &str, values: &[(&str, &str)]) -> String {
        let owned: Vec<&str> = values.iter().map(|(key, _)| *key).collect();
        let values: Vec<(&str, String)> = values
            .iter()
            .map(|(key, value)| (*key, (*value).to_string()))
            .collect();
        crate::metadata::xmp_dom::replace_image_properties(content, CRS, "crs", &owned, &values)
            .unwrap()
    }

    fn restored_edit(content: &str, image: &Path) -> RestoredEdit {
        match restore(content, image).unwrap() {
            Restore::Restored(edit) => edit,
            other => panic!("expected native restore, got {other:?}"),
        }
    }

    /// A Lightroom sidecar for a 6000x4000 raw, optionally with one local
    /// exposure correction on a linear gradient.
    fn lightroom_sidecar(local_exposure: Option<&str>) -> String {
        let corrections = local_exposure.map_or_else(String::new, |exposure| {
            format!(
                r#"<crs:MaskGroupBasedCorrections><rdf:Seq><rdf:li>
      <rdf:Description crs:What="Correction" crs:CorrectionAmount="1"
       crs:CorrectionActive="true" crs:CorrectionName="Sky"
       crs:LocalExposure2012="{exposure}">
      <crs:CorrectionMasks><rdf:Seq><rdf:li crs:What="Mask/Gradient"
       crs:MaskActive="true" crs:MaskName="Linear Gradient 1" crs:MaskBlendMode="0"
       crs:MaskInverted="false" crs:MaskValue="1" crs:ZeroX="0.5" crs:ZeroY="0.6"
       crs:FullX="0.5" crs:FullY="0.2"/></rdf:Seq></crs:CorrectionMasks>
      </rdf:Description></rdf:li></rdf:Seq></crs:MaskGroupBasedCorrections>"#
            )
        });
        format!(
            r#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about=""
   xmlns:tiff="http://ns.adobe.com/tiff/1.0/"
   xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/"
   tiff:ImageWidth="6000" tiff:ImageLength="4000"
   crs:ProcessVersion="15.4" crs:HasSettings="True" crs:Exposure2012="+0.30">
   {corrections}
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>
<?xpacket end="w"?>"#
        )
    }

    fn photo(directory: &tempfile::TempDir) -> std::path::PathBuf {
        let image = directory.path().join("photo.ARW");
        std::fs::write(&image, b"synthetic raw bytes").unwrap();
        image
    }

    #[test]
    fn lightroom_white_balance_change_wins_and_an_untouched_save_keeps_the_payload() {
        let directory = tempfile::tempdir().unwrap();
        let image = photo(&directory);
        let edit = json!({"exposure": 0.5, "temperature": 10, "tint": 5, "halationAmount": 42});
        let document = serialize(crate::metadata::xmp_dom::SKELETON, &edit, &image).unwrap();

        // Lightroom spells out its defaults on save without the user touching them.
        let untouched = lightroom_save(
            &document.xml,
            &[
                ("WhiteBalance", "As Shot"),
                ("SharpenEdgeMasking", "0"),
                ("ConvertToGrayscale", "False"),
            ],
        );
        let kept = restored_edit(&untouched, &image);
        assert_eq!(kept.adjustments, edit);
        assert!(kept.applied_fields.is_empty(), "{:?}", kept.applied_fields);
        assert!(kept.kept.is_empty());

        let changed = lightroom_save(
            &document.xml,
            &[
                ("WhiteBalance", "Custom"),
                ("Temperature", "3200"),
                ("Tint", "+20"),
            ],
        );
        let restored = restored_edit(&changed, &image);
        let converted = lightroom_reading(&changed, &image).unwrap();
        for key in ["temperature", "tint", "whiteBalance"] {
            assert_eq!(restored.adjustments[key], converted[key], "{key}");
        }
        assert_ne!(restored.adjustments["temperature"], json!(10));
        assert_eq!(restored.adjustments["exposure"], json!(0.5));
        assert_eq!(restored.adjustments["halationAmount"], json!(42));
        for field in ["WhiteBalance", "Temperature", "Tint"] {
            assert!(restored.applied_fields.contains(field), "{field}");
        }
    }

    #[test]
    fn lightroom_sharpening_grayscale_and_lens_changes_win() {
        let directory = tempfile::tempdir().unwrap();
        let image = photo(&directory);
        let edit = json!({"exposure": 0.5, "sharpness": 30, "halationAmount": 42});
        let document = serialize(crate::metadata::xmp_dom::SKELETON, &edit, &image).unwrap();
        let changed = lightroom_save(
            &document.xml,
            &[
                ("Sharpness", "80"),
                ("SharpenEdgeMasking", "50"),
                ("ConvertToGrayscale", "True"),
                ("GrayMixerRed", "-20"),
                ("LensProfileEnable", "1"),
                ("LensProfileDistortionScale", "50"),
            ],
        );
        let restored = restored_edit(&changed, &image);
        let sharpness = restored.adjustments["sharpness"].as_f64().unwrap();
        assert!(
            (sharpness - 80.0 / 150.0 * 100.0).abs() < 1e-9,
            "{sharpness}"
        );
        assert_eq!(restored.adjustments["sharpnessThreshold"], json!(40.0));
        assert_eq!(restored.adjustments["monochromeEnabled"], json!(true));
        assert_eq!(restored.adjustments["monochromeMix"]["reds"], json!(-20.0));
        assert_eq!(restored.adjustments["lensCorrectionMode"], json!("auto"));
        assert_eq!(restored.adjustments["lensDistortionAmount"], json!(50.0));
        assert_eq!(restored.adjustments["halationAmount"], json!(42));
        assert!(restored.kept.is_empty());
        for field in [
            "Sharpness",
            "SharpenEdgeMasking",
            "ConvertToGrayscale",
            "LensProfileEnable",
        ] {
            assert!(restored.applied_fields.contains(field), "{field}");
        }
    }

    #[test]
    fn a_lightroom_value_over_a_rapidroom_only_setting_is_kept_and_named() {
        let directory = tempfile::tempdir().unwrap();
        let image = photo(&directory);
        let edit = json!({"exposure": 0.5, "lensDistortionAmount": 80});
        let document = serialize(crate::metadata::xmp_dom::SKELETON, &edit, &image).unwrap();
        let changed = lightroom_save(&document.xml, &[("LensProfileEnable", "1")]);
        let restored = restored_edit(&changed, &image);
        assert_eq!(restored.adjustments, edit);
        assert_eq!(restored.kept.len(), 1);
        assert_eq!(restored.kept[0].name, "lens profile");
        assert!(restored.kept[0].covers("LensProfileEnable"));
        assert!(!restored.applied_fields.contains("LensProfileEnable"));
    }

    /// Save `content` the way Lightroom does without any edit: settings the
    /// sidecar names stay, every other one is written at the catalog's
    /// default, and the default profile's Look is added when no profile is
    /// named.
    fn untouched_lightroom_save(content: &str) -> String {
        let defaults =
            include_str!("../../tests/fixtures/lightroom-roundtrip/untouched-raw-save.xmp");
        let mut scalars = Vec::new();
        let mut lists = Vec::new();
        for (key, property) in crate::metadata::xmp_dom::photo_properties(defaults, CRS).unwrap() {
            let named = crate::metadata::xmp_dom::photo_properties(content, CRS)
                .unwrap()
                .contains_key(&key);
            match property {
                crate::metadata::xmp_dom::PhotoProperty::Scalar(value) if !named => {
                    scalars.push((key, value));
                }
                crate::metadata::xmp_dom::PhotoProperty::List(items) if !named => {
                    lists.push((key, items));
                }
                _ => {}
            }
        }
        let keys: Vec<&str> = scalars.iter().map(|(key, _)| key.as_str()).collect();
        let values: Vec<(&str, String)> = scalars
            .iter()
            .map(|(key, value)| (key.as_str(), value.clone()))
            .collect();
        let saved =
            crate::metadata::xmp_dom::replace_image_properties(content, CRS, "crs", &keys, &values)
                .unwrap();
        let keys: Vec<&str> = lists.iter().map(|(key, _)| key.as_str()).collect();
        let sequences: Vec<(&str, Vec<String>)> = lists
            .iter()
            .map(|(key, items)| (key.as_str(), items.clone()))
            .collect();
        let saved = crate::metadata::xmp_dom::replace_image_sequences(
            &saved, CRS, "crs", &keys, &sequences,
        )
        .unwrap();
        let profile_named = crate::metadata::xmp_dom::image_property(content, CRS, "CameraProfile")
            .unwrap()
            .is_some();
        if profile_named
            || !crate::metadata::xmp_dom::photo_looks(content)
                .unwrap()
                .is_empty()
        {
            return saved;
        }
        let look = &defaults[defaults.find("<crs:Look>").unwrap()
            ..defaults.find("</crs:Look>").unwrap() + "</crs:Look>".len()];
        let end = saved.rfind("</rdf:Description>").unwrap();
        format!("{}{look}{}", &saved[..end], &saved[end..])
    }

    #[test]
    fn an_untouched_lightroom_save_of_a_full_edit_restores_it_unchanged() {
        let directory = tempfile::tempdir().unwrap();
        let image = photo(&directory);
        let mask = json!([{"id":"sky","name":"Sky","visible":true,"invert":false,"opacity":100,
            "adjustments":{"exposure":-0.3},
            "subMasks":[{"id":"sky-radial","type":"radial","visible":true,"mode":"additive",
                "parameters":{"centerX":3000,"centerY":800,"radiusX":2000,"radiusY":900,
                    "rotation":0,"feather":0.5}}]}]);
        let edit = json!({
            "exposure": 0.2, "contrast": 15, "highlights": -40, "shadows": 25,
            "vibrance": 15, "temperature": 6, "tint": 3, "sharpness": 30,
            "halationAmount": 20,
            "hsl": {"reds": {"hue": 0, "saturation": 15, "luminance": 0}},
            "curves": {"luma": [{"x":0,"y":0},{"x":64,"y":56},{"x":192,"y":204},{"x":255,"y":255}]},
            "masks": mask,
        });
        // Without a RapidRoom curve, Lightroom's linear curve and default Look
        // are what a missing profile would bring back.
        let mut flat = edit.clone();
        flat.as_object_mut().unwrap().remove("curves");
        for (edit, lens) in [(&edit, "auto"), (&edit, "manual"), (&flat, "auto")] {
            let mut edit = edit.clone();
            edit["lensCorrectionMode"] = json!(lens);
            let document = serialize(crate::metadata::xmp_dom::SKELETON, &edit, &image).unwrap();
            assert!(
                !document
                    .losses
                    .iter()
                    .any(|loss| loss.field.starts_with("lens")),
                "{:?}",
                document.losses
            );
            let saved = untouched_lightroom_save(&document.xml);
            assert!(saved.contains(r#"crs:Sharpness="40""#), "{lens}");
            assert!(saved.contains(r#"crs:ColorNoiseReduction="25""#), "{lens}");
            let restored = restored_edit(&saved, &image);
            assert_eq!(restored.adjustments, edit, "{lens}");
            assert!(
                restored.applied_fields.is_empty(),
                "{lens}: {:?}",
                restored.applied_fields
            );
            assert!(restored.kept.is_empty(), "{lens}: {:?}", restored.kept);
        }
    }

    #[test]
    fn export_names_the_lens_and_profile_state_lightroom_would_otherwise_default() {
        let directory = tempfile::tempdir().unwrap();
        let image = photo(&directory);
        let property =
            |xml: &str, key: &str| crate::metadata::xmp_dom::image_property(xml, CRS, key).unwrap();
        let auto = serialize(
            crate::metadata::xmp_dom::SKELETON,
            &json!({"lensCorrectionMode":"auto","lensTcaEnabled":false,
                "lensVignetteEnabled":false,"lensDistortionAmount":80}),
            &image,
        )
        .unwrap()
        .xml;
        assert_eq!(property(&auto, "LensProfileEnable").as_deref(), Some("1"));
        assert_eq!(property(&auto, "AutoLateralCA").as_deref(), Some("0"));
        assert_eq!(
            property(&auto, "LensProfileDistortionScale").as_deref(),
            Some("80")
        );
        assert_eq!(
            property(&auto, "LensProfileVignettingScale").as_deref(),
            Some("0")
        );
        assert_eq!(
            property(&auto, "CameraProfile").as_deref(),
            Some("Adobe Standard")
        );

        let off = serialize(
            crate::metadata::xmp_dom::SKELETON,
            &json!({"exposure":0.5}),
            &image,
        )
        .unwrap()
        .xml;
        assert_eq!(property(&off, "LensProfileEnable").as_deref(), Some("0"));
        assert_eq!(property(&off, "AutoLateralCA").as_deref(), Some("0"));
        assert_eq!(property(&off, "LensProfileDistortionScale"), None);

        // A profile Lightroom chose stays.
        let chosen = crate::metadata::xmp_dom::replace_image_properties(
            crate::metadata::xmp_dom::SKELETON,
            CRS,
            "crs",
            &["CameraProfile"],
            &[("CameraProfile", "Camera ST".to_string())],
        )
        .unwrap();
        let kept = serialize(&chosen, &json!({"exposure":0.5}), &image)
            .unwrap()
            .xml;
        assert_eq!(
            property(&kept, "CameraProfile").as_deref(),
            Some("Camera ST")
        );
    }

    #[test]
    fn lightroom_mask_edits_win_unless_rapidroom_changed_the_masks_too() {
        let directory = tempfile::tempdir().unwrap();
        let image = photo(&directory);
        let source = lightroom_sidecar(Some("0.5"));
        let mut imported = projection(&source, &image).unwrap();
        assert_eq!(imported["masks"].as_array().unwrap().len(), 1);
        imported["halationAmount"] = json!(42);
        let document = serialize(&source, &imported, &image).unwrap();
        assert_eq!(restored(&document.xml, &image), imported);

        let edited = document.xml.replace(
            r#"crs:LocalExposure2012="0.5""#,
            r#"crs:LocalExposure2012="1.25""#,
        );
        assert_ne!(edited, document.xml);
        let lightroom_won = restored_edit(&edited, &image);
        assert_eq!(
            lightroom_view(lightroom_won.adjustments.clone())["masks"],
            lightroom_view(projection(&edited, &image).unwrap())["masks"]
        );
        assert_eq!(lightroom_won.adjustments["halationAmount"], json!(42));
        assert!(lightroom_won.kept.is_empty());

        // RapidRoom changed the masks as well: keep them and say so.
        let mut own = imported.clone();
        own["masks"][0]["name"] = json!("Sky, darker");
        let document = serialize(&source, &own, &image).unwrap();
        let edited = document.xml.replace(
            r#"crs:LocalExposure2012="0.5""#,
            r#"crs:LocalExposure2012="1.25""#,
        );
        let conflict = restored_edit(&edited, &image);
        assert_eq!(conflict.adjustments["masks"], own["masks"]);
        assert_eq!(conflict.kept.len(), 1);
        assert_eq!(conflict.kept[0].name, "masks");
    }

    #[test]
    fn masks_added_in_lightroom_join_the_rapidroom_masks() {
        let directory = tempfile::tempdir().unwrap();
        let image = photo(&directory);
        let edit = json!({
            "exposure": 0.5,
            "masks": [{"id": "painted-sky", "name": "Painted sky", "visible": true,
                "invert": false, "adjustments": {}, "subMasks": []}]
        });
        let document = serialize(&lightroom_sidecar(None), &edit, &image).unwrap();
        let with_mask = lightroom_sidecar(Some("0.5"));
        let corrections = &with_mask[with_mask.find("<crs:MaskGroupBasedCorrections>").unwrap()
            ..with_mask.find("</crs:MaskGroupBasedCorrections>").unwrap()
                + "</crs:MaskGroupBasedCorrections>".len()];
        let added = document.xml.replacen(
            "</rdf:Description>",
            &format!("{corrections}</rdf:Description>"),
            1,
        );
        let restored = restored_edit(&added, &image);
        let masks = restored.adjustments["masks"].as_array().unwrap();
        assert_eq!(masks.len(), 2);
        assert_eq!(masks[0], edit["masks"][0]);
        assert_eq!(
            lightroom_view(json!({"masks": [masks[1].clone()]}))["masks"],
            lightroom_view(projection(&added, &image).unwrap())["masks"]
        );
    }

    #[test]
    fn lightroom_grid_rewrites_and_spelled_out_defaults_are_not_edits() {
        let directory = tempfile::tempdir().unwrap();
        let image = photo(&directory);
        let edit = json!({"exposure": 0.1234567, "contrast": 12, "halationAmount": 42});
        let document = serialize(crate::metadata::xmp_dom::SKELETON, &edit, &image).unwrap();
        let written = crate::metadata::xmp_dom::image_property(&document.xml, CRS, "Exposure2012")
            .unwrap()
            .unwrap();
        let on_grid = format!("{:+.2}", written.parse::<f64>().unwrap());
        assert_ne!(on_grid, written);
        let resaved = lightroom_save(
            &document.xml,
            &[
                ("Exposure2012", on_grid.as_str()),
                ("Contrast2012", "+12"),
                ("HueAdjustmentRed", "0"),
                ("Vibrance", "0"),
            ],
        );
        let restored = restored_edit(&resaved, &image);
        assert_eq!(restored.adjustments, edit);
        assert!(
            restored.applied_fields.is_empty(),
            "{:?}",
            restored.applied_fields
        );

        assert!(scalar_equal("0.1234567", "+0.12"));
        assert!(scalar_equal("12", "+12"));
        assert!(!scalar_equal("0.1234567", "+0.13"));
        assert!(!scalar_equal("12", "13"));
    }

    #[test]
    fn gui_masks_the_mcp_schema_does_not_know_still_restore() {
        let directory = tempfile::tempdir().unwrap();
        let image = photo(&directory);
        let png = {
            let mut bytes = std::io::Cursor::new(Vec::new());
            image::GrayImage::from_pixel(4, 4, image::Luma([200u8]))
                .write_to(&mut bytes, image::ImageFormat::Png)
                .unwrap();
            base64::Engine::encode(
                &base64::engine::general_purpose::STANDARD,
                bytes.into_inner(),
            )
        };
        let sub = |id: &str, kind: &str, parameters: Value| {
            json!({"id": id, "type": kind, "visible": true, "invert": false,
                "opacity": 100, "mode": "additive", "name": id, "parameters": parameters})
        };
        let ai = |extra: Value| {
            let mut parameters = json!({"maskDataBase64": png, "aiSource": "source-a1b2c3",
                "grow": 0, "feather": 0, "rotation": 0, "flipHorizontal": false,
                "flipVertical": false, "orientationSteps": 0});
            parameters
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            parameters
        };
        let edit = json!({
            "exposure": 0.3,
            "halationAmount": 20,
            "masks": [{
                "id": "gui", "name": "GUI masks", "visible": true, "invert": false,
                "opacity": 100, "adjustments": {"exposure": -0.2},
                "subMasks": [
                    sub("sky", "ai-sky", ai(json!({}))),
                    sub("text", "ai-text", ai(json!({"prompt": "red maple"}))),
                    sub("face", "ai-face", ai(json!({"parts": ["faceSkin", "eyes"]}))),
                    sub("match", "match-brush", json!({"lines": [{"tool": "brush",
                        "brushSize": 40, "feather": 0.5, "points": [{"x": 10, "y": 10}]}],
                        "tolerance": 30, "rotation": 0, "flipHorizontal": false,
                        "flipVertical": false, "orientationSteps": 0})),
                    sub("pen", "pen", json!({"points": [{"x": 1, "y": 1}, {"x": 50, "y": 1},
                        {"x": 50, "y": 40}], "closed": true, "feather": 0.02})),
                    sub("rect", "rectangle", json!({"centerX": 100, "centerY": 80,
                        "width": 60, "height": 40, "rotation": 0, "roundness": 0,
                        "feather": 0.1})),
                ],
            }],
        });
        let document = serialize(crate::metadata::xmp_dom::SKELETON, &edit, &image).unwrap();
        let restored = restored_edit(&document.xml, &image);
        assert_eq!(restored.adjustments, edit);
        let saved = untouched_lightroom_save(&document.xml);
        assert_eq!(restored_edit(&saved, &image).adjustments, edit);
    }

    #[test]
    fn a_payload_that_fails_validation_falls_back_with_a_reason() {
        let directory = tempfile::tempdir().unwrap();
        let image = photo(&directory);
        let document = serialize(
            crate::metadata::xmp_dom::SKELETON,
            &json!({"exposure": 0.5}),
            &image,
        )
        .unwrap();
        let mut payload = crate::metadata::xmp_payload::read(&document.xml)
            .unwrap()
            .unwrap();
        // A mask the renderer cannot read.
        payload.adjustments = json!({"exposure": 0.5, "masks": [{"id": "broken"}]});
        let invalid = crate::metadata::xmp_payload::embed(&document.xml, &payload).unwrap();
        assert!(matches!(
            restore(&invalid, &image).unwrap(),
            Restore::Ignored(reason) if reason.contains("failed validation")
        ));
    }
}
