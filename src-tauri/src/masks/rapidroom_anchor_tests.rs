
use super::*;

#[test]
fn camera_policy_change_reanchors_a_mask_drawn_under_legacy_auto() {
    let legacy = json!({ "lensCorrectionMode": "auto" });
    let mut current = json!({
        "lensCorrectionMode": "auto",
        "cameraLensCorrectionVersion": 1,
        "masks": [{ "subMasks": [{
            "type": "ai-subject",
            "parameters": { "anchor": snapshot(&legacy) }
        }] }]
    });

    resolve_anchors(&mut current, None, "photo.ARW", (100, 100));

    let params = &current["masks"][0]["subMasks"][0]["parameters"];
    assert!(params["sourceWarp"].is_object());
    assert_eq!(params["anchor"]["cameraLensCorrectionVersion"], 1);
}
