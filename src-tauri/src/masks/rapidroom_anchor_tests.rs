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

#[test]
fn polygon_masks_follow_orientation_flip_and_straighten_like_pen_masks() {
    let drawn = json!({ "orientationSteps": 0 });
    let corners = [(20.0, 10.0), (150.0, 30.0), (90.0, 80.0)];
    let polygon_points: Vec<Value> = corners
        .iter()
        .map(|(x, y)| json!({ "x": x, "y": y }))
        .collect();
    let pen_points: Vec<Value> = corners
        .iter()
        .map(|(x, y)| json!({ "x": x, "y": y, "inX": 0.0, "inY": 0.0, "outX": 0.0, "outY": 0.0 }))
        .collect();
    let mask = |kind: &str, points: &[Value]| {
        json!({
            "type": kind,
            "parameters": { "points": points, "anchor": snapshot(&drawn) }
        })
    };
    let geometries = [
        json!({ "orientationSteps": 1 }),
        json!({ "orientationSteps": 0, "flipHorizontal": true }),
        json!({ "orientationSteps": 0, "rotation": 8.0 }),
        json!({ "orientationSteps": 3, "flipVertical": true, "rotation": -4.0 }),
    ];
    for geometry in geometries {
        let mut current = geometry.clone();
        current["masks"] = json!([{ "subMasks": [
            mask("polygon", &polygon_points),
            mask("pen", &pen_points),
        ] }]);
        resolve_anchors(&mut current, None, "photo.ARW", (200, 100));

        let sub_masks = &current["masks"][0]["subMasks"];
        for index in 0..corners.len() {
            let polygon = &sub_masks[0]["parameters"]["points"][index];
            let pen = &sub_masks[1]["parameters"]["points"][index];
            assert_eq!(polygon["x"], pen["x"], "{geometry} corner {index}");
            assert_eq!(polygon["y"], pen["y"], "{geometry} corner {index}");
            assert!(
                polygon.get("inX").is_none(),
                "a polygon corner has no handles"
            );
        }
        assert_eq!(sub_masks[0]["parameters"]["anchor"], snapshot(&geometry));
    }

    // A quarter turn clockwise of a 200 x 100 photo sends the pixel (x, y) to (99 - y, x).
    let mut turned = json!({ "orientationSteps": 1 });
    turned["masks"] = json!([{ "subMasks": [mask("polygon", &polygon_points)] }]);
    resolve_anchors(&mut turned, None, "photo.ARW", (200, 100));
    let moved = &turned["masks"][0]["subMasks"][0]["parameters"]["points"];
    for (index, (x, y)) in corners.iter().enumerate() {
        assert!((moved[index]["x"].as_f64().unwrap() - (99.0 - y)).abs() < 1e-9);
        assert!((moved[index]["y"].as_f64().unwrap() - x).abs() < 1e-9);
    }
}

#[test]
fn an_anchor_keeps_perspective_strength_below_full_and_older_ones_stay_as_they_were() {
    let guided = |strength: Value| {
        let mut guided = json!({ "enabled": true, "lines": [] });
        if !strength.is_null() {
            guided["strength"] = strength;
        }
        snapshot(&json!({ "guidedPerspective": guided }))
    };
    assert_eq!(
        guided(json!(40))["guidedPerspective"]["strength"].as_f64(),
        Some(40.0)
    );
    // Absent and 100 % are what anchors stored before the slider.
    let before = guided(Value::Null);
    assert!(before["guidedPerspective"].get("strength").is_none());
    assert_eq!(guided(json!(100)), before);
}
