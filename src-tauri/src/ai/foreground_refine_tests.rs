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
fn pixels_the_model_is_sure_about_are_never_moved() {
    let step = GrayImage::from_fn(SIZE, SIZE, |x, _| Luma([if x < 64 { 255 } else { 0 }]));
    let flat = DynamicImage::ImageRgb8(RgbImage::from_pixel(SIZE, SIZE, Rgb([120, 130, 140])));

    // A flat photo has no edge to snap to, and a photo edge four pixels from the
    // matte's edge must not drag it either.
    for image in [flat, photo(EDGE_X)] {
        assert_eq!(refine_foreground_mask(&image, &step), step);
    }
}
