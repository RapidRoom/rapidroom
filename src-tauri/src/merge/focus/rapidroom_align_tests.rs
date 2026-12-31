use super::*;

/// Runs `work` with several thread counts, repeatedly: how rayon splits the items depends on both.
fn results(work: impl Fn() -> String + Sync) -> std::collections::BTreeSet<String> {
    [1, 2, 3, 8]
        .into_iter()
        .flat_map(|threads| {
            let pool = rayon::ThreadPoolBuilder::new()
                .num_threads(threads)
                .build()
                .unwrap();
            (0..8).map(|_| pool.install(&work)).collect::<Vec<_>>()
        })
        .collect()
}

fn texture(width: usize, height: usize, shift: f32) -> Raster {
    let data = (0..width * height)
        .map(|i| {
            let (x, y) = ((i % width) as f32 + shift, (i / width) as f32);
            0.5 + 0.2 * (0.071 * x + 0.013 * y).sin() + 0.15 * (0.037 * y - 0.021 * x).cos()
        })
        .collect();
    Raster::from_data(width, height, 1, data)
}

#[test]
fn a_sum_does_not_depend_on_the_threads() {
    let values: Vec<f32> = (0..100_000)
        .map(|i| ((i * 7919 % 100_003) as f32 * 1e-3).exp2().fract() + i as f32)
        .collect();
    let sums = results(|| {
        let sum = fold_in_order(
            &values,
            || 0f64,
            |sum, &v| sum + (v as f64).sqrt(),
            |a, b| a + b,
        );
        format!("{:x}", sum.to_bits())
    });
    assert_eq!(sums.len(), 1, "{sums:?}");
    let nothing = fold_in_order(&[], || 0f64, |sum, &v: &f64| sum + v, |a, b| a + b);
    assert_eq!(nothing, 0.0);
}

#[test]
fn an_alignment_does_not_depend_on_the_threads() {
    let pyramid = build_pyramid(&texture(640, 480, 0.0), &texture(640, 480, 2.3));
    let poses = results(|| {
        let pose = solve(&pyramid, LensWarp::identity(640, 480));
        assert!(pose.quality > 0.9, "{}", pose.quality);
        format!("{:?} {}", pose.warp, pose.quality)
    });
    assert_eq!(poses.len(), 1, "{poses:?}");
}
