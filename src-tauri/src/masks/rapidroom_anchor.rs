use serde_json::{Map, Value, json};

use super::{Geometry, Reanchor, STEP, number, snapshot};
use crate::render::source::apply;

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

/// Where a point of an edit lies in the decoded photo, and back: orientation, flips, straightening,
/// perspective and lens correction included.
pub struct Places(Geometry);

impl Places {
    pub fn new(adjustments: &Value, path: &str, dims: (u32, u32)) -> Self {
        Self(Geometry::new(&snapshot(adjustments), path, dims))
    }

    /// Size of the picture the edit's coordinates refer to.
    pub fn edit_size(&self) -> (u32, u32) {
        self.0.size
    }

    pub fn to_photo(&self, edit: (f64, f64)) -> Option<(f64, f64)> {
        let working = apply(&self.0.frame, edit);
        match &self.0.warp {
            Some(warp) => warp.raw_point(working.0, working.1),
            None => Some(working),
        }
    }

    pub fn to_edit(&self, photo: (f64, f64)) -> Option<(f64, f64)> {
        let working = match &self.0.warp {
            Some(warp) => warp.warped_point(photo.0, photo.1)?,
            None => photo,
        };
        Some(apply(&self.0.unframe, working))
    }

    /// Edit pixels per pixel of the photo around a point of the photo.
    pub fn scale_at(&self, (x, y): (f64, f64)) -> Option<f64> {
        let along = |dx: f64, dy: f64| {
            let (ahead, behind) = (
                self.to_edit((x + dx, y + dy))?,
                self.to_edit((x - dx, y - dy))?,
            );
            Some((ahead.0 - behind.0, ahead.1 - behind.1))
        };
        let (across, down) = (along(STEP, 0.0)?, along(0.0, STEP)?);
        let area = (across.0 * down.1 - across.1 * down.0).abs();
        Some(area.sqrt() / (2.0 * STEP))
    }
}
