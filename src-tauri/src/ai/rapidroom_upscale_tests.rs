use super::*;
use image::Rgb;

#[test]
fn upscale_reused_input_restores_the_same_residual_bits() {
    for (width, height) in [(1, 1), (9, 7)] {
        let mut input = Rgb32FImage::from_fn(width, height, |x, y| {
            Rgb([x as f32 * 0.5 - 0.25, y as f32 * 0.33 + 1.0, 0.75])
        });
        let mut output = Rgb32FImage::from_fn(width * FACTOR, height * FACTOR, |x, y| {
            Rgb([0.375 + x as f32 * 0.01, 0.5 - y as f32 * 0.02, 0.125])
        });
        let mut expected = output.clone();
        // Upstream 53c62783d's allocation pattern.
        let mut residual = shake_reduction::halve(&expected);
        residual
            .par_iter_mut()
            .zip(input.as_raw().par_iter())
            .for_each(|(v, &s)| *v = s - *v);
        upsample_add(&mut expected, &residual, width as usize, height as usize);
        restore_input_residual(&mut output, &mut input);
        for (actual, expected) in output.iter().zip(expected.iter()) {
            assert_eq!(actual.to_bits(), expected.to_bits());
        }
    }
}
