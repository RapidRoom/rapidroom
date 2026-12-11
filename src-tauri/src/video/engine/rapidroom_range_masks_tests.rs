use super::*;
use serde_json::json;

fn sub_mask(mode: &str, invert: bool, opacity: f32) -> SubMask {
    serde_json::from_value(json!({
        "id": "s", "type": "luminance", "visible": true, "invert": invert,
        "opacity": opacity, "mode": mode, "parameters": {}
    }))
    .unwrap()
}

#[test]
fn the_first_component_always_adds_and_later_ones_keep_their_mode() {
    for (mode, blend) in [("subtractive", 1.0), ("intersect", 2.0), ("additive", 0.0)] {
        let sub = sub_mask(mode, true, 50.0);
        let first = blend_params(0, &sub);
        assert_eq!(first[2], 0.0, "{mode} first");
        assert_eq!(first[0], 1.0, "invert kept");
        assert_eq!(first[1], 0.5, "opacity kept");
        assert_eq!(blend_params(1, &sub)[2], blend, "{mode} second");
    }
}
