
use super::*;
use image::Rgb;

#[test]
fn upscale_reused_input_restores_the_same_highlight_excess_bits() {
    for (width, height) in [(1, 1), (9, 7)] {
        let mut input = Rgb32FImage::from_fn(width, height, |x, y| {
            Rgb([x as f32 * 0.5 - 0.25, y as f32 * 0.33 + 1.0, 0.75])
        });
        let mut output = Rgb32FImage::from_pixel(width * FACTOR, height * FACTOR, Rgb([0.375; 3]));
        let mut expected = output.clone();
        let excess: Vec<_> = input.iter().map(|&v| (v - 1.0).max(0.0)).collect();
        upsample_add(&mut expected, &excess, width as usize, height as usize);
        add_highlight_excess(&mut output, &mut input);
        for (actual, expected) in output.iter().zip(expected.iter()) {
            assert_eq!(actual.to_bits(), expected.to_bits());
        }
    }
}
