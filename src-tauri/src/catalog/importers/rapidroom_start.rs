//! What an edit from Lightroom starts from, and the one place to switch that.
//!
//! RapidRAW starts it from the develop defaults since January 2027 (a945e6dee): a raw gets the
//! baseline exposure and Match Camera Look, and Lightroom's values come on top. Photos that an
//! earlier import edited and nobody changed since get that start at the next import. RapidRoom
//! converts Lightroom's edits with its own code, so the same is done here for both of its imports.

use super::PhotoBase;
use crate::render::adjustment_utils::uncropped_default_adjustments;
use serde_json::Value;
use std::path::Path;

/// `false`: an imported edit starts from nothing, as up to 2.12, and nothing is repaired.
pub(crate) const FROM_DEFAULTS: bool = true;
/// `false`: only edits that are imported from now on get the new start.
pub(super) const REPAIR_UNTOUCHED: bool = FROM_DEFAULTS;

/// Goes into the stored hash of an edit, so that another one repairs what it marked before.
pub(super) const DEVELOP_TAG: &str = if REPAIR_UNTOUCHED {
    "develop-defaults"
} else {
    "absolute-white-balance"
};

/// Puts the values of `imported` on top of the photo's defaults. Lightroom's crop is known, so
/// the one that was set in the camera stays out.
pub(crate) fn start_from_defaults(imported: &mut Value, source: &Path) {
    if !FROM_DEFAULTS {
        return;
    }
    if let Value::Object(fields) = imported {
        let fields = std::mem::take(fields);
        *imported = uncropped_default_adjustments(source);
        if let Some(start) = imported.as_object_mut() {
            start.extend(fields);
        }
    }
}

/// An import by our own converter compares Lightroom's text, which has no tag.
pub(super) fn needs_repair(base: &PhotoBase) -> bool {
    REPAIR_UNTOUCHED
        && base.applied.is_some()
        && base.values.develop_text.is_some()
        && !base.from_defaults
}
