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
    paste_between(edit, (from, ""), (to, ""), target);
}

fn paste_between(edit: &Value, from: (Exposure, &str), to: (Exposure, &str), target: &mut Value) {
    let from = (from.0, from.1.to_string());
    let copied = CopiedSpots::take(Path::new("a.jpg"), from, edit.clone());
    copied.place(Path::new("b.jpg"), (to.0, to.1.to_string()), target);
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

/// Where the spots of the edit lie in the photo, whatever the edit's geometry.
fn in_photo(edit: &Value, path: &str, exposure: Exposure) -> Vec<[f64; 4]> {
    let mut edit = edit.clone();
    resolve_anchors(&mut edit, None, path, exposure.size);
    let places = Places::new(&edit, path, exposure.size);
    let patches = edit["aiPatches"].as_array().unwrap().iter();
    patches
        .flat_map(sub_masks)
        .map(|sub_mask| {
            let (x, y, _) = strokes(sub_mask).next().unwrap();
            let (at, source) = (
                places.to_photo((x, y)).unwrap(),
                places.to_photo(source_of(sub_mask).unwrap()).unwrap(),
            );
            [at.0, at.1, source.0, source.1]
        })
        .collect()
}

#[test]
fn spots_keep_their_place_under_perspective_distortion_rotation_and_crop() {
    let geometries = [
        json!({}),
        json!({ "transformVertical": 35.0, "transformHorizontal": -20.0 }),
        json!({ "transformDistortion": 40.0, "rotation": 7.5, "flipHorizontal": true }),
        json!({ "transformScale": 130.0, "transformXOffset": 8.0, "orientationSteps": 3,
                "transformRotate": 4.0, "crop": { "x": 500, "y": 400, "width": 2000, "height": 1500 } }),
    ];
    let size = |edit: &Value| {
        let mut edit = edit.clone();
        resolve_anchors(&mut edit, None, "b.jpg", LANDSCAPE.size);
        let places = Places::new(&edit, "b.jpg", LANDSCAPE.size);
        let sub_mask = &edit["aiPatches"][0]["subMasks"][0];
        let (x, y, radius) = strokes(sub_mask).next().unwrap();
        let photo = places.to_photo((x, y)).unwrap();
        2.0 * radius / places.scale_at(photo).unwrap()
    };
    for from in &geometries {
        let mut edit = from.clone();
        edit["aiPatches"] = json!([spot("heal", (2600.0, 1900.0), (2900.0, 2000.0))]);
        let expected = in_photo(&edit, "a.jpg", LANDSCAPE)[0];
        for to in &geometries {
            let mut target = to.clone();
            paste(&edit, LANDSCAPE, LANDSCAPE, &mut target);
            let placed = in_photo(&target, "b.jpg", LANDSCAPE);
            assert_eq!(placed.len(), 1, "{from} {to}");
            let near = placed[0]
                .iter()
                .zip(&expected)
                .all(|(a, b)| (a - b).abs() < 1.0);
            assert!(near, "{from} {to}: {placed:?} {expected:?}");
            assert!((size(&edit) - size(&target)).abs() < 1.0, "{from} {to}");
            paste(&edit, LANDSCAPE, LANDSCAPE, &mut target);
            assert_eq!(
                in_photo(&target, "b.jpg", LANDSCAPE).len(),
                1,
                "{from} {to}"
            );
        }
    }
}

#[test]
fn another_aspect_ratio_of_the_camera_shows_the_same_pixels() {
    let edit = json!({ "aiPatches": [spot("heal", (2000.0, 1500.0), (2200.0, 1500.0))] });
    for (size, expected) in [
        ((5333, 4000), [1667.0, 1500.0]),
        ((4000, 4000), [1000.0, 1500.0]),
        ((6000, 3375), [2000.0, 1188.0]),
    ] {
        let to = Exposure { size, ..LANDSCAPE };
        let mut target = json!({});
        paste(&edit, LANDSCAPE, to, &mut target);
        let at = placed(&target)[0];
        assert!(
            (at[0] - expected[0]).abs() <= 1.0 && (at[1] - expected[1]).abs() <= 1.0,
            "{size:?}: {at:?}, expected {expected:?}"
        );
    }
}

#[test]
fn a_spot_on_dust_that_was_healed_here_before_is_left_out() {
    let edit = json!({ "aiPatches": [spot("heal", (1000.0, 500.0), (1200.0, 500.0))] });
    // As "Heal in Selected Photos" does it: where the shadow lies in this photo, with its own source.
    let mut target = json!({ "aiPatches": [spot("heal", (1009.0, 506.0), (900.0, 640.0))] });
    paste(&edit, LANDSCAPE, LANDSCAPE, &mut target);
    assert_eq!(placed(&target).len(), 1);
}

#[test]
fn another_camera_gets_the_spot_at_the_same_place_in_the_picture() {
    let edit = json!({ "aiPatches": [spot("heal", (1000.0, 500.0), (1200.0, 500.0))] });
    let small = Exposure {
        size: (4500, 3000),
        sensor_mm: Some(13.2),
        ..LANDSCAPE
    };
    let mut target = json!({});
    paste_between(&edit, (LANDSCAPE, "one"), (small, "two"), &mut target);
    assert_eq!(placed(&target), [[750.0, 375.0, 900.0, 375.0, 60.0]]);
}

/// A HEIC or AVIF header does not give the upright size, so these are decoded; their EXIF names the turn.
#[test]
fn a_decoded_photo_takes_the_turn_from_its_exif_only_when_it_stands_upright() {
    let dir = tempfile::tempdir().unwrap();
    for (size, expected) in [((64, 96), 6), ((96, 64), 1)] {
        let photo = image::DynamicImage::new_rgb8(size.0, size.1);
        let mut bytes = std::io::Cursor::new(Vec::new());
        let mut encoder =
            image::codecs::avif::AvifEncoder::new_with_speed_quality(&mut bytes, 10, 50);
        let exif = b"MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0";
        image::ImageEncoder::set_exif_metadata(&mut encoder, exif.to_vec()).unwrap();
        photo.write_with_encoder(encoder).unwrap();
        let path = dir.path().join("photo.avif");
        std::fs::write(&path, bytes.into_inner()).unwrap();
        let exposure = exposure_of(&path, &AppSettings::default()).unwrap().0;
        assert_eq!(exposure.size, size);
        assert_eq!(exposure.orientation.to_u16(), expected);
    }
}
