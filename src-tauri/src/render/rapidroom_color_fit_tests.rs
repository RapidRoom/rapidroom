use super::*;
use crate::adjustments::develop_defaults::{
    DevelopDefaultsSettings, with_factory_settings, with_preset_settings,
};
use crate::decode::as_shot::as_shot;
use crate::render::adjustment_utils::default_adjustments;
use crate::render::color_space::{
    compression_uniform, srgb_decode, srgb_encode, with_shader_prelude,
};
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
        assert_eq!(
            default_adjustments(Path::new(RAW))[COLOR_FIT_KEY],
            COLOR_FIT_VERSION
        );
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
    assert_eq!(from_unedited[COLOR_FIT_KEY], COLOR_FIT_VERSION);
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
        assert_eq!(color_fit_version(&saved), COLOR_FIT_VERSION);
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
        assert_eq!(metadata.adjustments[COLOR_FIT_KEY], COLOR_FIT_VERSION);
    });
}

fn sliders(edit: Value, is_raw: bool) -> u32 {
    get_all_adjustments_from_json(&edit, is_raw, as_shot(RAW), RenderOptions::default())
        .global
        .slider_version
}

#[test]
fn the_renderer_gives_new_sliders_to_new_raws_only() {
    for version in [0, 1, 2] {
        let edit = json!({ "contrast": 20, "colorFitVersion": version });
        assert_eq!(sliders(edit.clone(), true), version);
        assert_eq!(sliders(edit, false), 0, "a JPEG keeps its sliders");
    }
    assert_eq!(sliders(json!({ "contrast": 20 }), true), 0);
    let from_later = json!({ "contrast": 20, "colorFitVersion": 9 });
    assert_eq!(sliders(from_later, true), COLOR_FIT_VERSION as u32);
}

/// 2.11 wrote its mark when a raw was opened. Without a moved slider the picture is the same.
#[test]
fn a_raw_opened_in_2_11_without_edits_gets_the_new_sliders() {
    with_factory_settings(|| {
        let raw = Path::new(RAW);
        let mut saved = default_adjustments(raw);
        saved[COLOR_FIT_KEY] = json!(SAME_WITHOUT_EDITS);
        assert!(is_default_adjustments(&saved, raw));
    });
    let bare = json!({ "baselineExposure": true, "colorFitVersion": 1 });
    assert_eq!(color_fit_version(&bare), COLOR_FIT_VERSION);
    let edited = json!({ "baselineExposure": true, "contrast": 20, "colorFitVersion": 1 });
    assert_eq!(color_fit_version(&edited), 1);
}

/// Start values can hold a slider that acts differently now.
#[test]
fn start_values_of_2_11_with_contrast_keep_their_picture() {
    let settings = DevelopDefaultsSettings {
        preset_id: Some("test".into()),
        ..Default::default()
    };
    with_preset_settings(&settings, &json!({ "contrast": 15 }), || {
        let raw = Path::new(RAW);
        let mut saved = default_adjustments(raw);
        assert_eq!(saved["contrast"], 15);
        assert!(is_default_adjustments(&saved, raw));
        saved[COLOR_FIT_KEY] = json!(SAME_WITHOUT_EDITS);
        assert!(!is_default_adjustments(&saved, raw));
        assert!(has_only_defaults(&saved, raw));
    });
}

#[test]
fn an_import_over_an_edit_of_2_11_keeps_its_sliders() {
    let raw = Path::new(RAW);
    let after = |before: Value| {
        let mut imported = json!({ "contrast": 20 });
        mark_imported(&before, &mut imported, raw);
        color_fit_version(&imported)
    };
    assert_eq!(after(json!({ "contrast": 5, "colorFitVersion": 1 })), 1);
    assert_eq!(after(json!({ "contrast": 5 })), 0);
    assert_eq!(after(json!({ "contrast": 5, "colorFitVersion": 2 })), 2);
    assert_eq!(after(Value::Null), COLOR_FIT_VERSION);
}

/// Runs `body` with the production functions `names`, for one version of the sliders.
fn with_sliders(
    version: u32,
    (names, extra): (&[&str], &str),
    body: &str,
    cases: &[[f32; 4]],
) -> Vec<[f32; 4]> {
    let source = include_str!("../shaders/shader.wgsl");
    let mut shader = format!(
        r#"
struct Global {{ slider_version: u32, exposure: f32 }}
struct Adjustments {{ global: Global }}
var<private> adjustments: Adjustments;
@group(0) @binding(0) var<storage, read> cases: array<vec4<f32>>;
@group(0) @binding(1) var<storage, read_write> outputs: array<vec4<f32>>;
@compute @workgroup_size(1) fn main(@builtin(global_invocation_id) id: vec3<u32>) {{
    adjustments.global = Global({version}u, 0.0);
    let c = cases[id.x];
    outputs[id.x] = vec4<f32>({body});
}}
"#
    );
    for line in source.lines() {
        if line.starts_with("const ") && line.ends_with(';') && line.contains(": f32") {
            shader.push_str(line);
            shader.push('\n');
        }
    }
    shader.push_str(extra);
    for name in names {
        shader.push_str(&definition(source, "fn", &format!("{name}(")));
    }
    dispatch(with_shader_prelude(&shader), cases)
}

/// Contrast leaves the tone it turns around alone: 0.12 lighter in version 2, in encoded values.
#[test]
#[ignore = "requires a GPU adapter; run explicitly during rendering validation"]
fn contrast_turns_around_a_lighter_tone_in_new_edits() {
    let key = 0.35_f32.powf(2.2).log2();
    let cases: Vec<[f32; 4]> = (1..100)
        .map(|step| [(step as f32 / 100.0).powf(2.2), 0.5, key, 0.0])
        .collect();
    let names = ["contrast_half", "apply_contrast"];
    let body = "apply_contrast(vec3<f32>(c.x), c.y, c.z), 1.0";
    let [old, same, new] =
        [0, 1, 2].map(|version| with_sliders(version, (&names, ""), body, &cases));
    assert_eq!(
        old.iter().map(|v| v.map(f32::to_bits)).collect::<Vec<_>>(),
        same.iter().map(|v| v.map(f32::to_bits)).collect::<Vec<_>>()
    );
    let turns_at = |out: &[[f32; 4]]| {
        let brighter = cases
            .iter()
            .zip(out)
            .position(|(c, o)| o[0] > c[0] * 1.0005);
        (brighter.unwrap() + 1) as f32 / 100.0
    };
    assert!((turns_at(&old) - 0.36).abs() < 0.011, "{}", turns_at(&old));
    assert!((turns_at(&new) - 0.48).abs() < 0.011, "{}", turns_at(&new));
}

#[test]
fn moved_highlights_and_mixer_count_as_new_sliders() {
    assert!(!uses_new_sliders(
        &json!({ "exposure": 1.0, "shadows": 50 })
    ));
    assert!(uses_new_sliders(&json!({ "highlights": -20 })));
    let mixer = |hue: f64| json!({ "hsl": { "reds": { "hue": 0, "saturation": 0 }, "blues": { "hue": hue } } });
    assert!(!uses_new_sliders(&mixer(0.0)));
    assert!(uses_new_sliders(&mixer(-12.0)));
}

/// Highlights for a scene whose middle brightness is `key` stops: how far -80 pulls each level.
fn pulled(version: u32, key: f32) -> Vec<u32> {
    let names = [
        "tone_ramp",
        "tone_lift",
        "dark_scene_drop",
        "highlight_lift",
    ];
    let cases: Vec<[f32; 4]> = (0..20)
        .map(|step| [-8.0 + step as f32 * 0.5, 0.0, 0.0, 0.0])
        .collect();
    let scene = format!("fn scene_key() -> f32 {{ return {key:?}; }}\n");
    with_sliders(
        version,
        (&names, &scene),
        "vec4<f32>(highlight_lift(c.x, -0.8, dark_scene_drop()))",
        &cases,
    )
    .iter()
    .map(|v| v[0].to_bits())
    .collect()
}

#[test]
#[ignore = "requires a GPU adapter; run explicitly during rendering validation"]
fn highlights_start_lower_in_dark_scenes_of_new_edits_only() {
    let day = -2.5;
    let night = -7.0;
    assert_eq!(pulled(0, day), pulled(1, day));
    assert_eq!(pulled(1, day), pulled(1, night), "the scene never counted");
    assert_eq!(pulled(1, day), pulled(2, day), "daylight stays as it was");
    let old = pulled(1, night);
    let new = pulled(2, night);
    // Level -4.5: below the old start, three stops above this scene's middle.
    assert_eq!(f32::from_bits(old[7]), 0.0);
    assert!(f32::from_bits(new[7]) > 0.5, "{}", f32::from_bits(new[7]));
    assert_eq!(f32::from_bits(new[0]), 0.0, "the darkest tones stay");
}

/// Colours through the mixer with one band moved: hue, saturation, luminance.
fn mixed(version: u32, band: usize, moved: [f32; 3], colours: &[[f32; 4]]) -> Vec<[f32; 4]> {
    let source = include_str!("../shaders/shader.wgsl");
    let ranges = &source[source.find("struct HslRange").unwrap()..];
    let extra = format!(
        "{}{}",
        definition(source, "struct", "HslColor"),
        &ranges[..ranges.find("@group").unwrap()]
    );
    let names = [
        "rgb_to_hsv",
        "hsv_to_rgb",
        "working_to_extended_srgb",
        "extended_srgb_to_working",
        "working_to_hsv",
        "hsv_to_working",
        "get_luma",
        "get_raw_hsl_influence",
        "max_channel",
        "apply_hsl_panel",
    ];
    let bands: Vec<String> = (0..8)
        .map(|i| match i == band {
            true => format!(
                "HslColor({:?}, {:?}, {:?}, 0.0)",
                moved[0], moved[1], moved[2]
            ),
            false => "HslColor(0.0, 0.0, 0.0, 0.0)".to_string(),
        })
        .collect();
    let body = format!(
        "apply_hsl_panel(c.rgb, array<HslColor, 8>({}), vec2<i32>(0)), 1.0",
        bands.join(", ")
    );
    with_sliders(version, (&names, &extra), &body, colours)
}

/// A strong blue turned towards cyan gets darker in the old mixer, because cyan has more luminance
/// than blue at the same strength. Now it keeps its strongest channel.
#[test]
#[ignore = "requires a GPU adapter; run explicitly during rendering validation"]
fn a_turned_colour_stays_bright_in_new_edits() {
    const BLUES: usize = 5;
    let colours = [
        [0.04, 0.08, 0.6, 1.0],
        [0.1, 0.2, 0.5, 1.0],
        [0.3, 0.3, 0.3, 1.0],
        [0.5, 0.1, 0.05, 1.0],
    ];
    let towards_cyan = [-20.0, 0.0, 0.0];
    let old = mixed(1, BLUES, towards_cyan, &colours);
    let new = mixed(2, BLUES, towards_cyan, &colours);
    assert_eq!(mixed(0, BLUES, towards_cyan, &colours), old);
    let peak = |c: &[f32; 4]| c[0].max(c[1]).max(c[2]);
    let luma = |c: &[f32; 4]| {
        let [r, g, b] = crate::render::color_space::working_luma();
        c[0] * r + c[1] * g + c[2] * b
    };
    for (i, colour) in colours.iter().enumerate() {
        assert!(luma(&new[i]) > 0.999 * luma(colour), "{i}: {new:?}");
        assert!(
            luma(&new[i]) > 0.999 * luma(&old[i]),
            "{i}: {new:?} {old:?}"
        );
        assert!(peak(&new[i]) > 0.999 * peak(colour), "{i}: {new:?}");
    }
    assert!(
        peak(&old[0]) < 0.9 * peak(&colours[0]),
        "the fault: {old:?}"
    );
    assert_eq!(new[2], old[2], "grey is not touched");
    let darker = mixed(2, BLUES, [0.0, 0.0, -0.5], &colours);
    assert!(luma(&darker[0]) < 0.7 * luma(&colours[0]), "{darker:?}");
}
