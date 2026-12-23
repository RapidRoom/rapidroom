use super::*;

fn noisy_image(w: u32, h: u32) -> Rgb32FImage {
    let mut img = Rgb32FImage::new(w, h);
    for y in 0..h {
        for x in 0..w {
            let hash = x
                .wrapping_mul(374_761_393)
                .wrapping_add(y.wrapping_mul(668_265_263))
                .rotate_left(13);
            let delta = ((hash % 1001) as f32 / 1000.0 - 0.5) * 0.5;
            let v = (0.5 + delta).clamp(0.0, 1.0);
            img.put_pixel(x, y, Rgb([v, v, v]));
        }
    }
    img
}

#[test]
fn reference_positions_cover_final_patch_and_guard_small_sides() {
    assert!(reference_positions(0).is_empty());
    assert!(reference_positions(7).is_empty());
    assert_eq!(reference_positions(8), vec![0]);
    assert_eq!(reference_positions(9), vec![0, 1]);
    assert_eq!(reference_positions(14), vec![0, 6]);
    assert_eq!(reference_positions(30), vec![0, 6, 12, 18, 22]);
    assert_eq!(reference_positions(38), vec![0, 6, 12, 18, 24, 30]);
    assert_eq!(reference_positions(40), vec![0, 6, 12, 18, 24, 30, 32]);
}

#[test]
fn denoise_filters_right_and_bottom_edges_and_small_images() {
    let noisy = noisy_image(40, 30);
    let params = Bm3dParams::from_intensity(0.8);
    let tables = DctTables::new();
    let rgb = split_channels(&noisy);
    let (y, cb, cr) = rgb_to_ycbcr(&rgb[0], &rgb[1], &rgb[2]);
    let channels = vec![y.clone(), cb, cr];
    let counter = Arc::new(AtomicUsize::new(0));
    let progress = ProgressReporter {
        counter: &counter,
        total_work: 1,
        on_progress: &|_| true,
    };
    let filtered = bm3d_process_joint(&channels, 40, 30, &params, &tables, &progress).unwrap();
    let filtered_y = &filtered[0];

    for (px, py) in [(0, 0), (39, 0), (0, 29), (39, 29), (39, 15), (20, 29)] {
        let idx = py * 40 + px;
        assert!(
            (filtered_y[idx] - y[idx]).abs() > 1e-3,
            "perimeter pixel ({px}, {py}) was left unfiltered"
        );
    }

    // Right-edge columns (32..39) and bottom-edge rows (22..29) were previously
    // outside the reference patch grid; verify their interior pixels are filtered.
    for py in 1..29 {
        for px in 32..39 {
            let idx = py * 40 + px;
            assert!(
                (filtered_y[idx] - y[idx]).abs() > 1e-3,
                "right-edge pixel ({px}, {py}) was left unfiltered"
            );
        }
    }
    for py in 22..29 {
        for px in 1..39 {
            let idx = py * 40 + px;
            assert!(
                (filtered_y[idx] - y[idx]).abs() > 1e-3,
                "bottom-edge pixel ({px}, {py}) was left unfiltered"
            );
        }
    }

    // 8x8 is now filtered without panicking; <8px sides return without panicking.
    let small8 = noisy_image(8, 8);
    let out8 = denoise(&small8, 0.8, &|_| true).unwrap();
    assert_eq!(out8.dimensions(), (8, 8));
    let rmse = |img: &Rgb32FImage| -> f32 {
        let sum: f32 = (1..7)
            .flat_map(|py| (1..7).map(move |px| (px, py)))
            .map(|(px, py)| {
                let d = img.get_pixel(px, py)[0] - 0.5;
                d * d
            })
            .sum();
        (sum / 36.0).sqrt()
    };
    assert!(rmse(&out8) < rmse(&small8));

    let narrow = noisy_image(7, 20);
    assert_eq!(
        denoise(&narrow, 0.5, &|_| true).unwrap().dimensions(),
        (7, 20)
    );
    let short = noisy_image(20, 7);
    assert_eq!(
        denoise(&short, 0.5, &|_| true).unwrap().dimensions(),
        (20, 7)
    );
}
