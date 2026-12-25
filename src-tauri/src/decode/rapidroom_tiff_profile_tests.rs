use crate::decode::image_loader::load_image_with_orientation;
use image::DynamicImage;
use moxcms::ColorProfile;
use std::io::Cursor;
use tiff::encoder::{TiffEncoder, colortype};
use tiff::tags::Tag;

/// Large enough that the `image` decoder reads the small profile itself.
const SIDE: usize = 256;

fn tiff_with_profile<C: colortype::ColorType>(pixel: &[C::Inner], icc: &[u8]) -> Vec<u8>
where
    C::Inner: Copy,
    [C::Inner]: tiff::encoder::TiffValue,
{
    let data: Vec<C::Inner> = pixel
        .iter()
        .copied()
        .cycle()
        .take(SIDE * SIDE * pixel.len())
        .collect();
    let mut bytes = Cursor::new(Vec::new());
    let mut encoder = TiffEncoder::new(&mut bytes).unwrap();
    let mut image = encoder.new_image::<C>(SIDE as u32, SIDE as u32).unwrap();
    if !icc.is_empty() {
        image.encoder().write_tag(Tag::IccProfile, icc).unwrap();
    }
    image.write_data(&data).unwrap();
    bytes.into_inner()
}

fn loaded(bytes: &[u8]) -> DynamicImage {
    load_image_with_orientation(bytes, None).unwrap().0
}

/// A wide-gamut profile, and the same one filled up to the size of a printer or camera profile.
fn profiles() -> (Vec<u8>, Vec<u8>) {
    let small = ColorProfile::new_pro_photo_rgb().encode().unwrap();
    let mut large = small.clone();
    large.resize(600_000, 0);
    large[..4].copy_from_slice(&600_000u32.to_be_bytes());
    (small, large)
}

fn assert_large_profile_applies<C: colortype::ColorType>(pixel: &[C::Inner])
where
    C::Inner: Copy,
    [C::Inner]: tiff::encoder::TiffValue,
{
    let (small, large) = profiles();
    let expected = loaded(&tiff_with_profile::<C>(pixel, &small));
    assert_ne!(expected, loaded(&tiff_with_profile::<C>(pixel, &[])));
    assert_eq!(loaded(&tiff_with_profile::<C>(pixel, &large)), expected);
}

fn assert_large_profile_is_left_out<C: colortype::ColorType>(pixel: &[C::Inner])
where
    C::Inner: Copy,
    [C::Inner]: tiff::encoder::TiffValue,
{
    let (_, large) = profiles();
    assert_eq!(
        loaded(&tiff_with_profile::<C>(pixel, &large)),
        loaded(&tiff_with_profile::<C>(pixel, &[]))
    );
}

#[test]
fn a_profile_larger_than_the_pixels_is_applied_like_a_small_one() {
    assert_large_profile_applies::<colortype::RGB8>(&[200, 60, 40]);
    assert_large_profile_applies::<colortype::RGB16>(&[51_000, 15_000, 10_000]);
}

#[test]
fn a_large_profile_that_does_not_fit_the_pixels_does_not_change_the_file() {
    assert_large_profile_is_left_out::<colortype::Gray8>(&[90]);
    assert_large_profile_is_left_out::<colortype::Gray16>(&[23_000]);
    assert_large_profile_is_left_out::<colortype::CMYK8>(&[10, 200, 220, 5]);
    let pixel = [200, 60, 40];
    let damaged = loaded(&tiff_with_profile::<colortype::RGB8>(
        &pixel,
        &vec![7; 600_000],
    ));
    assert_eq!(
        damaged,
        loaded(&tiff_with_profile::<colortype::RGB8>(&pixel, &[]))
    );
}
