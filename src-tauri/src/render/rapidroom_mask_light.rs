//! White balance of a mask: relative to the photo's, or its own light in Kelvin (mixed light).
use crate::decode::white_balance::{self, WhiteBalance};
use serde_json::Value;

/// Only `whiteBalanceMode: "absolute"` opts in: presets applied to a mask have always left a
/// `whiteBalance` there that renders nothing. Without a stored light, and on photos that
/// have no Kelvin scale (JPEG, TIFF), the mask stays relative.
pub(super) fn has_own_light(adj: &Value, is_raw: bool) -> bool {
    is_raw && adj["whiteBalanceMode"] == "absolute" && adj["whiteBalance"].is_object()
}

/// The light a mask is balanced for, given the photo's white balance.
pub(super) fn mask_light(adj: &Value, photo: WhiteBalance, is_raw: bool) -> WhiteBalance {
    if has_own_light(adj, is_raw) {
        return white_balance::from_adjustments(adj, photo);
    }
    photo.shifted(
        adj["temperature"].as_f64().unwrap_or(0.0),
        adj["tint"].as_f64().unwrap_or(0.0),
    )
}

#[cfg(test)]
#[path = "rapidroom_mask_light_tests.rs"]
mod tests;
