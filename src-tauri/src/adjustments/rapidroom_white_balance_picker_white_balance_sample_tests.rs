
use super::*;
use image::{ImageBuffer, Rgb, Rgba};

fn uv(x: f64, y: f64) -> UvPoint {
    UvPoint { x, y }
}

fn full_frame() -> Vec<UvPoint> {
    vec![uv(0.0, 0.0), uv(1.0, 0.0), uv(1.0, 1.0), uv(0.0, 1.0)]
}

#[test]
fn neutral_grey_preserves_as_shot_white_balance() {
    let img = DynamicImage::ImageRgba32F(ImageBuffer::from_pixel(4, 4, Rgba([0.3, 0.3, 0.3, 1.0])));
    let s =
        compute_white_balance_sample(&img, true, WhiteBalance::reference(), &full_frame()).unwrap();
    assert_eq!(s.count, 16);
    assert!((s.temperature as f64 - WhiteBalance::reference().temperature).abs() < 0.01);
    assert!((s.tint as f64 - WhiteBalance::reference().tint).abs() < 0.01);
}

#[test]
fn non_raw_is_linearised() {
    let img = DynamicImage::ImageRgb32F(ImageBuffer::from_pixel(4, 4, Rgb([0.5, 0.5, 0.5])));
    let s = compute_white_balance_sample(&img, false, WhiteBalance::reference(), &full_frame())
        .unwrap();
    assert!((s.r - srgb_decode(0.5)).abs() < 1e-5);
}

#[test]
fn blue_cast_gives_positive_temperature() {
    let img = DynamicImage::ImageRgba32F(ImageBuffer::from_pixel(4, 4, Rgba([0.2, 0.3, 0.4, 1.0])));
    let s =
        compute_white_balance_sample(&img, true, WhiteBalance::reference(), &full_frame()).unwrap();
    assert!(s.temperature as f64 > WhiteBalance::reference().temperature);
}

#[test]
fn sub_pixel_quad_falls_back_to_centroid() {
    let mut buf = ImageBuffer::from_pixel(4, 4, Rgba([0.1, 0.1, 0.1, 1.0]));
    buf.put_pixel(2, 1, Rgba([0.9, 0.5, 0.1, 1.0]));
    let img = DynamicImage::ImageRgba32F(buf);
    let quad = vec![uv(0.6, 0.3), uv(0.61, 0.3), uv(0.61, 0.31), uv(0.6, 0.31)];
    let s = compute_white_balance_sample(&img, true, WhiteBalance::reference(), &quad).unwrap();
    assert_eq!(s.count, 1);
    assert!((s.r - 0.9).abs() < 1e-5);
}

#[test]
fn rotated_quad_excludes_corners() {
    let mut buf = ImageBuffer::from_pixel(4, 4, Rgba([0.2, 0.2, 0.2, 1.0]));
    for (x, y) in [(0, 0), (3, 0), (0, 3), (3, 3)] {
        buf.put_pixel(x, y, Rgba([1.0, 0.0, 0.0, 1.0]));
    }
    let img = DynamicImage::ImageRgba32F(buf);
    let diamond = vec![uv(0.5, 0.0), uv(1.0, 0.5), uv(0.5, 1.0), uv(0.0, 0.5)];
    let s = compute_white_balance_sample(&img, true, WhiteBalance::reference(), &diamond).unwrap();
    assert!(s.count < 16);
    assert!((s.temperature as f64 - WhiteBalance::reference().temperature).abs() < 0.01);
}
