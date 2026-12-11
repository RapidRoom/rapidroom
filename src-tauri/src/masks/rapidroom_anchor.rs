use serde_json::{Map, Value, json};

use super::{Reanchor, number};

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
