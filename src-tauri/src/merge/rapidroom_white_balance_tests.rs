use super::*;
use crate::decode::as_shot::{AsShot, Light};
use crate::decode::raw_processing::read_as_shot;
use crate::decode::white_balance::WhiteBalance;
use crate::merge::dng::{DngDescription, encode_linear_dng};
use crate::merge::raster::Raster;

/// A merge as it is saved.
pub(crate) fn merged_dng(make: &str) -> Vec<u8> {
    let mut image = Raster::new(300, 200, 3);
    for (i, value) in image.data.iter_mut().enumerate() {
        *value = ((i * 37) % 101) as f32 / 100.0;
    }
    let description = DngDescription {
        make,
        model: "Camera",
        baseline_exposure: 0.0,
        preview: None,
        lens: None,
    };
    encode_linear_dng(&image, &description).unwrap()
}

/// A raw whose samples are balanced already, by gains that the file doesn't hold.
pub(crate) fn raw_without_light() -> Vec<u8> {
    let sensor = [
        0.82, -0.2976, -0.0719, -0.4296, 1.2053, 0.2532, -0.0429, 0.1282, 0.5774,
    ];
    let bytes = |values: &[f64]| -> Vec<u8> {
        let numbers = values.iter().map(|value| (value * 1e6).round() as i32);
        numbers
            .flat_map(|n| [n.to_le_bytes(), 1_000_000_i32.to_le_bytes()].concat())
            .collect()
    };
    let (ours, mut dng) = (bytes(&color_matrix()), merged_dng("SONY"));
    let at = dng.windows(ours.len()).position(|w| w == ours).unwrap();
    dng[at..at + ours.len()].copy_from_slice(&bytes(&sensor));
    dng
}

fn read(dng: &[u8]) -> AsShot {
    read_as_shot(dng).unwrap()
}

#[test]
fn a_merge_keeps_the_assumed_value() {
    // XYZ to Rec. 2020, as in every merge.
    let fixed = [
        1.716_651, -0.355_671, -0.253_366, -0.666_684, 1.616_481, 0.015_769, 0.017_640, -0.042_771,
        0.942_103,
    ];
    for (value, fixed) in color_matrix().iter().zip(fixed) {
        assert!((value - fixed).abs() < 1e-5, "{value} {fixed}");
    }
    let sony = read(&merged_dng("SONY"));
    assert_eq!(sony.white_balance, WhiteBalance::reference());
    let canon = read(&merged_dng("Canon"));
    assert!((canon.white_balance.temperature - 6504.0).abs() < 2.0);
    for as_shot in [sony, canon] {
        assert_eq!(as_shot.light, Light::LostInMerge);
    }
    let without = read(&raw_without_light());
    assert_eq!(without.light, Light::Unknown);
    assert_eq!(without.white_balance, WhiteBalance::reference());
}
