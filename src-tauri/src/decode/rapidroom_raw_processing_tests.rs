
use super::*;
use crate::app::test_support::{assert_bits_eq, sample_values};

const W: u32 = 37;
const H: u32 = 23;

#[test]
fn rgb_pixels_to_rgb_matches_serial_conversion() {
    let values = sample_values((W * H * 3) as usize);
    let data: Vec<[f32; 3]> = values.as_chunks::<3>().0.to_vec();
    let expected =
        ImageBuffer::<Rgb<f32>, _>::from_fn(W, H, |x, y| Rgb(data[(y * W + x) as usize]));

    let actual = rgb_pixels_to_rgb(data, W, H).unwrap();

    assert_bits_eq(expected.as_raw(), actual.as_raw());
}

#[test]
fn pixel_conversion_rejects_mismatched_dimensions() {
    let data = vec![[0.0f32; 3]; (W * H) as usize];
    assert!(rgb_pixels_to_rgb(data, W + 1, H).is_err());
}

#[test]
fn magenta_correction_does_not_jump_across_the_green_blue_boundary() {
    for (below, above) in [(0.009, 0.011), (0.0099999, 0.0100001)] {
        let (_, green_below, _) = recover_clipped_pixel(2.8, 0.010, below);
        let (_, green_above, _) = recover_clipped_pixel(2.8, 0.010, above);
        assert!((green_above - green_below).abs() < 0.005);
    }
}

#[test]
fn recovery_preserves_dark_pixels_and_strong_magenta_highlights() {
    assert_eq!(recover_clipped_pixel(0.4, 0.1, 0.3), (0.4, 0.1, 0.3));
    let (red, green, blue) = recover_clipped_pixel(2.22, 0.82, 1.57);
    assert!((red - 2.22).abs() < 1e-6);
    assert!((green - 2.104).abs() < 0.001);
    assert!((blue - 2.091).abs() < 0.001);
}

#[test]
fn raw_dimensions_of_corrupt_input_is_none() {
    let mut tiff_header = b"II*\0".to_vec();
    tiff_header.extend_from_slice(&8u32.to_le_bytes());
    tiff_header.extend_from_slice(&u16::MAX.to_le_bytes());
    let cases: [&[u8]; 4] = [b"", b"II*\0", b"not a raw file", &tiff_header];
    for case in cases {
        assert_eq!(get_raw_dimensions(case), None);
        assert_eq!(raw_dimensions(case), None);
    }
}
