use super::*;
use image::{Luma, Rgb, Rgb32FImage};

/// The stroke ends in the corner of the photo. Of its pixels the search takes one in six and the guard
/// one in seven, and only the guard gets one of the last column. Moved one pixel to the right, that one
/// is outside the photo.
#[test]
fn a_spot_in_the_corner_finds_its_source_inside_the_photo() {
    let (width, height) = (600u32, 1600u32);
    let (spot_width, spot_height) = (24, 425);
    let photo = Rgb32FImage::from_fn(width, height, |x, _| Rgb([x as f32 / width as f32; 3]));
    let mask = GrayImage::from_fn(width, height, |x, y| {
        Luma([255 * (x >= width - spot_width && y >= height - spot_height) as u8])
    });
    let bounds = (
        (width - spot_width) as usize,
        width as usize - 1,
        (height - spot_height) as usize,
        height as usize - 1,
    );
    let (dx, dy) = find_source_offset(
        &SearchImage::new(
            Arc::new(DynamicImage::ImageRgb32F(photo)),
            (width, height),
            false,
        ),
        &mask,
        bounds,
        (0, 0, width as i64, height as i64),
        true,
        0,
    )
    .expect("there is room above the spot");
    assert!(
        dx <= 0,
        "the source is {dx} px to the right of the photo's edge"
    );
    assert!(dy < 0);
}
