use serde_json::{Map, Value, json};

use super::{Geometry, Reanchor, number};

/// A polygon is corners only, in the same image pixels as the pen mask, so each corner moves
/// like a pen anchor without handles.
pub(super) fn move_polygon(params: &mut Map<String, Value>, map: &Reanchor) {
    move_points(params, "points", map);
}

/// A range mask's picked points: its samples, and the point older builds read.
pub(super) fn move_samples(params: &mut Map<String, Value>, map: &Reanchor) {
    move_points(params, "samples", map);
    if params.get("targetX").and_then(Value::as_f64) >= Some(0.0) {
        super::move_point(params, ("targetX", "targetY"), |p| map.point(p));
    }
}

fn move_points(params: &mut Map<String, Value>, key: &str, map: &Reanchor) {
    let Some(points) = params.get_mut(key).and_then(Value::as_array_mut) else {
        return;
    };
    for point in points.iter_mut().filter_map(Value::as_object_mut) {
        if let (Some(x), Some(y)) = (number(point, "x"), number(point, "y")) {
            let (x, y) = map.point((x, y));
            point.insert("x".into(), json!(x));
            point.insert("y".into(), json!(y));
        }
    }
}

/// Two lens policies that resolve to the same correction leave masks where they are.
pub(super) fn same_params(a: &Geometry, b: &Geometry) -> bool {
    match (&a.params, &b.params) {
        (Some(a), Some(b)) => serde_json::to_value(a).ok() == serde_json::to_value(b).ok(),
        _ => false,
    }
}
