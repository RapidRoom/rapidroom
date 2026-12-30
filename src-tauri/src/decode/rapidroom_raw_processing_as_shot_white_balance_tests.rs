use super::*;
use rawler::{
    cfa::CFA,
    decoders::Camera,
    pixarray::PixU16,
    rawimage::{BlackLevel, CFAConfig, WhiteLevel},
};

fn sony_metadata(cpp: usize, wb: [f32; 4]) -> RawImage {
    let mut camera = Camera::new();
    camera.make = "SONY".into();
    camera.model = "ILCE-7CR".into();
    camera.cfa = CFA::new("RGGB");
    // Pinned rawler's ILCE-7CR matrices and CC0 sample's sensor coefficients.
    camera.color_matrix.insert(
        Illuminant::A,
        vec![
            0.9185, -0.4857, 0.0505, -0.3651, 1.1061, 0.2982, -0.0161, 0.0698, 0.6769,
        ],
    );
    camera.color_matrix.insert(
        Illuminant::D65,
        vec![
            0.82, -0.2976, -0.0719, -0.4296, 1.2053, 0.2532, -0.0429, 0.1282, 0.5774,
        ],
    );
    let photometric = if cpp == 3 {
        RawPhotometricInterpretation::LinearRaw
    } else {
        RawPhotometricInterpretation::Cfa(CFAConfig::new_from_camera(&camera))
    };
    RawImage::new(
        camera,
        PixU16::new_with(vec![0; 4 * cpp], 2 * cpp, 2),
        cpp,
        wb,
        photometric,
        Some(BlackLevel::zero(1, 1, cpp)),
        Some(WhiteLevel::new(vec![16383; cpp])),
        false,
    )
}

#[test]
fn sony_reduced_rgb_does_not_invent_a_sensor_white_balance() {
    let image = sony_metadata(3, [1.0, 1.0, 1.0, f32::NAN]);
    let invented = WhiteBalance::from_dual_illuminant_camera_neutral(
        illuminant_color_matrix(&image, Illuminant::A).unwrap(),
        illuminant_color_matrix(&image, Illuminant::D65).unwrap(),
        &[1.0; 3],
    )
    .unwrap()
    .0;
    assert!(invented.tint < -150.0);
    let wb = as_shot_white_balance_from_raw(&image).unwrap_or_else(WhiteBalance::reference);
    assert_eq!(wb, WhiteBalance::reference());
    for (temperature, tint) in [(8.0, -4.0), (-5.0, 0.0)] {
        let gains =
            crate::decode::white_balance::adaptation_log_gains(wb, wb.shifted(temperature, tint));
        assert!(
            gains
                .iter()
                .all(|gain| gain.is_finite() && gain.abs() < 0.25)
        );
    }
}

#[test]
fn unity_development_gains_keep_the_daylight_matrix() {
    let d65 = |image: &RawImage| {
        let primaries = crate::decode::white_balance::camera_to_working(
            illuminant_color_matrix(image, Illuminant::D65).unwrap(),
            &camera_neutral(image),
        )
        .unwrap();
        let mut matrix = [[0.0f32; 4]; 3];
        for (channel, primary) in primaries.iter().enumerate() {
            for (row, value) in matrix.iter_mut().zip(primary) {
                row[channel] = *value;
            }
        }
        matrix
    };
    for cpp in [1, 3] {
        let image = sony_metadata(cpp, [1.0, 1.0, 1.0, f32::NAN]);
        assert_eq!(CameraToWorking::new(&image).unwrap().matrix, d65(&image));
    }
    // A real as-shot neutral still blends towards its illuminant.
    let warm = sony_metadata(1, [1.6, 1.0, 2.9, f32::NAN]);
    assert_ne!(CameraToWorking::new(&warm).unwrap().matrix, d65(&warm));
}

#[test]
fn sony_cfa_and_original_linear_sensor_coefficients_remain_available() {
    let sensor_wb = [2688.0 / 1024.0, 1.0, 1636.0 / 1024.0, f32::NAN];
    let cfa = as_shot_white_balance_from_raw(&sony_metadata(1, sensor_wb)).unwrap();
    assert!((cfa.temperature - 6021.31).abs() < 0.1);
    assert!((cfa.tint - 19.012).abs() < 0.01);
    let linear = as_shot_white_balance_from_raw(&sony_metadata(3, sensor_wb)).unwrap();
    assert_eq!(linear, cfa);
    let mut other_linear = sony_metadata(3, [1.0, 1.0, 1.0, f32::NAN]);
    other_linear.make = "Apple".into();
    assert!(as_shot_white_balance_from_raw(&other_linear).is_some());
}

/// CC0 A7CR S sample: rawler's unity gains against the levels its raw IFD lists.
#[test]
fn sony_reduced_rgb_develops_like_the_sensor_data_it_came_from() {
    // From an ILCE-7CR S raw shot at 5600 K; auto was 2814 1024 1024 1549.
    let levels = [2688.0, 1024.0, 1024.0, 1636.0];
    let correction = [0.955_223_9, 1.0, 1.056_165_3];
    let gains = [levels[0] / 1024.0, 1.0, levels[3] / 1024.0];
    let mut sensor = sony_metadata(3, [gains[0], gains[1], gains[2], f32::NAN]);
    sensor.blacklevel = BlackLevel::new(&[512_u32; 3], 1, 1, 3);
    sensor.data = RawImageData::Integer([1412, 2512, 1612].repeat(4));
    let mut balanced = sony_metadata(3, [1.0, 1.0, 1.0, f32::NAN]);
    balanced.blacklevel = sensor.blacklevel.clone();
    balanced.data = RawImageData::Integer([2985, 2512, 2176].repeat(4));

    apply_sony_white_balance(&mut balanced, levels, correction);

    assert_eq!(
        as_shot_white_balance_from_raw(&balanced),
        as_shot_white_balance_from_raw(&sensor)
    );
    let develop = |mut image: RawImage| {
        image.apply_scaling().unwrap();
        let RawImageData::Float(samples) = &image.data else {
            unreachable!()
        };
        CameraToWorking::new(&image).unwrap().pixel(&samples[..3])
    };
    for (restored, expected) in develop(balanced).into_iter().zip(develop(sensor)) {
        assert!((restored - expected).abs() < 1e-4, "{restored} {expected}");
    }
}

#[test]
fn blown_sony_reduced_rgb_stays_neutral() {
    // Set to daylight under lamps, set to lamps in daylight, and the CC0 sample.
    for (levels, correction) in [
        ([2693.0, 1024.0, 1024.0, 1638.0], [1.697, 1.0, 0.582]),
        ([1587.0, 1024.0, 1024.0, 2816.0], [0.6, 1.0, 1.7]),
        (
            [2688.0, 1024.0, 1024.0, 1636.0],
            [0.955_223_9, 1.0, 1.056_165_3],
        ),
    ] {
        let mut image = sony_metadata(3, [1.0, 1.0, 1.0, f32::NAN]);
        let balance = apply_sony_white_balance(&mut image, levels, correction);
        let camera_to_working = CameraToWorking::new(&image).unwrap();
        // Samples as the camera stores them: balanced, then clipped. 1 is white.
        let sensor = |stored: [f32; 3]| std::array::from_fn(|c| stored[c] / balance.applied[c]);
        let develop = |stored| camera_to_working.pixel(&balance.neutral_highlight(&sensor(stored)));

        let [r, g, b] = develop([1.15; 3]);
        assert!(
            (r - g).abs() < 1e-3 && (b - g).abs() < 1e-3,
            "tinted {r} {g} {b}"
        );
        // Below white nothing changes, whatever the other channels do.
        for stored in [[0.999; 3], [1.15, 0.999, 1.15], [0.2, 1.15, 1.15]] {
            let p = sensor(stored);
            assert_eq!(balance.neutral_highlight(&p), p);
        }
        // Towards a blown lamp the brightness grows evenly: no edge, no dark core.
        let mut last: Option<f32> = None;
        for step in 0..=300 {
            let light = 0.9 * 2.0_f32.powf(step as f32 / 300.0);
            let [r, g, b] = develop([light.min(1.15); 3]);
            let brightness = 0.2627 * r + 0.678 * g + 0.0593 * b;
            if let Some(last) = last {
                let stops = (brightness / last).log2();
                assert!((-1e-4..0.05).contains(&stops), "{light}: {stops}");
            }
            last = Some(brightness);
        }
    }
    let mut auto = sony_metadata(3, [1.0, 1.0, 1.0, f32::NAN]);
    let balance = apply_sony_white_balance(&mut auto, [2814.0, 1024.0, 1024.0, 1549.0], [1.0; 3]);
    let p = [1.15 / 2.748, 1.1, 1.05 / 1.513];
    assert_eq!(balance.neutral_highlight(&p), p);
}
