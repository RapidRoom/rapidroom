use super::*;
use crate::adjustments::develop_defaults::{
    DevelopDefaultsSettings, with_factory_settings, with_preset_settings,
};
use crate::decode::as_shot::as_shot;
use crate::render::adjustment_utils::default_adjustments;
use crate::render::color_space::{compression_uniform, srgb_decode, srgb_encode};
use crate::render::options::RenderOptions;
use crate::render::rapidroom_camera_hue::tests::{definition, dispatch};
use crate::render::uniforms::get_all_adjustments_from_json;
use serde_json::json;

const RAW: &str = "/photos/a.ARW";
const JPEG: &str = "/photos/a.jpg";

/// Lamp-lit paper of a red lantern, linear in the working space.
const LANTERN: [f32; 3] = [0.62, 0.045, 0.012];

fn shown(version: u64, linear: [f32; 3]) -> [f32; 3] {
    let edit = json!({ "exposure": 0.1, "colorFitVersion": version });
    srgb_output(&edit, true)
        .apply_srgb_encoded(linear.map(srgb_encode))
        .map(srgb_decode)
}

#[test]
fn an_edit_without_the_mark_is_shown_as_before() {
    let old = OutputTransform::srgb(true);
    for edit in [
        json!({}),
        json!({ "exposure": 1.0 }),
        json!({ "baselineExposure": true, "exposure": 1.0 }),
        json!({ "exposure": 1.0, "colorFitVersion": 0 }),
        json!({ "exposure": 1.0, "colorFitVersion": null }),
    ] {
        assert_eq!(compression_start(&edit, true), Some(0.8), "{edit}");
        let output = srgb_output(&edit, true);
        assert_eq!(
            compression_uniform(&output.compression).map(f32::to_bits),
            compression_uniform(&old.compression).map(f32::to_bits)
        );
        for color in [LANTERN, [0.1, 0.4, 0.02], [0.02, 0.05, 0.7]] {
            assert_eq!(
                output.apply_srgb_encoded(color).map(f32::to_bits),
                old.apply_srgb_encoded(color).map(f32::to_bits)
            );
        }
    }
}

#[test]
fn only_raws_without_edits_get_the_new_way() {
    assert_eq!(compression_start(&Value::Null, true), Some(TRUE_HUE_START));
    let started = json!({ "baselineExposure": true, "cameraExposureCompensation": true });
    assert_eq!(compression_start(&started, true), Some(TRUE_HUE_START));
    assert_eq!(compression_start(&Value::Null, false), None);
    let test = || {
        assert_eq!(default_adjustments(Path::new(RAW))[COLOR_FIT_KEY], 1);
        assert!(
            default_adjustments(Path::new(JPEG))
                .get(COLOR_FIT_KEY)
                .is_none()
        );
    };
    test();
    with_factory_settings(test);
}

#[test]
fn the_renderer_reads_the_mark() {
    let start = |edit: Value, is_raw| {
        get_all_adjustments_from_json(&edit, is_raw, as_shot(RAW), RenderOptions::default())
            .global
            .gamut_compression
    };
    assert_eq!(start(json!({ "exposure": 1.0 }), true)[3], 0.8);
    let new = start(json!({ "exposure": 1.0, "colorFitVersion": 1 }), true);
    assert_eq!(new[3], TRUE_HUE_START);
    assert!(new[..3].iter().all(|scale| *scale > 0.0));
    let jpeg = start(json!({ "exposure": 1.0, "colorFitVersion": 1 }), false);
    assert_eq!(jpeg[..3], [0.0; 3]);
}

#[test]
fn a_glowing_red_keeps_its_hue() {
    let [_, green, blue] = shown(0, LANTERN);
    assert!(blue > green, "pink before: {green} {blue}");
    let [red, green, blue] = shown(1, LANTERN);
    assert!(green > 0.0 && blue > 0.0, "no channel is cut to zero");
    assert!(
        green.max(blue) < 0.03 * red,
        "red now: {red} {green} {blue}"
    );
}

#[test]
fn gradation_of_a_glowing_red_stays() {
    let mut last = [-1.0; 3];
    for step in 0..=20 {
        let mut color = LANTERN;
        color[1] += step as f32 * 0.002;
        let now = shown(1, color);
        assert!(now[1] > last[1], "step {step}: {now:?} after {last:?}");
        last = now;
    }
}

#[test]
fn colours_that_fit_easily_do_not_change() {
    for color in [
        [0.2, 0.2, 0.2],
        [0.5, 0.35, 0.25],
        [0.2, 0.26, 0.36],
        [0.2, 0.3, 0.12],
    ] {
        assert_eq!(shown(0, color), shown(1, color));
    }
}

/// Taking an older photo's saved defaults as "no edits" would drop them and change its picture.
#[test]
fn defaults_saved_by_an_older_version_keep_their_picture() {
    with_factory_settings(|| {
        let raw = Path::new(RAW);
        let mut saved = default_adjustments(raw);
        assert!(is_default_adjustments(&saved, raw));
        saved.as_object_mut().unwrap().remove(COLOR_FIT_KEY);
        assert!(!is_default_adjustments(&saved, raw));
        assert!(has_only_defaults(&saved, raw));
        assert_eq!(color_fit_version(&saved), 0);
        assert!(!crate::metadata::sidecar::is_image_edited(
            &saved, raw, true, None
        ));
        assert!(!has_only_defaults(&json!({ "exposure": 1.0 }), raw));
    });
}

#[test]
fn a_picture_made_from_a_photo_takes_its_mark() {
    let mut target = default_adjustments(Path::new(RAW));
    copy_color_fit(&json!({ "exposure": 1.0 }), &mut target);
    assert!(target.get(COLOR_FIT_KEY).is_none());
    copy_color_fit(
        &json!({ "exposure": 1.0, "colorFitVersion": 1 }),
        &mut target,
    );
    assert_eq!(target[COLOR_FIT_KEY], 1);
    let mut from_unedited = json!({});
    copy_color_fit(&Value::Null, &mut from_unedited);
    assert_eq!(from_unedited[COLOR_FIT_KEY], 1);
}

#[test]
#[ignore = "requires a GPU adapter; run explicitly during rendering validation"]
fn the_shader_shows_the_same_colours() {
    let source = concat!(
        include_str!("../shaders/color.wgsl"),
        include_str!("../shaders/shader.wgsl")
    );
    let mut cases = Vec::new();
    for red in [0.0, 0.05, 0.3, 0.8, 1.0] {
        for green in [0.0, 0.02, 0.3, 1.0] {
            for blue in [0.0, 0.01, 0.4, 1.0] {
                cases.push([red, green, blue, 1.0]);
            }
        }
    }
    for version in [0, 1] {
        let edit = json!({ "exposure": 0.1, "colorFitVersion": version });
        let output = srgb_output(&edit, true);
        let list = |values: &[f32]| {
            let values: Vec<String> = values.iter().map(|v| format!("{v:?}")).collect();
            values.join(", ")
        };
        let mut shader = format!(
            r#"
const GAMUT_COMPRESSION_POWER: f32 = 1.2;
struct Global {{ gamut_compression: vec4<f32>, output_transfer: vec4<f32>, output_matrix: mat3x3<f32>, hdr_headroom: f32, }}
struct Adjustments {{ global: Global, }}
var<private> adjustments: Adjustments;
@group(0) @binding(0) var<storage, read> cases: array<vec4<f32>>;
@group(0) @binding(1) var<storage, read_write> outputs: array<vec4<f32>>;
@compute @workgroup_size(1) fn main(@builtin(global_invocation_id) id: vec3<u32>) {{
    adjustments.global = Global(vec4<f32>({}), vec4<f32>({}), mat3x3<f32>({}), 1.0);
    outputs[id.x] = vec4<f32>(output_transform(cases[id.x].rgb), 1.0);
}}
"#,
            list(&compression_uniform(&output.compression)),
            list(&output.curve.uniform()),
            list(&output.matrix.to_cols_array()),
        );
        for name in [
            "srgb_to_linear",
            "compress_gamut_distance",
            "fit_gamut",
            "output_transform",
        ] {
            shader.push_str(&definition(source, "fn", &format!("{name}(")));
        }
        for (case, gpu) in cases.iter().zip(dispatch(shader, &cases)) {
            let cpu = output.apply_srgb_encoded([case[0], case[1], case[2]]);
            for channel in 0..3 {
                assert!(
                    (cpu[channel] - gpu[channel]).abs() < 0.002,
                    "version {version}, {case:?}: {cpu:?} and {gpu:?}"
                );
            }
        }
    }
}

fn with_settings(settings: DevelopDefaultsSettings, test: impl FnOnce(&Path)) {
    with_preset_settings(&settings, &json!({}), || test(Path::new(RAW)));
}

/// Every default written out, as the editor saves it.
fn all_defaults(raw: &Path) -> Value {
    let mut all = crate::render::adjustment_utils::neutral_adjustments();
    for (key, value) in default_adjustments(raw).as_object().unwrap() {
        all[key] = value.clone();
    }
    all
}

#[test]
fn the_mark_alone_is_no_edit() {
    let is_edited =
        |edit: &Value, raw: &Path| crate::metadata::sidecar::is_image_edited(edit, raw, true, None);
    let without_match = DevelopDefaultsSettings {
        camera_match: false,
        preset_id: Some("test".into()),
        ..Default::default()
    };
    with_settings(without_match, |raw| {
        let mut saved = all_defaults(raw);
        assert!(!is_edited(&saved, raw));
        saved["exposure"] = json!(0.5);
        assert!(is_edited(&saved, raw));
    });
    let with_lens = DevelopDefaultsSettings {
        auto_lens_correction: true,
        preset_id: Some("test".into()),
        ..Default::default()
    };
    with_settings(with_lens, |raw| {
        let mut saved = all_defaults(raw);
        saved["lensMaker"] = json!("Sony");
        saved["lensModel"] = json!("FE 24-105mm F4 G OSS");
        saved["lensDistortionParams"] = json!({ "k1": 0.01, "k2": 0.0, "k3": 0.0, "model": 1 });
        assert!(!is_edited(&saved, raw));
    });
}

/// A Library Reset of 2.10 saved these. The thumbnail takes them as "no edits", so must the editor.
#[test]
fn saved_start_values_open_like_their_thumbnail() {
    let settings = DevelopDefaultsSettings {
        camera_match: false,
        preset_id: Some("test".into()),
        ..Default::default()
    };
    with_settings(settings, |raw| {
        let saved = json!({ "baselineExposure": true, "cameraExposureCompensation": true });
        assert_eq!(color_fit_version(&saved), 1);
        let mut metadata = crate::metadata::sidecar::ImageMetadata {
            adjustments: saved,
            ..Default::default()
        };
        crate::library::sidecars::apply_raw_defaults_and_resolve_auto_lens(
            &mut metadata,
            raw,
            Path::new("/photos/a.ARW.rrdata"),
            &Default::default(),
            None,
        );
        assert_eq!(metadata.adjustments[COLOR_FIT_KEY], 1);
    });
}
