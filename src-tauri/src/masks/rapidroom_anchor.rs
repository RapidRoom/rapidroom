use serde_json::{Map, Value, json};

use super::{Geometry, Reanchor, number};

/// A polygon is corners only, in the same image pixels as the pen mask, so each corner moves
/// like a pen anchor without handles.
pub(super) fn move_polygon(params: &mut Map<String, Value>, map: &Reanchor) {
    let Some(points) = params.get_mut("points").and_then(Value::as_array_mut) else {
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
