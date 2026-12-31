use super::*;
use serde_json::json;

fn sub_mask(id: &str, mode: Value) -> Value {
    json!({
        "id": id,
        "type": "radial",
        "visible": true,
        "invert": false,
        "opacity": 100.0,
        "mode": mode,
        "parameters": { "centerX": 10.0, "centerY": 10.0 },
    })
}

fn container(id: &str, sub_masks: Vec<Value>) -> Value {
    json!({
        "id": id,
        "name": "Mask",
        "visible": true,
        "invert": false,
        "opacity": 100.0,
        "adjustments": {},
        "subMasks": sub_masks,
    })
}

fn depth_mask(image: GrayImage) -> MaskDefinition {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let mut encoded = std::io::Cursor::new(Vec::new());
    image
        .write_to(&mut encoded, image::ImageFormat::Png)
        .unwrap();
    serde_json::from_value(container(
        "depth",
        vec![json!({
            "id": "map", "type": "ai-depth", "visible": true,
            "parameters": {
                "maskDataBase64": STANDARD.encode(encoded.into_inner()),
                "minDepth": 20.0, "maxDepth": 90.0,
                "minFade": 5.0, "maxFade": 5.0
            }
        })],
    ))
    .unwrap()
}

#[test]
fn depth_slider_reuses_the_decoded_mask_and_keeps_pixels_identical() {
    let image = GrayImage::from_fn(32, 16, |x, y| Luma([((x * 7 + y * 13) % 256) as u8]));
    let mut def = depth_mask(image);
    let cache = Mutex::new(AiBitmapCache::default());
    for min in [20.0, 44.0, 70.0] {
        def.sub_masks[0].parameters["minDepth"] = json!(min);
        let expected = generate_mask_bitmap(&def, 32, 16, 1.0, (0.0, 0.0), MaskContent::default());
        assert_eq!(
            generate_mask_with_cache(
                &def,
                32,
                16,
                1.0,
                (0.0, 0.0),
                MaskContent::default(),
                Some(&cache)
            ),
            expected
        );
    }
    assert_eq!(cache.lock().unwrap().decode_count(), 1);

    let mut replacement = depth_mask(GrayImage::from_pixel(32, 16, Luma([140])));
    replacement.sub_masks[0].parameters["minDepth"] = json!(70.0);
    let mut first = DefaultHasher::new();
    let mut second = DefaultHasher::new();
    hash_mask_definition(&def, &mut first);
    hash_mask_definition(&replacement, &mut second);
    assert_ne!(first.finish(), second.finish());
    generate_mask_with_cache(
        &replacement,
        32,
        16,
        1.0,
        (0.0, 0.0),
        MaskContent::default(),
        Some(&cache),
    )
    .unwrap();
    assert_eq!(cache.lock().unwrap().decode_count(), 2);
}

#[test]
#[ignore = "24 MP mask timing probe"]
fn measure_24mp_depth_slider() {
    let image = GrayImage::from_fn(6000, 4000, |x, y| {
        let value = (x + y * 6000).wrapping_mul(2_246_822_519);
        Luma([(value ^ (value >> 13)).rotate_left(9) as u8])
    });
    let mut def = depth_mask(image);
    let cache = Mutex::new(AiBitmapCache::default());
    for before in [true, false] {
        let start = std::time::Instant::now();
        for min in [20.0, 30.0, 40.0, 50.0, 60.0] {
            def.sub_masks[0].parameters["minDepth"] = json!(min);
            let mut hasher = DefaultHasher::new();
            if before {
                serde_json::to_string(&(
                    &def.id,
                    &def.name,
                    def.visible,
                    def.invert,
                    def.opacity,
                    &def.sub_masks,
                ))
                .unwrap()
                .hash(&mut hasher);
            } else {
                hash_mask_definition(&def, &mut hasher);
            }
            std::hint::black_box(hasher.finish());
            std::hint::black_box(
                generate_mask_with_cache(
                    &def,
                    600,
                    400,
                    0.1,
                    (0.0, 0.0),
                    MaskContent::default(),
                    (!before).then_some(&cache),
                )
                .unwrap(),
            );
        }
        println!(
            "24 MP depth, five updates, before={before}: {:.1} ms",
            start.elapsed().as_secs_f64() * 1000.0
        );
    }
    assert_eq!(cache.lock().unwrap().decode_count(), 1);
}

#[test]
fn reads_ordinary_masks() {
    let adjustments = json!({
        "masks": [container("a", vec![sub_mask("s1", json!("subtractive"))])],
    });
    let parsed = parse_mask_definitions(&adjustments);
    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed[0].sub_masks[0].mode, SubMaskMode::Subtractive);
}

/// A drag onto an existing sub-mask used to write the drop index into the
/// mode field. Serde cannot read a number as a mode, and the failure took
/// the whole array with it, so every mask on the image stopped applying
/// while the panel went on listing them.
#[test]
fn a_numeric_mode_does_not_remove_every_mask_on_the_image() {
    let adjustments = json!({
        "masks": [
            container("a", vec![sub_mask("s1", json!("additive"))]),
            container("b", vec![sub_mask("s2", json!(2))]),
        ],
    });
    let parsed = parse_mask_definitions(&adjustments);
    assert_eq!(parsed.len(), 2, "an unreadable mode dropped the other mask");
    assert_eq!(parsed[1].sub_masks[0].mode, SubMaskMode::Additive);
}

#[test]
fn an_absent_mode_is_additive() {
    let mut sub = sub_mask("s1", json!("additive"));
    sub.as_object_mut().unwrap().remove("mode");
    let parsed = parse_mask_definitions(&json!({ "masks": [container("a", vec![sub])] }));
    assert_eq!(parsed[0].sub_masks[0].mode, SubMaskMode::Additive);
}

#[test]
fn no_masks_key_and_a_null_one_both_read_as_none() {
    assert!(parse_mask_definitions(&json!({})).is_empty());
    assert!(parse_mask_definitions(&json!({ "masks": Value::Null })).is_empty());
}

/// Something this cannot read at all still has to render, but the error is
/// reported rather than swallowed.
#[test]
fn unreadable_masks_leave_the_render_without_them() {
    assert!(parse_mask_definitions(&json!({ "masks": "not a list" })).is_empty());
    assert!(parse_mask_definitions(&json!({ "masks": [{ "id": "a" }] })).is_empty());
}

fn disc(id: &str, mode: &str, radius: f64, invert: bool) -> Value {
    json!({
        "id": id,
        "type": "radial",
        "visible": true,
        "invert": invert,
        "opacity": 100.0,
        "mode": mode,
        "parameters": {
            "centerX": 50.0, "centerY": 50.0, "radiusX": radius, "radiusY": radius,
            "rotation": 0.0, "feather": 0.0
        },
    })
}

fn compose(subs: Vec<Value>) -> GrayImage {
    let parsed = parse_mask_definitions(&json!({ "masks": [container("c", subs)] }));
    generate_mask_bitmap(
        &parsed[0],
        100,
        100,
        1.0,
        (0.0, 0.0),
        MaskContent::default(),
    )
    .unwrap()
}

#[test]
fn subtract_cuts_a_hole_and_add_afterwards_fills_it_again() {
    let ring = compose(vec![
        disc("a", "additive", 40.0, false),
        disc("b", "subtractive", 15.0, false),
    ]);
    assert_eq!(ring.get_pixel(50, 50)[0], 0, "subtracted centre");
    assert_eq!(ring.get_pixel(50, 80)[0], 255, "ring survives");

    let refilled = compose(vec![
        disc("a", "additive", 40.0, false),
        disc("b", "subtractive", 15.0, false),
        disc("c", "additive", 5.0, false),
    ]);
    assert_eq!(refilled.get_pixel(50, 50)[0], 255, "later add refills");
    assert_eq!(refilled.get_pixel(50, 60)[0], 0, "hole stays elsewhere");
}

#[test]
fn intersect_keeps_only_the_overlap() {
    let lens = compose(vec![
        disc("a", "additive", 40.0, false),
        disc("b", "intersect", 15.0, false),
    ]);
    assert_eq!(lens.get_pixel(50, 50)[0], 255);
    assert_eq!(lens.get_pixel(50, 80)[0], 0);
}

#[test]
fn an_inverted_subtract_keeps_only_what_it_covers() {
    let kept = compose(vec![
        disc("a", "additive", 40.0, false),
        disc("b", "subtractive", 15.0, true),
    ]);
    assert_eq!(kept.get_pixel(50, 50)[0], 255);
    assert_eq!(kept.get_pixel(50, 80)[0], 0);
}

/// The first component is the base of the mask, so a Subtract or Intersect in first
/// position (reachable by dragging a component to the top, or by deleting the first one)
/// selects its own area instead of leaving the whole mask empty (#653).
#[test]
fn a_leading_subtract_or_intersect_is_the_base_of_the_mask() {
    for mode in ["subtractive", "intersect"] {
        let base_only = compose(vec![disc("a", mode, 40.0, false)]);
        assert_eq!(base_only.get_pixel(50, 80)[0], 255, "{mode} alone");

        let with_add = compose(vec![
            disc("a", mode, 40.0, false),
            disc("b", "additive", 15.0, false),
        ]);
        assert_eq!(with_add.get_pixel(50, 80)[0], 255, "{mode} then add");

        let ring = compose(vec![
            disc("a", mode, 40.0, false),
            disc("b", "subtractive", 15.0, false),
        ]);
        assert_eq!(ring.get_pixel(50, 50)[0], 0, "{mode} then subtract");
        assert_eq!(ring.get_pixel(50, 80)[0], 255, "{mode} then subtract");
    }
}

#[test]
fn a_background_mask_without_a_subject_selects_nothing() {
    let mut mask = container(
        "background",
        vec![json!({
            "id": "map", "type": "ai-foreground", "visible": true, "invert": true,
            "parameters": { "maskDataBase64": super::super::ai::NO_BITMAP, "feather": 30.0 }
        })],
    );
    for invert in [true, false] {
        mask["subMasks"][0]["invert"] = json!(invert);
        let def: MaskDefinition = serde_json::from_value(mask.clone()).unwrap();
        let bitmap = generate_mask_bitmap(&def, 32, 16, 1.0, (0.0, 0.0), MaskContent::default());
        assert!(bitmap.unwrap().pixels().all(|pixel| pixel[0] == 0));
    }
}
