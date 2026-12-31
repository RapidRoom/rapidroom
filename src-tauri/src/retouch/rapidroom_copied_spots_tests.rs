use super::*;

const LANDSCAPE: Exposure = Exposure {
    size: (6000, 4000),
    orientation: Orientation::Normal,
    sensor_mm: Some(36.0),
};

fn spot(kind: &str, at: (f64, f64), source: (f64, f64)) -> Value {
    json!({
        "id": "old", "name": "Heal 1", "visible": true, "patchData": null,
        "subMasks": [{ "id": "old", "type": kind, "visible": true, "parameters": {
            "sourceX": source.0, "sourceY": source.1,
            "lines": [{ "brushSize": 80.0, "feather": 0.35, "tool": "brush",
                        "points": [{ "x": at.0, "y": at.1 }] }],
        }}],
    })
}

fn paste(edit: &Value, from: Exposure, to: Exposure, target: &mut Value) {
    let copied = CopiedSpots::take(Path::new("a.jpg"), from, edit.clone());
    copied.place(Path::new("b.jpg"), to, target);
}

/// Middle, source and size of each spot, rounded.
fn placed(edit: &Value) -> Vec<[f64; 5]> {
    let patches = edit["aiPatches"].as_array().unwrap().iter();
    let sub_masks = patches.flat_map(sub_masks);
    sub_masks
        .map(|sub_mask| {
            let (x, y, radius) = strokes(sub_mask).next().unwrap();
            let source = source_of(sub_mask).unwrap();
            [x, y, source.0, source.1, 2.0 * radius].map(f64::round)
        })
        .collect()
}

#[test]
fn spots_are_added_with_new_ids_and_never_twice() {
    let edit = json!({ "aiPatches": [
        spot("heal", (1000.0, 500.0), (1200.0, 500.0)),
        spot("clone", (3000.0, 2000.0), (3300.0, 2100.0)),
    ]});
    let mut target = json!({ "aiPatches": [spot("heal", (50.0, 60.0), (90.0, 60.0))] });
    paste(&edit, LANDSCAPE, LANDSCAPE, &mut target);
    let expected = [
        [50.0, 60.0, 90.0, 60.0, 80.0],
        [1000.0, 500.0, 1200.0, 500.0, 80.0],
        [3000.0, 2000.0, 3300.0, 2100.0, 80.0],
    ];
    assert_eq!(placed(&target), expected);
    assert_ne!(target["aiPatches"][1]["id"], "old");
    assert_ne!(target["aiPatches"][1]["subMasks"][0]["id"], "old");
    paste(&edit, LANDSCAPE, LANDSCAPE, &mut target);
    assert_eq!(placed(&target), expected);
}

#[test]
fn only_visible_live_spots_are_copied() {
    let mut hidden = spot("heal", (1000.0, 500.0), (1200.0, 500.0));
    hidden["visible"] = json!(false);
    let mut erased = spot("quick-eraser", (1000.0, 500.0), (1200.0, 500.0));
    erased["patchData"] = json!({ "color": "pixels" });
    let mut target = json!({});
    paste(
        &json!({ "aiPatches": [hidden, erased] }),
        LANDSCAPE,
        LANDSCAPE,
        &mut target,
    );
    assert_eq!(target["aiPatches"], json!([]));
}

#[test]
fn spots_keep_their_place_on_the_sensor() {
    let edit = json!({ "aiPatches": [spot("heal", (1000.0, 500.0), (1200.0, 500.0))] });
    let at = |to: Exposure, mut target: Value| {
        paste(&edit, LANDSCAPE, to, &mut target);
        placed(&target)
    };
    // A mirrored edit counts from the last pixel, so it can be one off.
    let assert_at = |placed: Vec<[f64; 5]>, expected: [f64; 5]| {
        let is_near = |(a, b): (&f64, &f64)| (a - b).abs() <= 1.0;
        assert_eq!(placed.len(), 1);
        assert!(placed[0].iter().zip(&expected).all(is_near), "{placed:?}");
    };
    let half = Exposure {
        size: (3000, 2000),
        ..LANDSCAPE
    };
    assert_at(at(half, json!({})), [500.0, 250.0, 600.0, 250.0, 40.0]);

    // Held upright: what was at the top left of the sensor is now at the top right or bottom left.
    let upright = |orientation| Exposure {
        size: (4000, 6000),
        orientation,
        ..LANDSCAPE
    };
    assert_at(
        at(upright(Orientation::Rotate90), json!({})),
        [3500.0, 1000.0, 3500.0, 1200.0, 80.0],
    );
    assert_at(
        at(upright(Orientation::Rotate270), json!({})),
        [500.0, 5000.0, 500.0, 4800.0, 80.0],
    );

    // Turned or mirrored in the edit.
    assert_at(
        at(LANDSCAPE, json!({ "flipHorizontal": true })),
        [5000.0, 500.0, 4800.0, 500.0, 80.0],
    );
    assert_at(
        at(LANDSCAPE, json!({ "orientationSteps": 1 })),
        [3500.0, 1000.0, 3500.0, 1200.0, 80.0],
    );

    // A crop mode shows the middle of the sensor only: this spot lies outside.
    let cropped = Exposure {
        size: (3936, 2624),
        sensor_mm: Some(23.6),
        ..LANDSCAPE
    };
    assert_eq!(at(cropped, json!({})), [[0.0; 5]; 0]);
}

#[test]
fn a_spot_drawn_in_an_older_geometry_lands_in_the_present_one() {
    let mut old = spot("heal", (1000.0, 500.0), (1200.0, 500.0));
    old["subMasks"][0]["parameters"]["anchor"] = snapshot(&json!({}));
    // Turned after the spot was painted.
    let edit = json!({ "rotation": 5.0, "flipVertical": true, "aiPatches": [old] });
    let mut target = json!({});
    paste(&edit, LANDSCAPE, LANDSCAPE, &mut target);
    assert_eq!(placed(&target), [[1000.0, 500.0, 1200.0, 500.0, 80.0]]);
    assert_eq!(
        target["aiPatches"][0]["subMasks"][0]["parameters"]["anchor"],
        snapshot(&json!({}))
    );
}
