use super::*;
use serde_json::json;

fn edited(visibility: Option<serde_json::Value>) -> serde_json::Value {
    let mut adj = json!({
        "saturation": 20,
        "colorGrading": {
            "shadows": { "hue": 200, "saturation": 40, "luminance": 0 },
            "midtones": { "hue": 30, "saturation": 10, "luminance": 5 },
            "highlights": { "hue": 60, "saturation": 25, "luminance": 0 },
            "global": { "hue": 0, "saturation": 0, "luminance": 0 },
            "blending": 70,
            "balance": 15
        },
        "hsl": { "reds": { "hue": 10, "saturation": -20, "luminance": 5 } }
    });
    if let Some(v) = visibility {
        adj["sectionVisibility"] = v;
    }
    adj
}

fn global(adj: &serde_json::Value) -> GlobalAdjustments {
    get_global_adjustments_from_json(
        adj,
        true,
        [0.0; 3],
        BaseLook {
            agx: false,
            exposure: 0.0,
            camera_match: None,
            camera_amount: 1.0,
        },
        RenderOptions::default(),
        1.0,
    )
}

fn mask(adj: &serde_json::Value) -> MaskAdjustments {
    get_mask_adjustments_from_json(adj, WhiteBalance::reference(), true)
}

#[test]
fn saved_long_curve_keeps_white_point_in_global_and_mask_uniforms() {
    let points: Vec<_> = (0..20)
        .map(|i| json!({ "x": i * 255 / 19, "y": i * 255 / 19 }))
        .collect();
    let adj = json!({ "curves": { "luma": points } });
    let global = global(&adj);
    let mask = mask(&adj);
    for (points, count) in [
        (global.luma_curve, global.luma_curve_count),
        (mask.luma_curve, mask.luma_curve_count),
    ] {
        assert_eq!(count, 16);
        assert_eq!((points[0].x, points[0].y), (0.0, 0.0));
        assert_eq!((points[15].x, points[15].y), (255.0, 255.0));
    }
}

fn has_grade_tint(g: &ColorGradeSettings) -> bool {
    g.tint_a != 0.0 || g.tint_b != 0.0
}

fn has_grading(a: &GlobalAdjustments) -> bool {
    has_grade_tint(&a.color_grading_shadows) && a.color_grading_balance != 0.0
}

fn has_mixer(a: &GlobalAdjustments) -> bool {
    a.hsl[0].hue != 0.0
}

#[test]
fn absent_tool_keys_render_like_all_visible() {
    let all_on = global(&edited(Some(json!({
        "basic": true, "curves": true, "color": true,
        "colorGrading": true, "colorMixer": true, "details": true, "effects": true
    }))));
    for vis in [None, Some(json!({})), Some(json!({ "color": true }))] {
        let a = global(&edited(vis));
        assert_eq!(bytemuck::bytes_of(&a), bytemuck::bytes_of(&all_on));
    }
    assert!(has_grading(&all_on) && has_mixer(&all_on));
}

#[test]
fn tools_toggle_independently() {
    let no_grading = global(&edited(Some(json!({ "colorGrading": false }))));
    assert!(!has_grading(&no_grading) && has_mixer(&no_grading));
    assert_eq!(no_grading.color_grading_blending, 0.5);

    let no_mixer = global(&edited(Some(json!({ "colorMixer": false }))));
    assert!(has_grading(&no_mixer) && !has_mixer(&no_mixer));
    assert!(no_mixer.saturation != 0.0);
}

#[test]
fn color_panel_eye_bypasses_both_tools() {
    let a = global(&edited(Some(json!({
        "color": false, "colorGrading": true, "colorMixer": true
    }))));
    assert!(!has_grading(&a) && !has_mixer(&a));
    assert_eq!(a.saturation, 0.0);
}

#[test]
fn mask_tools_follow_the_same_rules() {
    let on = mask(&edited(None));
    let explicit = mask(&edited(Some(json!({ "color": true }))));
    assert_eq!(bytemuck::bytes_of(&on), bytemuck::bytes_of(&explicit));
    assert!(has_grade_tint(&on.color_grading_shadows) && on.hsl[0].hue != 0.0);

    let no_grading = mask(&edited(Some(json!({ "colorGrading": false }))));
    assert!(!has_grade_tint(&no_grading.color_grading_shadows) && no_grading.hsl[0].hue != 0.0);

    let no_mixer = mask(&edited(Some(json!({ "colorMixer": false }))));
    assert!(has_grade_tint(&no_mixer.color_grading_shadows) && no_mixer.hsl[0].hue == 0.0);

    let parent_off = mask(&edited(Some(json!({ "color": false }))));
    assert!(!has_grade_tint(&parent_off.color_grading_shadows) && parent_off.hsl[0].hue == 0.0);
}

#[test]
fn strong_colors_counts_only_when_set_and_shown() {
    use crate::render::gpu::pipelines::shader_features;
    let all = |adj: &serde_json::Value| {
        let shot = crate::decode::as_shot::AsShot::reference();
        get_all_adjustments_from_json(adj, true, shot, RenderOptions::default())
    };
    let set = json!({ "strongColors": -50 });
    assert_eq!(global(&set).strong_colors, -0.5);
    assert_eq!(mask(&set).strong_colors, -0.5);
    assert_eq!(
        global(&json!({ "strongColors": -50, "monochromeEnabled": true })).strong_colors,
        0.0
    );
    let hidden = json!({ "strongColors": -50, "activeTools": { "colorPresence": false } });
    assert_eq!(global(&hidden).strong_colors, 0.0);

    // An edit without the slider renders with the shader it had before.
    let unused = shader_features(&all(&json!({ "saturation": 20 })));
    let at_zero = all(&json!({ "saturation": 20, "strongColors": 0 }));
    assert_eq!(shader_features(&at_zero), unused);
    let used = shader_features(&all(&json!({ "saturation": 20, "strongColors": 1 })));
    assert_ne!(used, unused);
    let mut in_mask = at_zero;
    in_mask.mask_count = 1;
    let without = shader_features(&in_mask);
    in_mask.mask_adjustments[0] = mask(&set);
    assert_ne!(shader_features(&in_mask), without);
}
