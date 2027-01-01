//! The profile here is made up. The expected numbers come from a separate implementation of the
//! same steps in Python, not from this code.
use super::render::{ProfileRenderer, RawLight, TABLE_SIZE, table_position};
use super::*;
use crate::decode::white_balance::{
    WhiteBalance, adaptation_log_gains, camera_to_working, rgb_to_lms,
};
use crate::render::color_space::WORKING;
use glam::Vec3;

fn table(size: [u32; 3], cell: impl Fn(f32, f32, f32) -> [f32; 3]) -> HsvTable {
    let [hue_div, sat_div, val_div] = size;
    let mut data = Vec::new();
    for v in 0..val_div {
        for h in 0..hue_div {
            for s in 0..sat_div {
                data.push(cell(h as f32, s as f32, v as f32));
            }
        }
    }
    HsvTable {
        hue_div,
        sat_div,
        val_div,
        data,
    }
}

pub(crate) fn profile() -> DcpProfile {
    DcpProfile {
        id: ProfileId([0; 32]),
        file_path: Default::default(),
        profile_name: "Made up".into(),
        unique_camera_model: "Test Camera".into(),
        copyright: None,
        embed_policy: EmbedPolicy::NoRestrictions,
        calibration_illuminant_1: Illuminant::StdA,
        calibration_illuminant_2: Some(Illuminant::D65),
        color_matrix_1: Mat3::new(0.9, -0.3, -0.1, -0.4, 1.2, 0.2, 0.0, 0.1, 0.6),
        color_matrix_2: Some(Mat3::new(0.8, -0.2, -0.1, -0.5, 1.3, 0.2, 0.0, 0.2, 0.7)),
        forward_matrix_1: Some(Mat3::new(
            0.5, 0.3, 0.1642, 0.2, 0.7, 0.1, 0.02, 0.05, 0.7549,
        )),
        forward_matrix_2: Some(Mat3::new(
            0.45, 0.35, 0.1642, 0.25, 0.7, 0.05, 0.01, 0.07, 0.7449,
        )),
        camera_calibration_1: None,
        camera_calibration_2: None,
        analog_balance: None,
        baseline_exposure_offset: Some(0.25),
        hue_sat_map: Some(DualHueSatMap {
            map_1: table([6, 3, 1], |h, s, _| {
                [4.0 * h - 10.0, 0.9 + 0.05 * s, 1.0 - 0.02 * h]
            }),
            map_2: Some(table([6, 3, 1], |h, s, _| {
                [-3.0 * h, 1.0 + 0.04 * s, 1.0 + 0.01 * h]
            })),
        }),
        look_table: Some(table([6, 3, 4], |h, s, v| {
            [
                2.0 * h - 3.0 * v,
                1.0 + 0.1 * s - 0.05 * v,
                1.0 + 0.03 * v - 0.02 * h,
            ]
        })),
        look_table_encoding: TableEncoding::Srgb,
        hue_sat_map_encoding: TableEncoding::Linear,
        tone_curve: Some(ToneCurve {
            points: vec![[0.0, 0.0], [0.1, 0.05], [0.4, 0.5], [0.7, 0.85], [1.0, 1.0]],
        }),
    }
}

fn plain_profile() -> DcpProfile {
    DcpProfile {
        forward_matrix_1: None,
        forward_matrix_2: None,
        baseline_exposure_offset: None,
        hue_sat_map: None,
        look_table: None,
        tone_curve: None,
        ..profile()
    }
}

pub(crate) const AS_SHOT: WhiteBalance = WhiteBalance {
    temperature: 5200.0,
    tint: 8.0,
};

pub(crate) fn light(chosen: WhiteBalance) -> RawLight {
    let columns = camera_to_working(
        &[0.7, -0.1, -0.1, -0.4, 1.2, 0.2, -0.05, 0.2, 0.6],
        &[0.5, 1.0, 0.6],
    )
    .unwrap();
    RawLight {
        camera_to_working: std::array::from_fn(|row| std::array::from_fn(|c| columns[c][row])),
        as_shot: AS_SHOT,
        chosen,
    }
}

/// A working colour at the as-shot white balance after the shader's `apply_white_balance`.
pub(crate) fn white_balanced(colour: [f32; 3], chosen: WhiteBalance) -> [f32; 3] {
    let gains = Vec3::from_array(adaptation_log_gains(AS_SHOT, chosen).map(f32::exp));
    let balance = rgb_to_lms().inverse() * glam::Mat3::from_diagonal(gains) * rgb_to_lms();
    let white = balance * Vec3::ONE;
    (balance * Vec3::from(colour) / WORKING.luma().as_vec3().dot(white)).to_array()
}

fn warm_light() -> RawLight {
    light(WhiteBalance {
        temperature: 3400.0,
        tint: -12.0,
    })
}

fn assert_close(actual: [f32; 3], expected: [f32; 3], tolerance: f32) {
    assert!(
        actual
            .iter()
            .zip(expected)
            .all(|(a, e)| (a - e).abs() <= tolerance),
        "{actual:?} is not {expected:?}"
    );
}

const COLOURS: [[f32; 3]; 7] = [
    [0.18, 0.18, 0.18],
    [0.4, 0.1, 0.05],
    [0.05, 0.3, 0.08],
    [0.02, 0.05, 0.5],
    [0.9, 0.7, 0.2],
    [0.004, 0.003, 0.006],
    [1.5, 0.6, 1.1],
];

#[test]
fn a_full_profile_matches_the_reference() {
    let profile = profile();
    let renderer = ProfileRenderer::new(&profile, &warm_light(), 0.0).unwrap();
    for (colour, expected) in COLOURS.into_iter().zip([
        [0.42044, 0.42408, 0.46828],
        [0.67633, 0.27387, 0.31987],
        [0.34403, 0.57752, 0.44553],
        [0.00000, 0.20121, 0.69880],
        [1.00000, 0.94977, 0.91228],
        [0.02404, 0.02043, 0.03235],
        [1.00000, 0.93680, 0.99266],
    ]) {
        assert_close(renderer.apply(colour), expected, 3e-4);
    }
}

#[test]
fn a_profile_with_matrices_only_matches_the_reference() {
    let profile = plain_profile();
    let renderer = ProfileRenderer::new(&profile, &warm_light(), 0.35).unwrap();
    for (colour, expected) in COLOURS.into_iter().zip([
        [0.69176, 0.69582, 0.77192],
        [0.89488, 0.51282, 0.34050],
        [0.46833, 0.82787, 0.60551],
        [0.26241, 0.35403, 0.97547],
        [1.00000, 0.96814, 0.83530],
        [0.04178, 0.03354, 0.07407],
        [1.00000, 0.97836, 1.00000],
    ]) {
        assert_close(renderer.apply(colour), expected, 3e-4);
    }
}

/// The profile's matrix disagrees with the raw's about this light.
#[test]
fn greys_stay_grey_at_the_as_shot_white_balance() {
    for matrices_only in [false, true] {
        let profile = DcpProfile {
            forward_matrix_1: profile().forward_matrix_1.filter(|_| !matrices_only),
            forward_matrix_2: profile().forward_matrix_2.filter(|_| !matrices_only),
            ..plain_profile()
        };
        let renderer = ProfileRenderer::new(&profile, &light(AS_SHOT), 0.0).unwrap();
        for level in [0.0, 0.01, 0.18, 0.7, 1.0] {
            let [r, g, b] = renderer.apply([level; 3]);
            assert_close([r, g, b], [g; 3], 2e-3);
        }
        assert_eq!(renderer.apply([0.0; 3]), [0.0; 3]);
        assert_close(renderer.apply([1.05; 3]), [1.0; 3], 2e-3);
    }
}

/// The profile's matrices differ from ours, so its grey is at another setting than ours.
#[test]
fn a_picked_surface_comes_out_grey() {
    let profile = profile();
    for sample in [[0.3, 0.2, 0.09], [0.16, 0.2, 0.3], [0.2, 0.19, 0.2]] {
        let picked = profile.white_balance_for(&light(AS_SHOT), sample).unwrap();
        let renderer = ProfileRenderer::new(&profile, &light(picked), 0.0).unwrap();
        let [r, g, b] = renderer.apply(white_balanced(sample, picked));
        assert_close([r, g, b], [g; 3], 4e-3);
    }
    let as_shot = profile
        .white_balance_for(&light(AS_SHOT), [0.2; 3])
        .unwrap();
    assert!((as_shot.temperature - AS_SHOT.temperature).abs() < 5.0);
}

/// Only the forward matrix is missing, so a grey is as bright as with it.
#[test]
fn a_missing_forward_matrix_does_not_change_the_brightness() {
    let without = plain_profile();
    let with = DcpProfile {
        forward_matrix_1: profile().forward_matrix_1,
        forward_matrix_2: profile().forward_matrix_2,
        ..plain_profile()
    };
    let grey = |profile: &DcpProfile| {
        ProfileRenderer::new(profile, &light(AS_SHOT), 0.0)
            .unwrap()
            .apply([0.4; 3])
    };
    assert_close(grey(&without), grey(&with), 1e-3);
    assert_close(grey(&without), [0.8623; 3], 1e-3);
}

/// 2000 K with +150 leaves the profile's blue below nothing.
#[test]
fn every_white_balance_of_the_sliders_gives_a_picture() {
    let profile = profile();
    for temperature in [2000.0, 2500.0, 3000.0, 6500.0, 50000.0] {
        for tint in [-150.0, 0.0, 50.0, 150.0] {
            let light = light(WhiteBalance { temperature, tint });
            assert!(
                ProfileRenderer::new(&profile, &light, 0.0).is_some(),
                "{temperature} K, {tint}"
            );
        }
    }
}

#[test]
fn the_default_curve_never_falls() {
    let profile = plain_profile();
    let renderer = ProfileRenderer::new(&profile, &light(AS_SHOT), 0.0).unwrap();
    let greens: Vec<f32> = (0..=2000)
        .map(|i| renderer.apply([i as f32 / 2000.0; 3])[1])
        .collect();
    assert!(greens.is_sorted());
}

/// Most of a night photo lies here. A fixed black would swallow it, above all at low exposure.
#[test]
fn deep_shadows_do_not_turn_black() {
    let profile = plain_profile();
    let render = |exposure| {
        let renderer = ProfileRenderer::new(&profile, &light(AS_SHOT), exposure).unwrap();
        renderer.apply([0.002; 3])[1]
    };
    assert!((render(0.0) - 0.0187).abs() < 5e-4, "{}", render(0.0));
    assert!((render(-2.0) - 0.0048).abs() < 2e-4, "{}", render(-2.0));
}

#[test]
fn the_baked_table_matches_the_direct_render() {
    let profile = profile();
    let renderer = ProfileRenderer::new(&profile, &warm_light(), 0.0).unwrap();
    let table = renderer.bake(TABLE_SIZE);
    assert_eq!(table.data.len(), (TABLE_SIZE as usize).pow(3) * 3);

    let levels = [0.0, 0.0007, 0.004, 0.03, 0.11, 0.35, 0.8, 1.7, 7.0];
    let (mut sum, mut worst, mut count) = (0.0, 0.0f32, 0);
    for r in levels {
        for g in levels {
            for b in levels {
                let direct = renderer.apply([r, g, b]);
                let baked = table.sample_tetrahedral([r, g, b].map(table_position));
                for (a, e) in baked.into_iter().zip(direct) {
                    sum += (a - e).abs();
                    worst = worst.max((a - e).abs());
                    count += 1;
                }
            }
        }
    }
    let mean = sum / count as f32;
    assert!(mean < 0.002 && worst < 0.04, "mean {mean}, worst {worst}");
    assert_eq!(table.sample_tetrahedral([0.0; 3]), renderer.apply([0.0; 3]));
}

#[test]
fn table_positions_cover_the_axis() {
    assert_eq!(table_position(-1.0), 0.0);
    assert_eq!(table_position(0.0), 0.0);
    assert_eq!(table_position(8.0), 1.0);
}

#[test]
fn unusable_matrices_give_no_renderer() {
    let singular = DcpProfile {
        color_matrix_1: Mat3::zeros(),
        color_matrix_2: None,
        ..plain_profile()
    };
    assert!(ProfileRenderer::new(&singular, &warm_light(), 0.0).is_none());
    let broken = RawLight {
        camera_to_working: [[0.0; 3]; 3],
        ..warm_light()
    };
    assert!(ProfileRenderer::new(&profile(), &broken, 0.0).is_none());
    let endless = DcpProfile {
        baseline_exposure_offset: Some(f32::INFINITY),
        ..profile()
    };
    assert!(ProfileRenderer::new(&endless, &warm_light(), 0.0).is_none());
}

#[test]
fn extreme_colours_stay_in_range() {
    let profile = profile();
    let renderer = ProfileRenderer::new(&profile, &warm_light(), 3.0).unwrap();
    for colour in [[-1.0, 0.5, 0.2], [1e6, 0.0, 0.0], [0.0, 0.0, 1e-9]] {
        let rendered = renderer.apply(colour);
        assert!(
            rendered.iter().all(|c| (0.0..=1.0).contains(c)),
            "{rendered:?}"
        );
    }
}

/// `apply_white_balance` in shader.wgsl. It keeps the brightness of what was grey as shot.
fn shader_white_balance(chosen: WhiteBalance, colour: Vec3, keep_brightness: bool) -> Vec3 {
    let to_lms = rgb_to_lms();
    let gains = Vec3::from_array(adaptation_log_gains(AS_SHOT, chosen).map(f32::exp));
    let shift = |c: Vec3| to_lms.inverse() * (gains * (to_lms * c));
    let luma = Vec3::new(0.2627, 0.678, 0.0593).dot(shift(Vec3::ONE));
    shift(colour) / if keep_brightness { luma } else { 1.0 }
}

/// A photo set to another light looks like the same raw had the camera measured that light.
#[test]
fn a_chosen_light_is_the_light_the_camera_could_have_measured() {
    use crate::render::color_space::chromaticity_to_xyz;
    const CAMERA: [f32; 9] = [0.7, -0.1, -0.1, -0.4, 1.2, 0.2, -0.05, 0.2, 0.6];
    const AS_SHOT_NEUTRAL: [f64; 3] = [0.5, 1.0, 0.6];
    let warm = glam::DMat3::from_cols_array(&[0.9, -0.3, -0.1, -0.4, 1.2, 0.2, 0.0, 0.1, 0.6]);
    let cold = glam::DMat3::from_cols_array(&[0.8, -0.2, -0.1, -0.5, 1.3, 0.2, 0.0, 0.2, 0.7]);
    let response = |light: WhiteBalance| {
        let share = ((1.0 / light.temperature - 1.0 / 6504.0) / (1.0 / 2856.0 - 1.0 / 6504.0))
            .clamp(0.0, 1.0);
        let matrix = (warm * share + cold * (1.0 - share)).transpose();
        let at = |tint| matrix * chromaticity_to_xyz(WhiteBalance { tint, ..light }.to_xy().into());
        at(light.tint).max(at(0.0) * 0.25)
    };
    let columns = camera_to_working(&CAMERA, &AS_SHOT_NEUTRAL.map(|c| c as f32)).unwrap();
    let working = glam::Mat3::from_cols_array_2d(&[columns[0], columns[1], columns[2]]);
    let profile = profile();
    let mut missed = 0.0_f32;
    for (temperature, tint) in [
        (5200.0, 8.0),
        (3600.0, 0.0),
        (2800.0, 0.0),
        (2800.0, 50.0),
        (2000.0, 0.0),
        (2000.0, 50.0),
        (4500.0, 150.0),
        (6500.0, -150.0),
        (20000.0, -50.0),
    ] {
        let chosen = WhiteBalance { temperature, tint };
        let neutral =
            glam::DVec3::from_array(AS_SHOT_NEUTRAL) * response(chosen) / response(AS_SHOT);
        // Any matrix does that turns this light's neutral into white.
        let measured = glam::Mat3::from_diagonal((neutral.max_element() / neutral).as_vec3());
        let measured_light = RawLight {
            camera_to_working: measured.transpose().to_cols_array_2d(),
            as_shot: chosen,
            chosen,
        };
        let set = ProfileRenderer::new(&profile, &light(chosen), 0.0).unwrap();
        let shot = ProfileRenderer::new(&profile, &measured_light, 0.0).unwrap();
        for camera in [
            [0.09, 0.18, 0.11],
            [0.2, 0.15, 0.05],
            [0.05, 0.2, 0.2],
            [0.01, 0.02, 0.012],
        ] {
            let camera = Vec3::from_array(camera);
            let as_shot = working * camera;
            let expected = shot.apply((measured * camera).to_array());
            let shown = |keep| {
                let balanced = shader_white_balance(chosen, as_shot, keep);
                set.apply(balanced.to_array())
            };
            let actual = shown(true);
            assert!(
                (0..3).all(|i| (actual[i] - expected[i]).abs() < 2e-3),
                "{temperature} K, {tint}: {actual:?} instead of {expected:?}"
            );
            let wrong = shown(false);
            missed = (0..3).fold(missed, |m, i| m.max((wrong[i] - expected[i]).abs()));
        }
    }
    // The check itself can tell the two apart.
    assert!(missed > 0.05, "{missed}");
}
