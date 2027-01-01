use super::*;
use crate::app::test_support::{assert_bits_eq, sample_values};
use image::{ImageBuffer, Luma, Rgb, Rgba};

const W: u32 = 41;
const H: u32 = 19;

fn rgba32f_image() -> DynamicImage {
    let values = sample_values((W * H * 4) as usize);
    DynamicImage::ImageRgba32F(ImageBuffer::from_raw(W, H, values).unwrap())
}

#[test]
fn to_rgb32f_parallel_matches_image_crate_for_rgba_f32() {
    let image = rgba32f_image();
    assert_bits_eq(
        image.to_rgb32f().as_raw(),
        into_rgb32f_parallel(image).as_raw(),
    );
}

#[test]
fn to_rgb32f_parallel_matches_image_crate_for_other_formats() {
    let images = [
        DynamicImage::ImageRgb8(ImageBuffer::from_fn(W, H, |x, y| {
            Rgb([(x * 7) as u8, (y * 11) as u8, (x + y) as u8])
        })),
        DynamicImage::ImageRgba16(ImageBuffer::from_fn(W, H, |x, y| {
            Rgba([(x * 997) as u16, (y * 1553) as u16, 40000, (x * y) as u16])
        })),
        DynamicImage::ImageLuma8(ImageBuffer::from_fn(W, H, |x, y| Luma([(x ^ y) as u8]))),
    ];
    for image in images {
        assert_bits_eq(
            image.to_rgb32f().as_raw(),
            into_rgb32f_parallel(image).as_raw(),
        );
    }
}

#[test]
fn the_raw_curve_of_thumbnails_is_the_one_of_the_editor() {
    let scene: Vec<f32> = (0..=3000).map(|i| (i as f32 / 2500.0).powi(3)).collect();
    let mut image = DynamicImage::ImageRgb32F(
        Rgb32FImage::from_raw(
            scene.len() as u32 / 3,
            1,
            scene[..scene.len() / 3 * 3].to_vec(),
        )
        .unwrap(),
    );
    apply_cpu_basic_raw_curve(&mut image);
    for (shown, scene) in image.to_rgb32f().iter().zip(&scene) {
        let editor = TransferCurve::SRGB.encode(basic_raw_display(*scene));
        assert!(
            (shown - editor).abs() < 2e-4,
            "{scene}: {shown} instead of {editor}"
        );
    }

    let mut outside =
        DynamicImage::ImageRgb32F(Rgb32FImage::from_pixel(1, 1, Rgb([-0.1, 7.0, 0.0])));
    apply_cpu_basic_raw_curve(&mut outside);
    for (shown, expected) in outside.to_rgb32f().iter().zip([0.0, 1.0, 0.0]) {
        assert!((shown - expected).abs() < 1e-6, "{shown}");
    }
}
