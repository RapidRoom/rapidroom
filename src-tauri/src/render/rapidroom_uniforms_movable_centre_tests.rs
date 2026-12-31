use super::*;
use serde_json::json;

fn global(value: &serde_json::Value) -> GlobalAdjustments {
    get_global_adjustments_from_json(
        value,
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

#[test]
fn omitted_legacy_centres_equal_explicit_midpoints() {
    let old = global(&json!({"centré":40,"vignetteAmount":-50}));
    let centered = global(
        &json!({"centré":40,"vignetteAmount":-50,"centréX":0.5,"centréY":0.5,
            "vignetteCenterX":0.5,"vignetteCenterY":0.5}),
    );
    assert_eq!(bytemuck::bytes_of(&old), bytemuck::bytes_of(&centered));
    assert_eq!(
        [
            old.centre_x,
            old.centre_y,
            old.vignette_center_x,
            old.vignette_center_y
        ],
        [0.5; 4]
    );
}

#[test]
fn independent_centres_reach_the_renderer_and_respect_tool_visibility() {
    let mut value = json!({"centré":40,"vignetteAmount":-50,"centréX":0.2,"centréY":0.3,
            "vignetteCenterX":0.7,"vignetteCenterY":0.8});
    let changed = global(&value);
    assert_eq!(
        [
            changed.centre_x,
            changed.centre_y,
            changed.vignette_center_x,
            changed.vignette_center_y
        ],
        [0.2, 0.3, 0.7, 0.8]
    );
    value["activeTools"] = json!({"presence":false,"vignette":false});
    let hidden = global(&value);
    assert_eq!(
        [
            hidden.centre_x,
            hidden.centre_y,
            hidden.vignette_center_x,
            hidden.vignette_center_y
        ],
        [0.5; 4]
    );
    assert_eq!(hidden.centré, 0.0);
    assert_eq!(hidden.vignette_amount, 0.0);
}
