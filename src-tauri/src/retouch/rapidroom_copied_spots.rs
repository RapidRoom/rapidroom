//! Clone and heal spots of one photo for others (#1152). Like the dust they often cover, they go to
//! the same place of the sensor, whatever the size, orientation, crop or correction of the other photo.

use std::path::Path;
use std::sync::{Mutex, PoisonError};

use image::GenericImageView;
use rawler::Orientation;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::app::settings::{AppSettings, load_settings};
use crate::decode::develop::swaps_axes;
use crate::decode::formats::is_video_file;
use crate::decode::image_loader::{exif_orientation, load_base_image_from_bytes, still_frame};
use crate::library::sidecars::parse_virtual_path;
use crate::masks::anchor::{Places, resolve_anchors, snapshot};
use crate::metadata::exif_processing::read_exif;
use crate::retouch::rapidroom_dust_spots::{Camera, Exposure, strokes};

/// Spots whose strokes and sources are this close, in pixels, are the same.
const SAME: f64 = 1.5;

/// The spots of a photo, in its pixels from the middle of the sensor.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CopiedSpots {
    size: (u32, u32),
    orientation: u16,
    sensor_mm: Option<f64>,
    #[serde(default)]
    camera: String,
    patches: Vec<Value>,
}

/// How the photo lies on the sensor, and the model of its camera.
fn exposure_of(source: &Path, settings: &AppSettings) -> Result<(Exposure, String), String> {
    let (size, orientation) = still_frame(source, settings)
        .or_else(|| decoded_frame(source, settings))
        .ok_or("Photo dimensions could not be read")?;
    let camera = Camera::read(&source.to_string_lossy());
    let exposure = Exposure {
        size,
        orientation: Orientation::from_u16(orientation).unwrap_or(Orientation::Normal),
        sensor_mm: camera.optics.as_ref().and_then(|optics| optics.sensor_mm),
    };
    Ok((exposure, camera.model().to_lowercase()))
}

/// For HEIC and AVIF, whose headers don't give the size of the upright photo: one at a time. The
/// container turns the picture; EXIF only repeats the turn, and one that did not happen is ignored.
fn decoded_frame(source: &Path, settings: &AppSettings) -> Option<((u32, u32), u16)> {
    static TURN: Mutex<()> = Mutex::new(());
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let bytes = std::fs::read(source).ok()?;
    let path = source.to_string_lossy();
    let image = load_base_image_from_bytes(&bytes, &path, false, settings, None).ok()?;
    let (width, height) = image.dimensions();
    let orientation = exif_orientation(read_exif(&bytes).as_ref())
        .filter(|turn| !swaps_axes(*turn) || width <= height)
        .unwrap_or(Orientation::Normal);
    Some(((width, height), orientation.to_u16()))
}

fn is_stamp(sub_mask: &Value) -> bool {
    matches!(sub_mask["type"].as_str(), Some("clone" | "heal"))
}

fn source_of(sub_mask: &Value) -> Option<(f64, f64)> {
    let parameters = &sub_mask["parameters"];
    Some((
        parameters["sourceX"].as_f64()?,
        parameters["sourceY"].as_f64()?,
    ))
}

fn sub_masks(patch: &Value) -> &[Value] {
    patch["subMasks"].as_array().map_or(&[], Vec::as_slice)
}

/// Moves a spot. `place` gives the new point and the new pixels per old one around it.
fn moved(patch: &Value, place: impl Fn((f64, f64)) -> Option<((f64, f64), f64)>) -> Option<Value> {
    let mut patch = patch.clone();
    for sub_mask in patch["subMasks"].as_array_mut()? {
        let source = source_of(sub_mask);
        let parameters = sub_mask["parameters"].as_object_mut()?;
        if let Some(source) = source {
            let ((x, y), _) = place(source)?;
            parameters.insert("sourceX".into(), json!(x));
            parameters.insert("sourceY".into(), json!(y));
        }
        for line in parameters.get_mut("lines")?.as_array_mut()? {
            let mut scale = None;
            line.get_mut("points")?.as_array_mut()?.retain_mut(|point| {
                let at = point["x"].as_f64().zip(point["y"].as_f64());
                let Some(((x, y), pixels)) = at.and_then(&place) else {
                    return false;
                };
                scale.get_or_insert(pixels);
                point["x"] = json!(x);
                point["y"] = json!(y);
                true
            });
            if let Some(size) = line["brushSize"].as_f64().zip(scale) {
                line["brushSize"] = json!(size.0 * size.1);
            }
        }
        strokes(sub_mask).next()?;
    }
    Some(patch)
}

fn is_same(a: &Value, b: &Value) -> bool {
    let near = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).hypot(a.1 - b.1) <= SAME;
    let (a, b) = (sub_masks(a), sub_masks(b));
    a.len() == b.len()
        && a.iter().zip(b).all(|(a, b)| {
            a["type"] == b["type"]
                && match (source_of(a), source_of(b)) {
                    (Some(a), Some(b)) => near(a, b),
                    (a, b) => a == b,
                }
                && strokes(a).count() == strokes(b).count()
                && strokes(a)
                    .zip(strokes(b))
                    .all(|(a, b)| near((a.0, a.1), (b.0, b.1)) && (a.2 - b.2).abs() <= SAME)
        })
}

/// Middle and radius of a visible spot that is a single dab.
fn dab(patch: &Value) -> Option<(f64, f64, f64)> {
    let [sub_mask] = sub_masks(patch) else {
        return None;
    };
    let is_shown = |value: &Value| value["visible"].as_bool() != Some(false);
    let mut points = strokes(sub_mask);
    let (x, y, radius) = points.next()?;
    let is_dab = points.all(|(px, py, _)| (px - x).hypot(py - y) <= 0.5 * radius);
    (is_dab && is_stamp(sub_mask) && is_shown(patch) && is_shown(sub_mask))
        .then_some((x, y, radius))
}

/// The same dust, healed here before: Find Dust puts each spot where the shadow lies in that photo.
fn is_covered(spot: &Value, earlier: &Value) -> bool {
    dab(spot)
        .zip(dab(earlier))
        .is_some_and(|(spot, dab)| (spot.0 - dab.0).hypot(spot.1 - dab.1) <= dab.2)
}

impl CopiedSpots {
    fn take(source: &Path, (exposure, camera): (Exposure, String), mut adjustments: Value) -> Self {
        let path = source.to_string_lossy();
        resolve_anchors(&mut adjustments, None, &path, exposure.size);
        let places = Places::new(&adjustments, &path, exposure.size);
        let patches = adjustments["aiPatches"].as_array();
        let patches = patches
            .into_iter()
            .flatten()
            .filter(|patch| patch["visible"].as_bool() != Some(false))
            .filter(|patch| sub_masks(patch).iter().all(is_stamp))
            .filter_map(|patch| {
                let mut patch = moved(patch, |at| {
                    let photo = places.to_photo(at)?;
                    let scale = places.scale_at(photo).filter(|scale| *scale > 0.0)?;
                    Some((exposure.on_sensor(photo), 1.0 / scale))
                })?;
                patch["patchData"] = Value::Null;
                Some(patch)
            })
            .collect();
        Self {
            size: exposure.size,
            orientation: exposure.orientation.to_u16(),
            sensor_mm: exposure.sensor_mm,
            camera,
            patches,
        }
    }

    /// Adds the spots that lie in this photo and that it doesn't have yet.
    fn place(
        &self,
        source: &Path,
        (exposure, camera): (Exposure, String),
        adjustments: &mut Value,
    ) {
        let path = source.to_string_lossy();
        // Another camera has another sensor: there, the same place in the picture.
        let is_other = !camera.is_empty() && !self.camera.is_empty() && camera != self.camera;
        let from = Exposure {
            size: self.size,
            orientation: Orientation::from_u16(self.orientation).unwrap_or(Orientation::Normal),
            sensor_mm: self.sensor_mm.filter(|_| !is_other),
        };
        let scale = from.scale_to(&exposure);
        let on_photo = |(x, y): (f64, f64)| exposure.off_sensor((x * scale, y * scale));
        let is_inside = |at| {
            let (x, y) = on_photo(at);
            (0.0..exposure.size.0 as f64).contains(&x) && (0.0..exposure.size.1 as f64).contains(&y)
        };
        let places = Places::new(adjustments, &path, exposure.size);
        let anchor = snapshot(adjustments);
        let mut present = adjustments.clone();
        resolve_anchors(&mut present, None, &path, exposure.size);
        let mut spots = present["aiPatches"].as_array().cloned().unwrap_or_default();
        let earlier = spots.len();
        for patch in &self.patches {
            let is_here = sub_masks(patch).iter().all(|sub_mask| {
                source_of(sub_mask).is_none_or(is_inside)
                    && strokes(sub_mask).any(|(x, y, _)| is_inside((x, y)))
            });
            let spot = moved(patch, |at| {
                let photo = on_photo(at);
                Some((places.to_edit(photo)?, scale * places.scale_at(photo)?))
            });
            let Some(mut spot) = spot.filter(|_| is_here) else {
                continue;
            };
            if spots.iter().any(|other| is_same(other, &spot))
                || spots[..earlier]
                    .iter()
                    .any(|other| is_covered(&spot, other))
            {
                continue;
            }
            spot["id"] = json!(uuid::Uuid::new_v4().to_string());
            for sub_mask in spot["subMasks"].as_array_mut().into_iter().flatten() {
                sub_mask["id"] = json!(uuid::Uuid::new_v4().to_string());
                sub_mask["parameters"]["anchor"] = anchor.clone();
            }
            spots.push(spot);
        }
        let added = spots.split_off(earlier);
        match adjustments["aiPatches"].as_array_mut() {
            Some(patches) => patches.extend(added),
            None => adjustments["aiPatches"] = Value::Array(added),
        }
    }

    pub fn add_to(
        &self,
        source: &Path,
        adjustments: &mut Value,
        settings: &AppSettings,
    ) -> Result<(), String> {
        if !is_video_file(source) {
            self.place(source, exposure_of(source, settings)?, adjustments);
        }
        Ok(())
    }
}

/// The visible clone and heal spots of this edit, to be pasted to other photos.
#[tauri::command]
pub async fn copy_spots(
    path: String,
    adjustments: Value,
    app_handle: tauri::AppHandle,
) -> Result<CopiedSpots, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let (source, _) = parse_virtual_path(&path);
        let settings = load_settings(app_handle).unwrap_or_default();
        Ok(CopiedSpots::take(
            &source,
            exposure_of(&source, &settings)?,
            adjustments,
        ))
    })
    .await
    .map_err(|error| error.to_string())?
}

#[cfg(test)]
#[path = "rapidroom_copied_spots_tests.rs"]
mod tests;
