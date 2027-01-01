use super::*;
use image::Luma;

#[test]
fn a_smaller_mask_snaps_to_an_object_darker_than_its_background() {
    let is_inside = |x: u32, scale: u32| (100..300).contains(&(x * scale));
    for (inside, outside) in [(40, 220), (220, 40)] {
        let guide = GrayImage::from_fn(400, 400, |x, _| {
            Luma([if is_inside(x, 1) { inside } else { outside }])
        });
        let mask = GrayImage::from_fn(200, 200, |x, _| Luma([is_inside(x, 2) as u8 * 255]));
        let snapped = fast_guided_filter(&guide, &mask, 8, 1e-4);
        let row: Vec<u8> = [96, 102, 200, 297, 303]
            .map(|x| snapped.get_pixel(x, 200)[0])
            .to_vec();
        assert!(row[0] < 15 && row[4] < 15, "{inside}: {row:?}");
        assert!(row[1..4].iter().all(|v| *v > 240), "{inside}: {row:?}");
    }
}
