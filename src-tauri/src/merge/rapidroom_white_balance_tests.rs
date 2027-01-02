use super::*;
use crate::decode::as_shot::AsShot;
use crate::decode::raw_processing::{develop_raw_image, read_as_shot};
use crate::merge::dng::{DngDescription, encode_linear_dng};
use crate::merge::raster::Raster;

const WARM: WhiteBalance = WhiteBalance {
    temperature: 3200.0,
    tint: 12.0,
};

/// A merge as it is saved, or without a `light` as it was saved before #1370.
pub(crate) fn merged_dng(make: &str, light: Option<WhiteBalance>) -> Vec<u8> {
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
        white_balance: light,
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
    let (ours, mut dng) = (bytes(&color_matrix(None)), merged_dng("SONY", None));
    let at = dng.windows(ours.len()).position(|w| w == ours).unwrap();
    dng[at..at + ours.len()].copy_from_slice(&bytes(&sensor));
    dng
}

fn read(dng: &[u8]) -> AsShot {
    read_as_shot(dng).unwrap()
}

#[test]
fn a_merge_says_the_light_of_its_sources() {
    for make in ["SONY", "Canon"] {
        for light in [
            WARM,
            WhiteBalance {
                temperature: 9000.0,
                tint: -20.0,
            },
        ] {
            let as_shot = read(&merged_dng(make, Some(light)));
            assert_eq!(as_shot.light, Light::Known, "{make}");
            let found = as_shot.white_balance;
            assert!((found.temperature / light.temperature - 1.0).abs() < 1e-3);
            assert!((found.tint - light.tint).abs() < 0.1, "{found:?}");
            assert!(as_shot.camera.is_none());
        }
    }
}

#[test]
fn an_earlier_merge_keeps_the_assumed_value() {
    // XYZ to Rec. 2020, as in every merge until now.
    let fixed = [
        1.716_651, -0.355_671, -0.253_366, -0.666_684, 1.616_481, 0.015_769, 0.017_640, -0.042_771,
        0.942_103,
    ];
    for (value, fixed) in color_matrix(None).iter().zip(fixed) {
        assert!((value - fixed).abs() < 1e-5, "{value} {fixed}");
    }
    let sony = read(&merged_dng("SONY", None));
    assert_eq!(sony.white_balance, WhiteBalance::reference());
    let canon = read(&merged_dng("Canon", None));
    assert!((canon.white_balance.temperature - 6504.0).abs() < 2.0);
    for as_shot in [sony, canon] {
        assert_eq!(as_shot.light, Light::LostInMerge);
    }
    let without = read(&raw_without_light());
    assert_eq!(without.light, Light::Unknown);
    assert_eq!(without.white_balance, WhiteBalance::reference());
}

#[test]
fn the_light_does_not_change_the_picture() {
    let develop = |light| {
        let bytes = merged_dng("SONY", light);
        let developed = develop_raw_image(&bytes, false, 0.0, 0.0, false, None, false, None);
        developed.unwrap().image.into_rgb32f().into_raw()
    };
    let (with, without) = (develop(Some(WARM)), develop(None));
    let largest = with.iter().zip(&without).map(|(a, b)| (a - b).abs());
    assert!(largest.fold(0.0, f32::max) < 1e-4);
}

#[test]
fn a_light_that_has_no_name_is_left_out() {
    for light in [
        WhiteBalance {
            temperature: 900.0,
            tint: 900.0,
        },
        WhiteBalance {
            temperature: f64::NAN,
            tint: 0.0,
        },
    ] {
        assert_eq!(color_matrix(Some(light)), color_matrix(None));
    }
}

#[test]
fn sources_in_different_light_give_their_mean() {
    let dir = tempfile::tempdir().unwrap();
    let save = |name: &str, bytes: Vec<u8>| {
        let path = dir.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        path.to_string_lossy().into_owned()
    };
    let light = |temperature, tint| Some(WhiteBalance { temperature, tint });
    let warm = save("warm.dng", merged_dng("SONY", light(3000.0, 4.0)));
    let cold = save("cold.dng", merged_dng("SONY", light(6000.0, 10.0)));
    let mean = of_sources([&warm, &cold]).unwrap();
    assert!((mean.temperature - 4000.0).abs() < 5.0, "{mean:?}");
    assert!((mean.tint - 7.0).abs() < 0.1, "{mean:?}");

    let earlier = save("earlier.dng", merged_dng("SONY", None));
    let jpeg = save("photo.jpg", Vec::new());
    assert_eq!(of_sources([&warm, &earlier]), None);
    assert_eq!(of_sources([&warm, &jpeg]), None);
    assert_eq!(of_sources([]), None);
}
