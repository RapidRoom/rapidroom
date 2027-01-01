//! Match Camera with AgX keeps the camera's hues. AgX turns dark, saturated
//! oranges towards yellow, and no matrix in front of it can undo that. So the
//! result keeps the lightness and saturation of AgX and takes its hue from the
//! Standard match. Near-neutral colours and highlights stay as AgX makes them.
//! `camera_hue` in shader.wgsl does the same.
use glam::{Mat3, Vec3};

use crate::decode::camera_match::CameraMatch;
use crate::render::agx::{agx, hsv_to_rgb, rgb_to_hsv};
use crate::render::image_processing::smoothstep;

const HIGHLIGHT_START: f32 = 0.7;
const HIGHLIGHT_END: f32 = 1.0;
const NEUTRAL_SATURATION: f32 = 0.02;
const FULL_SATURATION: f32 = 0.08;

pub fn shader_constants() -> String {
    format!(
        "const CAMERA_HUE_HIGHLIGHT_START: f32 = {HIGHLIGHT_START:?};\n\
         const CAMERA_HUE_HIGHLIGHT_END: f32 = {HIGHLIGHT_END:?};\n\
         const CAMERA_HUE_NEUTRAL: f32 = {NEUTRAL_SATURATION:?};\n\
         const CAMERA_HUE_FULL: f32 = {FULL_SATURATION:?};\n"
    )
}

/// The Standard match's matrix for a scene at the exposure of the AgX match.
pub fn hue_matrix(look: &CameraMatch) -> Mat3 {
    Mat3::from_cols_array_2d(&look.basic.matrix) * (look.basic.exposure - look.agx.exposure).exp2()
}

/// A scene at the exposure of the AgX match, as Match Camera shows it with AgX.
pub fn agx_display(look: &CameraMatch, hue_matrix: &Mat3, scene: Vec3) -> Vec3 {
    let shown = agx().tonemap(look.agx.apply(scene));
    with_hue(shown, (*hue_matrix * scene).map(|c| look.encoded(c)))
}

fn with_hue(shown: Vec3, reference: Vec3) -> Vec3 {
    let hue = rgb_to_hsv(shown).x;
    let camera = rgb_to_hsv(reference);
    let coloured =
        ((camera.y - NEUTRAL_SATURATION) / (FULL_SATURATION - NEUTRAL_SATURATION)).clamp(0.0, 1.0);
    let weight = coloured * (1.0 - smoothstep(HIGHLIGHT_START, HIGHLIGHT_END, camera.z));
    let turn = camera.x - hue;
    let pure = hsv_to_rgb(Vec3::new(hue + weight * (turn - turn.round()), 1.0, 1.0));
    let low = shown.min_element();
    let moved = low + (shown.max_element() - low) * pure;
    if weight > 0.0 { moved } else { shown }
}

#[cfg(test)]
#[path = "rapidroom_camera_hue_tests.rs"]
pub(crate) mod tests;
