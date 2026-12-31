use super::*;
use crate::ai::rapidroom_object::StrokeTool;
use image::Luma;

const SIZE: (u32, u32) = (200, 100);

fn block(x0: u32, y0: u32, x1: u32, y1: u32) -> GrayImage {
    GrayImage::from_fn(SIZE.0, SIZE.1, |x, y| {
        Luma([if (x0..x1).contains(&x) && (y0..y1).contains(&y) {
            255
        } else {
            0
        }])
    })
}

fn stroke(points: &[Point]) -> Stroke {
    Stroke {
        tool: StrokeTool::Brush,
        brush_size: 10.0,
        points: points.iter().map(|&(x, y)| StrokePoint { x, y }).collect(),
    }
}

fn shown(sub_mask: &Value, adjustments: &Value) -> Value {
    crate::masks::anchor::resolved(sub_mask, adjustments, "photo.ARW", SIZE)
}

fn rendered(params: &Value, (width, height): (u32, u32)) -> GrayImage {
    crate::masks::ai::generate_ai_subject_bitmap(params, width, height, 1.0, (0.0, 0.0), None)
        .expect("the renderer shows the mask")
}

#[test]
fn a_painted_object_is_shown_by_a_version_without_corrections() {
    let sub_mask = json!({ "type": "ai-subject", "parameters": { "maskDataBase64": null } });
    let adjustments = json!({});
    let made = block(40, 20, 90, 70);
    let result = corrected(
        &shown(&sub_mask, &adjustments),
        &stroke(&[(50.0, 30.0), (80.0, 60.0)]),
        SIZE,
        MaskTransform::from_adjustments(&adjustments),
        Some("abc".into()),
        |mask, _, _| {
            assert!(mask.iter().all(|v| *v == 0));
            Ok(made.clone())
        },
    )
    .unwrap();
    // 2.9 reads all four numbers or shows nothing; equal corners are a click, which it never
    // makes again on another photo.
    assert_eq!(
        (&result["startX"], &result["endX"]),
        (&json!(50.0), &json!(50.0))
    );
    assert_eq!(
        (&result["startY"], &result["endY"]),
        (&json!(30.0), &json!(30.0))
    );
    assert_eq!(rendered(&result, SIZE), made);
    assert_eq!(result[STROKES_KEY][0]["tool"], "brush");
}

#[test]
fn a_correction_starts_from_the_mask_as_the_photo_shows_it_now() {
    let before = json!({
        "type": "ai-subject",
        "parameters": {
            "startX": 40.0, "startY": 20.0, "endX": 90.0, "endY": 70.0,
            "boxSpaceWidth": 200, "boxSpaceHeight": 100,
            "maskDataBase64": encode_to_base64_png(&block(40, 20, 90, 70)).unwrap(),
            "rotation": 0.0, "orientationSteps": 0,
            "anchor": crate::masks::anchor::snapshot(&json!({})),
        }
    });
    // The perspective was changed after the mask was made.
    let adjustments = json!({ "transformXOffset": 12.0 });
    let params = shown(&before, &adjustments);
    let now = rendered(&params["parameters"], SIZE);
    assert_ne!(now, block(40, 20, 90, 70));
    let result = corrected(
        &params,
        &stroke(&[(100.0, 50.0)]),
        SIZE,
        MaskTransform::from_adjustments(&adjustments),
        None,
        |mask, _, _| {
            assert_eq!(*mask, now);
            Ok(mask.clone())
        },
    )
    .unwrap();
    assert!(result.get("sourceWarp").is_none());
    assert_eq!(rendered(&result, SIZE), now);
    assert_eq!(result["startX"], params["parameters"]["startX"]);
}

#[test]
fn a_stroke_on_a_turned_photo_reaches_the_pixels_under_it() {
    let sub_mask = json!({ "type": "ai-subject", "parameters": {} });
    let adjustments = json!({ "orientationSteps": 1 });
    // The photo stands upright now, 100 x 200; its pixel (99 - y, x) shows (x, y).
    let result = corrected(
        &shown(&sub_mask, &adjustments),
        &stroke(&[(80.0, 150.0)]),
        SIZE,
        MaskTransform::from_adjustments(&adjustments),
        None,
        |_, stroke, _| {
            assert_eq!((stroke.points[0].x, stroke.points[0].y), (150.0, 20.0));
            Ok(block(140, 10, 160, 30))
        },
    )
    .unwrap();
    assert_eq!(rendered(&result, (100, 200)).get_pixel(80, 150)[0], 255);
    assert_eq!(
        result[STROKES_KEY][0]["points"][0],
        json!({ "x": 80.0, "y": 150.0 })
    );
}

#[test]
fn another_photo_gets_the_box_but_not_the_strokes() {
    let params = json!({
        "startX": 40.0, "startY": 20.0, "endX": 90.0, "endY": 70.0,
        "maskDataBase64": "AAAA", "aiSource": "aaaa", "grow": 5,
        "strokes": [stroke(&[(50.0, 30.0)])],
    });
    let mut copied = json!({ "masks": [{ "subMasks": [
        { "id": "m", "type": "ai-subject", "parameters": params.clone() }
    ] }] });
    crate::ai::jobs::reconcile_ai_results(&mut copied, &json!({}), "bbbb", true);
    let copy = &copied["masks"][0]["subMasks"][0]["parameters"];
    assert!(copy.get("strokes").is_none() && copy.get("maskDataBase64").is_none());
    assert_eq!((&copy["endX"], &copy["grow"]), (&json!(90.0), &json!(5)));

    let mut same = json!({ "masks": [{ "subMasks": [
        { "id": "m", "type": "ai-subject", "parameters": params.clone() }
    ] }] });
    crate::ai::jobs::reconcile_ai_results(&mut same, &json!({}), "aaaa", true);
    assert_eq!(same["masks"][0]["subMasks"][0]["parameters"], params);
}

#[test]
fn strokes_follow_a_later_turn_of_the_photo() {
    let sub_mask = json!({ "type": "ai-subject", "parameters": {
        "strokes": [stroke(&[(20.0, 10.0)])],
        "anchor": crate::masks::anchor::snapshot(&json!({})),
    } });
    let moved = shown(&sub_mask, &json!({ "orientationSteps": 1 }));
    let point = &moved["parameters"][STROKES_KEY][0]["points"][0];
    assert!((point["x"].as_f64().unwrap() - 89.0).abs() < 1e-6);
    assert!((point["y"].as_f64().unwrap() - 20.0).abs() < 1e-6);
}

#[test]
fn a_stored_stroke_keeps_a_few_points() {
    let long: Vec<Point> = (0..600).map(|i| (i as f64 * 0.333_333, 50.0)).collect();
    let mut params = json!({});
    for _ in 0..10 {
        params = corrected(
            &json!({ "type": "ai-subject", "parameters": params }),
            &stroke(&long),
            SIZE,
            MaskTransform::from_adjustments(&json!({})),
            None,
            |mask, stroke, _| {
                assert_eq!(stroke.points.len(), 600);
                Ok(mask.clone())
            },
        )
        .unwrap();
    }
    let strokes = params[STROKES_KEY].as_array().unwrap();
    assert_eq!(strokes.len(), EARLIER_STROKES);
    let points = strokes[0]["points"].as_array().unwrap();
    assert_eq!(
        (points.len(), &points[0]["x"], &points[7]["x"]),
        (8, &json!(0.0), &json!(199.7))
    );
}
