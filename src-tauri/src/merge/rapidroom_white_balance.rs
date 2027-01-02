//! The color matrix of a merged DNG, by which such a file is recognized again (#1370).

use crate::render::color_space::WORKING;

/// XYZ to our working colors, row by row. It doesn't say the light that the sources were taken in.
pub fn color_matrix() -> Vec<f64> {
    let matrix = WORKING.to_xyz().inverse();
    matrix.transpose().to_cols_array().to_vec()
}

#[cfg(test)]
#[path = "rapidroom_white_balance_tests.rs"]
pub(crate) mod tests;
