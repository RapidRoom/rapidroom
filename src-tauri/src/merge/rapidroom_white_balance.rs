//! The light that the sources of a merged DNG were taken in (#1370).
//!
//! Each source is balanced for its own light before the merge, so the DNG holds neutral colors. Its color
//! matrix says which light was neutral. That is how a DNG names it, so other programs read it too.

use crate::decode::as_shot::{Light, as_shot_for};
use crate::decode::formats::is_raw_file;
use crate::decode::white_balance::WhiteBalance;
use crate::render::color_space::{WORKING, chromatic_adaptation, chromaticity_to_xyz};
use glam::DVec2;
use serde_json::Value;

/// XYZ to our working colors, row by row, for colors that are neutral in this light. Without one it is
/// the matrix of every merge before #1370, which makes other programs read 6,504 K.
pub fn color_matrix(light: Option<WhiteBalance>) -> Vec<f64> {
    let from_xyz = WORKING.to_xyz().inverse();
    let matrix = light
        .map(|light| {
            let white = chromaticity_to_xyz(DVec2::from(light.to_xy()));
            from_xyz * chromatic_adaptation(white, chromaticity_to_xyz(WORKING.white))
        })
        .filter(|matrix| matrix.is_finite() && reads_back(*matrix, light))
        .unwrap_or(from_xyz);
    rows(matrix)
}

fn rows(matrix: glam::DMat3) -> Vec<f64> {
    matrix.transpose().to_cols_array().to_vec()
}

/// A light far outside of what a white balance can name would come back as another one.
fn reads_back(matrix: glam::DMat3, light: Option<WhiteBalance>) -> bool {
    let matrix: Vec<f32> = rows(matrix).into_iter().map(|value| value as f32).collect();
    let read = WhiteBalance::from_camera_neutral(&matrix, &[1.0; 3]);
    read.zip(light).is_some_and(|(read, light)| {
        (read.temperature / light.temperature - 1.0).abs() < 0.01
            && (read.tint - light.tint).abs() < 1.0
    })
}

/// The mean of the sources. A panorama evens its colors out towards their mean, and in the other merges
/// every source has its share. None as soon as one source doesn't say its light.
pub fn of_sources<'a>(paths: impl IntoIterator<Item = &'a String>) -> Option<WhiteBalance> {
    let lights: Option<Vec<WhiteBalance>> = paths
        .into_iter()
        .map(|path| {
            let as_shot = is_raw_file(path).then(|| as_shot_for(path, &Value::Null))?;
            (as_shot.light == Light::Known).then_some(as_shot.white_balance)
        })
        .collect();
    mean(&lights?)
}

/// Temperatures have even steps in mired, not in kelvin.
fn mean(lights: &[WhiteBalance]) -> Option<WhiteBalance> {
    let count = lights.len() as f64;
    let mired = lights.iter().map(|l| 1e6 / l.temperature).sum::<f64>() / count;
    (!lights.is_empty()).then(|| WhiteBalance {
        temperature: 1e6 / mired,
        tint: lights.iter().map(|l| l.tint).sum::<f64>() / count,
    })
}

#[cfg(test)]
#[path = "rapidroom_white_balance_tests.rs"]
pub(crate) mod tests;
