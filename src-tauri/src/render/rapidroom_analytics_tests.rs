
use super::*;

/// A horizontal ramp with a hue that changes down the frame, so every scope has spread.
fn ramp(width: u32, height: u32) -> AnalyticsFrame {
    let mut data = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            let v = (x * 255 / (width - 1).max(1)) as u8;
            let t = (y * 255 / (height - 1).max(1)) as u8;
            data.extend_from_slice(&[v, t, 255 - v / 2, 255]);
        }
    }
    AnalyticsFrame {
        data: AnalyticsPixels::Owned(data),
        width,
        height,
        row_stride: width as usize * 4,
        peak: 1.0,
        space: OutputColorSpace::Srgb,
    }
}

fn mask(width: u32, height: u32, value: impl Fn(u32, u32) -> u8) -> GrayImage {
    GrayImage::from_fn(width, height, |x, y| image::Luma([value(x, y)]))
}

fn planes(w: &WaveformData) -> [&Vec<u8>; 4] {
    [&w.rgb, &w.luma, &w.parade, &w.vectorscope]
}

#[test]
fn a_full_mask_gives_the_unweighted_scopes() {
    let frame = ramp(97, 61);
    let full = mask(97, 61, |_, _| 255);
    let plain = calculate_waveform(&frame, None, None).unwrap();
    let weighted = calculate_waveform(&frame, None, Some(&full)).unwrap();
    assert_eq!(planes(&plain), planes(&weighted));

    let plain = calculate_histogram(&frame, None).unwrap();
    let weighted = calculate_histogram(&frame, Some(&full)).unwrap();
    for (a, b) in [
        (&plain.red, &weighted.red),
        (&plain.green, &weighted.green),
        (&plain.blue, &weighted.blue),
        (&plain.luma, &weighted.luma),
    ] {
        for (a, b) in a.iter().zip(b) {
            assert!((a - b).abs() < 1e-5, "{a} != {b}");
        }
    }
}

#[test]
fn an_empty_mask_gives_empty_scopes() {
    let frame = ramp(64, 32);
    let none = mask(64, 32, |_, _| 0);
    let waveform = calculate_waveform(&frame, None, Some(&none)).unwrap();
    // The vectorscope keeps its graticule; nothing else may be lit.
    for plane in [&waveform.rgb, &waveform.luma, &waveform.parade] {
        assert!(plane.iter().all(|&v| v == 0));
    }
    let graticule =
        |px: &[u8; 4]| px[3] == 0 || px[..3] == [255, 255, 255] || px[..3] == [255, 200, 150];
    assert!(
        waveform
            .vectorscope
            .as_chunks::<4>()
            .0
            .iter()
            .all(graticule)
    );
    let lit = calculate_waveform(&frame, None, None).unwrap();
    assert!(!lit.vectorscope.as_chunks::<4>().0.iter().all(graticule));

    let histogram = calculate_histogram(&frame, Some(&none)).unwrap();
    assert!(histogram.luma.iter().all(|&v| v == 0.0));
    assert!(histogram.red.iter().all(|&v| v == 0.0));
}

#[test]
fn a_left_mask_shows_only_the_left_of_a_ramp() {
    // The ramp's red rises left to right; a mask on the left quarter must leave the
    // top of the red histogram and the right of the waveform empty.
    let frame = ramp(256, 16);
    let left = mask(256, 16, |x, _| if x < 64 { 255 } else { 0 });
    let histogram = calculate_histogram(&frame, Some(&left)).unwrap();
    assert!(histogram.red[..60].iter().any(|&v| v > 0.5));
    assert!(histogram.red[80..].iter().all(|&v| v == 0.0));

    let waveform = calculate_waveform(&frame, Some("luma"), Some(&left)).unwrap();
    let lit_columns: Vec<usize> = (0..WAVEFORM_W)
        .filter(|&x| (0..WAVEFORM_H).any(|y| waveform.luma[(y * WAVEFORM_W + x) * 4 + 3] > 0))
        .collect();
    assert_eq!(lit_columns, (0..64).collect::<Vec<_>>());
}

#[test]
fn weighted_bins_keep_the_frames_mass() {
    // A fifth of a full step counts a fifth, and the normalised bins add up to the
    // frame's pixel count however small the selection.
    let mut bins = WaveformBins::new(false, true, false, false);
    bins.luma[0] = 51 * 10;
    bins.luma[1] = 255 * 10;
    bins.normalize(120, 51 * 10 + 255 * 10);
    assert_eq!(bins.luma[0], 20);
    assert_eq!(bins.luma[1], 100);

    let mut empty = WaveformBins::new(false, true, false, false);
    empty.normalize(120, 0);
    assert!(empty.luma.iter().all(|&v| v == 0));
}

#[test]
fn weights_of_another_size_are_ignored() {
    let frame = ramp(40, 20);
    let other = mask(20, 10, |_, _| 0);
    let plain = calculate_waveform(&frame, None, None).unwrap();
    let weighted = calculate_waveform(&frame, None, Some(&other)).unwrap();
    assert_eq!(planes(&plain), planes(&weighted));
}

/// Timing on a 24 MP frame: `cargo test --release --lib scope_timing -- --ignored --nocapture`.
#[test]
#[ignore]
fn scope_timing_24mp() {
    let (w, h) = (6000, 4000);
    let frame = ramp(w, h);
    let sky = mask(w, h, |_, y| {
        if y < h / 3 {
            255
        } else {
            (255 * (h - y) / h) as u8 / 4
        }
    });
    let time = |weights: Option<&GrayImage>| {
        let runs = 10;
        let start = std::time::Instant::now();
        for _ in 0..runs {
            std::hint::black_box(calculate_histogram(&frame, weights).unwrap());
            std::hint::black_box(calculate_waveform(&frame, None, weights).unwrap());
        }
        start.elapsed() / runs
    };
    time(None);
    println!("24 MP scopes, whole frame: {:?}", time(None));
    println!("24 MP scopes, weighed by a mask: {:?}", time(Some(&sky)));
}
