//! Clone and heal spots of one photo for others (#1152). Like the dust they often cover, they go to
//! the same place of the sensor, whatever the size, orientation, crop or correction of the other photo.

use std::path::Path;
use std::sync::{Mutex, PoisonError};

use image::GenericImageView;
use rawler::Orientation;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::app::settings::{AppSettings, load_settings};
use crate::decode::formats::is_video_file;
use crate::decode::image_loader::{load_base_image_from_bytes, still_frame};
use crate::library::sidecars::parse_virtual_path;
use crate::masks::anchor::{Places, resolve_anchors, snapshot};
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
    patches: Vec<Value>,
}

fn exposure_of(source: &Path, settings: &AppSettings) -> Result<Exposure, String> {
    let (size, orientation) = still_frame(source, settings)
        .or_else(|| {
            Some((
                decoded_size(source, settings)?,
                Orientation::Normal.to_u16(),
            ))
        })
        .ok_or("Photo dimensions could not be read")?;
    let camera = Camera::read(&source.to_string_lossy());
    Ok(Exposure {
        size,
        orientation: Orientation::from_u16(orientation).unwrap_or(Orientation::Normal),
        sensor_mm: camera.optics.and_then(|optics| optics.sensor_mm),
    })
}

/// For HEIC and AVIF, whose headers don't give the size of the upright photo: one at a time.
fn decoded_size(source: &Path, settings: &AppSettings) -> Option<(u32, u32)> {
    static TURN: Mutex<()> = Mutex::new(());
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let bytes = std::fs::read(source).ok()?;
    let path = source.to_string_lossy();
    let image = load_base_image_from_bytes(&bytes, &path, false, settings, None).ok()?;
    Some(image.dimensions())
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

impl CopiedSpots {
    fn take(source: &Path, exposure: Exposure, mut adjustments: Value) -> Self {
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
            patches,
        }
    }

    /// Adds the spots that lie in this photo and that it doesn't have yet.
    fn place(&self, source: &Path, exposure: Exposure, adjustments: &mut Value) {
        let path = source.to_string_lossy();
        let from = Exposure {
            size: self.size,
            orientation: Orientation::from_u16(self.orientation).unwrap_or(Orientation::Normal),
            sensor_mm: self.sensor_mm,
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
            if spots.iter().any(|other| is_same(other, &spot)) {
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
