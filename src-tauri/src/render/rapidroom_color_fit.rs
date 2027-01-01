//! How colours that are too strong for the screen or the export are made to fit at the very end.
//!
//! They are paled: the channels that lie outside are lifted, softly, from a starting point on.
//! Until 2.10 that started at 80 % of the way to the edge. A glowing red has most to lose there:
//! it gets so much blue back that it turns pink. New edits start at 97 %, which keeps the hue and
//! still leaves every channel above zero, so folds and glow stay visible.
//!
//! The same mark says how three sliders act (#159). From version 2 on Contrast turns around a
//! lighter tone, Highlights starts lower in dark scenes, and the colour mixer no longer darkens a
//! colour whose hue it turns.
//!
//! An edit keeps the picture it was made with: the version is written when a raw is first
//! opened and never changes with a slider, a preset or a paste.
use std::path::Path;

use serde_json::Value;

use crate::decode::formats::is_raw_file;
use crate::render::adjustment_utils::{is_default_adjustments, is_unedited};
use crate::render::color_space::{GamutCompression, OutputColorSpace, OutputTransform};

pub const COLOR_FIT_KEY: &str = "colorFitVersion";
/// 0 or absent: edits up to 2.10. 1: edits from 2.11, strong colours keep their hue. 2: new edits,
/// Contrast, Highlights and the colour mixer also act closer to Lightroom.
pub const COLOR_FIT_VERSION: u64 = 2;
/// The newest version whose raws look the same as long as no slider of `uses_new_sliders` is moved.
pub const SAME_WITHOUT_EDITS: u64 = 1;
const TRUE_HUE_START: f32 = 0.97;

pub fn color_fit_version(adjustments: &Value) -> u64 {
    if is_unedited(adjustments) {
        return COLOR_FIT_VERSION;
    }
    adjustments[COLOR_FIT_KEY].as_u64().unwrap_or(0)
}

/// The version the shader's sliders follow. Other photos have no mark and keep their sliders.
pub fn slider_version(adjustments: &Value, is_raw: bool) -> u32 {
    if is_raw {
        color_fit_version(adjustments).min(COLOR_FIT_VERSION) as u32
    } else {
        0
    }
}

/// Whether versions 1 and 2 can look different. Masks never count: they are always an edit.
pub fn uses_new_sliders(adjustments: &Value) -> bool {
    let is_moved = |value: &Value| value.as_f64().unwrap_or(0.0) != 0.0;
    let is_mixed = |bands: &serde_json::Map<String, Value>| {
        let mut moved = bands.values().filter_map(Value::as_object);
        moved.any(|band| band.values().any(is_moved))
    };
    is_moved(&adjustments["contrast"])
        || is_moved(&adjustments["highlights"])
        || adjustments["hsl"].as_object().is_some_and(is_mixed)
}

/// Where the paling starts for this photo, or `None` for a photo whose colours always fit.
pub fn compression_start(adjustments: &Value, is_raw: bool) -> Option<f32> {
    is_raw.then(|| match color_fit_version(adjustments) {
        0 => GamutCompression::THRESHOLD,
        _ => TRUE_HUE_START,
    })
}

/// The last step for a photo that is shown or saved as sRGB.
pub fn srgb_output(adjustments: &Value, is_raw: bool) -> OutputTransform {
    OutputTransform::fitted(
        OutputColorSpace::Srgb,
        compression_start(adjustments, is_raw),
    )
}

/// Marks the defaults of a raw. Other photos have no colours that are too strong.
pub fn mark_unedited(defaults: &mut Value, path: &Path) {
    if is_raw_file(path)
        && let Some(defaults) = defaults.as_object_mut()
    {
        defaults.insert(COLOR_FIT_KEY.to_string(), COLOR_FIT_VERSION.into());
    }
}

/// Whether the photo looks as it would without edits. Up to 2.10 the defaults were saved without
/// the mark: taking those as "no edits" would change the picture. Those of 2.11 look the same now.
pub fn is_as_unedited(adjustments: &Value, path: &Path) -> bool {
    !is_raw_file(path)
        || match adjustments[COLOR_FIT_KEY].as_u64() {
            Some(COLOR_FIT_VERSION) => true,
            Some(SAME_WITHOUT_EDITS) => !uses_new_sliders(adjustments),
            _ => false,
        }
}

/// Nothing but defaults, also from a version that didn't write the mark. Such a photo counts as
/// not edited, but keeps its picture.
pub fn has_only_defaults(adjustments: &Value, path: &Path) -> bool {
    let mut marked = adjustments.clone();
    mark_unedited(&mut marked, path);
    is_default_adjustments(&marked, path)
}

/// A picture made from a photo is shown the same way as the photo. Without the mark there is
/// nothing to write, so what an older version recorded about a photo still compares equal.
pub fn copy_color_fit(source: &Value, target: &mut Value) {
    if let Some(target) = target.as_object_mut() {
        match color_fit_version(source) {
            0 => target.remove(COLOR_FIT_KEY),
            version => target.insert(COLOR_FIT_KEY.to_string(), version.into()),
        };
    }
}

/// An import replaced `before`: a photo without edits gets the new way, any other keeps its own.
pub fn mark_imported(before: &Value, imported: &mut Value, path: &Path) {
    let is_blank = before.is_null() || before.as_object().is_some_and(|edit| edit.is_empty());
    if is_blank || has_only_defaults(before, path) {
        mark_unedited(imported, path);
    } else {
        copy_color_fit(before, imported);
    }
}

#[cfg(test)]
#[path = "rapidroom_color_fit_tests.rs"]
mod tests;
