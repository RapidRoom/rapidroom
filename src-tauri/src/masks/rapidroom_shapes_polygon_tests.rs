
use super::*;
use serde_json::json;

fn polygon(points: &[(f64, f64)], feather: f64) -> Value {
    let points: Vec<Value> = points.iter().map(|(x, y)| json!({"x":x,"y":y})).collect();
    json!({"points":points,"feather":feather})
}

fn render(params: &Value) -> GrayImage {
    generate_polygon_bitmap(params, 100, 100, 1.0, (0.0, 0.0))
}

#[test]
fn concave_outline_leaves_its_notch_out() {
    // A U: two arms joined at the bottom, open between x 40 and 60 above y 70.
    let u = render(&polygon(
        &[
            (10.0, 10.0),
            (40.0, 10.0),
            (40.0, 70.0),
            (60.0, 70.0),
            (60.0, 10.0),
            (90.0, 10.0),
            (90.0, 90.0),
            (10.0, 90.0),
        ],
        0.0,
    ));
    for (x, y, expected) in [
        (25, 40, 255),
        (75, 40, 255),
        (50, 80, 255),
        (50, 40, 0),
        (50, 5, 0),
        (5, 50, 0),
    ] {
        assert_eq!(u.get_pixel(x, y)[0], expected, "({x}, {y})");
    }
}

#[test]
fn self_crossing_outlines_fill_by_non_zero_winding() {
    // A pentagram drawn point to point: every loop winds the same way, so non-zero
    // fills the centre pentagon too (even-odd would leave it empty).
    let star: Vec<(f64, f64)> = (0..5)
        .map(|i| {
            let angle = (i as f64 * 144.0 - 90.0).to_radians();
            (50.0 + 45.0 * angle.cos(), 50.0 + 45.0 * angle.sin())
        })
        .collect();
    let pentagram = render(&polygon(&star, 0.0));
    assert_eq!(pentagram.get_pixel(50, 50)[0], 255, "centre");
    assert_eq!(pentagram.get_pixel(50, 12)[0], 255, "top tip");
    assert_eq!(pentagram.get_pixel(15, 15)[0], 0, "between tips");
    // A bow tie: the two lobes wind in opposite directions and both fill.
    let bow_tie = render(&polygon(
        &[(10.0, 10.0), (90.0, 90.0), (90.0, 10.0), (10.0, 90.0)],
        0.0,
    ));
    assert_eq!(bow_tie.get_pixel(80, 50)[0], 255);
    assert_eq!(bow_tie.get_pixel(20, 50)[0], 255);
    assert_eq!(bow_tie.get_pixel(50, 20)[0], 0);
    assert_eq!(bow_tie.get_pixel(50, 80)[0], 0);
}

#[test]
fn feather_softens_the_edge_like_a_pen_path_with_the_same_corners() {
    let square = [(20.0, 20.0), (80.0, 20.0), (80.0, 80.0), (20.0, 80.0)];
    let hard = render(&polygon(&square, 0.0));
    assert_eq!(hard.get_pixel(21, 50)[0], 255);
    assert_eq!(hard.get_pixel(18, 50)[0], 0);

    // Feather 0.2 of sqrt(area) = 12 px, centred on the outline at x = 20.
    let soft = render(&polygon(&square, 0.2));
    let row: Vec<u8> = (10..=32).map(|x| soft.get_pixel(x, 50)[0]).collect();
    assert!(row.windows(2).all(|pair| pair[0] <= pair[1]), "{row:?}");
    assert_eq!(soft.get_pixel(12, 50)[0], 0);
    assert!((100..=155).contains(&soft.get_pixel(20, 50)[0]));
    assert_eq!(soft.get_pixel(28, 50)[0], 255);
    assert_eq!(soft.get_pixel(50, 50)[0], 255);

    let pen_points: Vec<Value> = square
        .iter()
        .map(|(x, y)| json!({"x":x,"y":y,"inX":0,"inY":0,"outX":0,"outY":0}))
        .collect();
    let pen = generate_pen_bitmap(
        &json!({"points":pen_points,"closed":true,"feather":0.2}),
        100,
        100,
        1.0,
        (0.0, 0.0),
    );
    assert_eq!(soft.as_raw(), pen.as_raw());
}

#[test]
fn preview_scale_and_crop_place_the_outline_in_image_pixels() {
    let params = polygon(&[(110.0, 60.0), (190.0, 60.0), (150.0, 140.0)], 0.0);
    // Crop starting at (100, 50), rendered at half size.
    let cropped = generate_polygon_bitmap(&params, 60, 60, 0.5, (50.0, 25.0));
    assert_eq!(cropped.get_pixel(25, 10)[0], 255);
    assert_eq!(cropped.get_pixel(5, 40)[0], 0);
    assert_eq!(cropped.get_pixel(45, 40)[0], 0);
}

#[test]
fn unfinished_or_degenerate_outlines_render_nothing() {
    let triangle = [(10.0, 10.0), (90.0, 10.0), (50.0, 90.0)];
    let mut drawing = polygon(&triangle, 0.0);
    drawing["isInitialDraw"] = json!(true);
    for params in [
        drawing,
        polygon(&triangle[..2], 0.0),
        json!({}),
        json!({"points":"not a list"}),
    ] {
        assert!(render(&params).as_raw().iter().all(|value| *value == 0));
    }
    let mut closed = polygon(&triangle, 0.0);
    closed["isInitialDraw"] = json!(false);
    assert_eq!(render(&closed).get_pixel(50, 30)[0], 255);
}
