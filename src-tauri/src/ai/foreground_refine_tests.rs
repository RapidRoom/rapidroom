use super::*;
use image::{Rgb, RgbImage};

const SIZE: u32 = 128;
const EDGE_X: u32 = 68;

fn photo(edge_x: u32) -> DynamicImage {
    DynamicImage::ImageRgb8(RgbImage::from_fn(SIZE, SIZE, |x, _| {
        if x < edge_x {
            Rgb([200, 190, 180])
        } else {
            Rgb([30, 40, 50])
        }
    }))
}

fn row(mask: &GrayImage, y: u32) -> Vec<u8> {
    (0..SIZE).map(|x| mask.get_pixel(x, y)[0]).collect()
}

fn soft_pixels(values: &[u8]) -> usize {
    values.iter().filter(|&&v| (16..240).contains(&v)).count()
}

/// A matte as the model produces it: a soft ramp about ten pixels wide that
/// straddles the photo's edge instead of following it.
fn soft_mask() -> GrayImage {
    GrayImage::from_fn(SIZE, SIZE, |x, _| {
        Luma([match x {
            0..=61 => 255,
            62..=71 => (255.0 * (1.0 - (x - 61) as f32 / 11.0)).round() as u8,
            _ => 0,
        }])
    })
}

#[test]
fn soft_matte_edge_snaps_to_the_strong_photo_edge() {
    let before = row(&soft_mask(), SIZE / 2);
    let after = row(
        &refine_foreground_mask(&photo(EDGE_X), &soft_mask()),
        SIZE / 2,
    );

    assert!(soft_pixels(&before) >= 9);
    assert!(soft_pixels(&after) <= 2, "{after:?}");
    assert!(after[..=64].iter().all(|&v| v >= 250), "{after:?}");
    assert!(
        after[65..EDGE_X as usize].iter().all(|&v| v >= 235),
        "{after:?}"
    );
    assert!(
        after[EDGE_X as usize..].iter().all(|&v| v <= 8),
        "{after:?}"
    );
}

#[test]
fn flat_areas_keep_the_matte_unchanged() {
    let flat = DynamicImage::ImageRgb8(RgbImage::from_pixel(SIZE, SIZE, Rgb([120, 130, 140])));
    let step = GrayImage::from_fn(SIZE, SIZE, |x, _| Luma([if x < 64 { 255 } else { 0 }]));
    let refined = refine_foreground_mask(&flat, &step);

    for y in [16, SIZE / 2, SIZE - 16] {
        let values = row(&refined, y);
        assert!(values[..40].iter().all(|&v| v == 255), "{values:?}");
        assert!(values[88..].iter().all(|&v| v == 0), "{values:?}");
    }
}
