//! Turns dust shadows (`rapidroom_dust.rs`) into ordinary heal spots, and finds the spots of one
//! photo again in others of the same camera (#1100).

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use image::{DynamicImage, GenericImageView, GrayImage, Luma};
use rawler::Orientation;
use serde::Serialize;
use serde_json::{Value, json};
use tauri::{AppHandle, State, Webview, ipc::JavaScriptChannelId};

use crate::app::settings::{AppSettings, load_settings};
use crate::app::state::{AppState, LoadedImage};
use crate::decode::formats::is_raw_file;
use crate::library::rapidroom_batch_undo::BatchMark;
use crate::library::sidecars::parse_virtual_path;
use crate::masks::anchor::{Places, resolve_anchors, snapshot};
use crate::metadata::exif_processing::read_exif_for_query;
use crate::metadata::sidecar::get_primary_sidecar_path;
use crate::render::geometry::crop_in_pixels;
use crate::retouch::clone_heal::{SearchImage, find_source_offset, stroke_anchor};
use crate::retouch::rapidroom_dust::{
    Dust, EXPECTED, Optics, Rules, SEARCH, SmallPhoto, find_dust,
};

/// Share of the heal brush that fades out. The shadow lies in the part that does not.
const FEATHER: f64 = 0.35;
const FULL_FRAME_MM: f64 = 36.0;
/// How far a shadow can move between two photos, in shares of the long edge: in the middle, and more
/// towards the corners, because the light of another lens or focal length arrives from another angle.
const DRIFT: (f64, f64) = (0.004, 0.012);
const SOURCE_TRIES: usize = 8;

/// What the EXIF data say about the camera and its lens.
pub(super) struct Camera {
    name: (String, String),
    serial: Option<String>,
    pub optics: Option<Optics>,
}

fn number(exif: &HashMap<String, String>, key: &str) -> Option<f64> {
    let text = exif.get(key)?;
    let digits = text.trim_start_matches(|c: char| !c.is_ascii_digit());
    let end = digits
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(digits.len());
    digits[..end].parse().ok().filter(|value| *value > 0.0)
}

impl Camera {
    fn from_exif(exif: &HashMap<String, String>) -> Self {
        let text = |key: &str| {
            exif.get(key)
                .map(|value| value.trim().trim_matches('"').trim().to_string())
                .filter(|value| !value.is_empty())
        };
        let sensor_mm = number(exif, "FocalLength")
            .zip(number(exif, "FocalLengthIn35mmFilm"))
            .map(|(focal, equivalent)| FULL_FRAME_MM * focal / equivalent)
            .filter(|size| (4.0..=60.0).contains(size));
        Self {
            name: (
                text("Make").unwrap_or_default(),
                text("Model").unwrap_or_default(),
            ),
            // EXIF names it BodySerialNumber; raw files read without EXIF give SerialNumber.
            serial: text("BodySerialNumber").or_else(|| text("SerialNumber")),
            optics: number(exif, "FNumber").map(|aperture| Optics {
                aperture,
                sensor_mm,
            }),
        }
    }

    pub fn read(path: &str) -> Self {
        let source = Path::new(path);
        let exif = read_exif_for_query(&get_primary_sidecar_path(source), source);
        Self::from_exif(&exif.unwrap_or_default())
    }

    pub fn model(&self) -> &str {
        &self.name.1
    }

    fn is_same(&self, other: &Self) -> bool {
        !self.name.1.is_empty()
            && self.name == other.name
            && match (&self.serial, &other.serial) {
                (Some(serial), Some(other)) => serial == other,
                _ => true,
            }
    }
}

/// Turns a direction of the upright photo back to the sensor.
fn off_upright(orientation: Orientation, (x, y): (f64, f64)) -> (f64, f64) {
    match orientation {
        Orientation::HorizontalFlip => (-x, y),
        Orientation::Rotate180 => (-x, -y),
        Orientation::VerticalFlip => (x, -y),
        Orientation::Transpose => (y, x),
        Orientation::Rotate90 => (y, -x),
        Orientation::Transverse => (-y, -x),
        Orientation::Rotate270 => (-y, x),
        _ => (x, y),
    }
}

/// How a photo lies on the sensor.
#[derive(Clone, Copy)]
pub(super) struct Exposure {
    pub size: (u32, u32),
    pub orientation: Orientation,
    pub sensor_mm: Option<f64>,
}

impl Exposure {
    fn long_edge(&self) -> f64 {
        self.size.0.max(self.size.1) as f64
    }

    fn short_edge(&self) -> f64 {
        self.size.0.min(self.size.1) as f64
    }

    /// Pixels from the middle of the sensor.
    pub fn on_sensor(&self, (x, y): (f64, f64)) -> (f64, f64) {
        let middle = (self.size.0 as f64 / 2.0, self.size.1 as f64 / 2.0);
        off_upright(self.orientation, (x - middle.0, y - middle.1))
    }

    /// The pixel at this place of the sensor.
    pub fn off_sensor(&self, place: (f64, f64)) -> (f64, f64) {
        let back = match self.orientation {
            Orientation::Rotate90 => Orientation::Rotate270,
            Orientation::Rotate270 => Orientation::Rotate90,
            other => other,
        };
        let (x, y) = off_upright(back, place);
        (x + self.size.0 as f64 / 2.0, y + self.size.1 as f64 / 2.0)
    }

    /// Pixels of `other` per pixel here. A smaller raw size shows the same field with larger pixels;
    /// a crop mode shows a smaller field with the same pixels, and so does another aspect ratio, which
    /// leaves one edge as it is.
    pub fn scale_to(&self, other: &Self) -> f64 {
        let is_crop_mode = self
            .sensor_mm
            .zip(other.sensor_mm)
            .is_some_and(|(here, there)| !(0.85..=1.18).contains(&(there / here)));
        let (long, short) = (
            other.long_edge() / self.long_edge(),
            other.short_edge() / self.short_edge(),
        );
        let is_cut = [long, short].iter().any(|edge| (edge - 1.0).abs() < 0.01);
        match is_crop_mode || is_cut {
            true => 1.0,
            false => long,
        }
    }
}

/// The heal spots of the open photo, in pixels from the middle of its sensor.
struct DustMap {
    camera: Camera,
    exposure: Exposure,
    places: Vec<(f64, f64)>,
}

#[derive(Debug, PartialEq)]
enum Fit {
    Good,
    OtherCamera,
    TooOpen,
    /// No EXIF data: the file is gone or cannot be read. Decoding it gives the reason.
    Unknown,
}

impl DustMap {
    fn fit(&self, camera: &Camera) -> Fit {
        if camera.name.1.is_empty() {
            Fit::Unknown
        } else if !camera.is_same(&self.camera) {
            Fit::OtherCamera
        } else if !camera.optics.is_some_and(|optics| optics.shows_dust()) {
            Fit::TooOpen
        } else {
            Fit::Good
        }
    }

    /// The dust found at one of these places. Each place takes the nearest one.
    fn matching(&self, found: Vec<Dust>, exposure: &Exposure) -> Vec<Dust> {
        let scale = self.exposure.scale_to(exposure);
        let edge = exposure.long_edge();
        let mut found: Vec<Option<Dust>> = found.into_iter().map(Some).collect();
        self.places
            .iter()
            .filter_map(|&(x, y)| {
                let expected = (x * scale, y * scale);
                let reach = edge * DRIFT.0 + DRIFT.1 * 2.0 * expected.0.hypot(expected.1);
                let distance = |dust: &Dust| {
                    let place = exposure.on_sensor((dust.x, dust.y));
                    (place.0 - expected.0).hypot(place.1 - expected.1)
                };
                found
                    .iter_mut()
                    .filter(|dust| dust.as_ref().is_some_and(|dust| distance(dust) <= reach))
                    .min_by(|a, b| {
                        let at = |dust: &Option<Dust>| dust.as_ref().map_or(f64::MAX, distance);
                        at(a).total_cmp(&at(b))
                    })?
                    .take()
            })
            .collect()
    }
}

pub(super) fn strokes(sub_mask: &Value) -> impl Iterator<Item = (f64, f64, f64)> {
    let lines = sub_mask["parameters"]["lines"].as_array();
    lines.into_iter().flatten().flat_map(|line| {
        let radius = line["brushSize"].as_f64().unwrap_or(0.0) / 2.0;
        let points = line["points"].as_array();
        points
            .into_iter()
            .flatten()
            .filter_map(move |point| Some((point["x"].as_f64()?, point["y"].as_f64()?, radius)))
    })
}

fn sub_masks(adjustments: &Value) -> impl Iterator<Item = &Value> {
    let patches = adjustments["aiPatches"].as_array();
    patches
        .into_iter()
        .flatten()
        .filter(|patch| patch["visible"].as_bool() != Some(false))
        .filter_map(|patch| patch["subMasks"].as_array())
        .flatten()
}

/// Middles of the heal spots that are a single dab, in edit coordinates.
fn heal_dabs(adjustments: &Value) -> Vec<(f64, f64)> {
    sub_masks(adjustments)
        .filter(|sub_mask| sub_mask["type"] == "heal")
        .filter_map(|sub_mask| {
            let middle = stroke_anchor([&sub_mask["parameters"]])?;
            strokes(sub_mask)
                .all(|(x, y, radius)| (x - middle.0).hypot(y - middle.1) <= 0.5 * radius)
                .then_some(middle)
        })
        .collect()
}

/// A decoded photo with its edit.
struct Photo<'a> {
    small: SmallPhoto,
    /// Anchors of older strokes are already moved to the present geometry.
    adjustments: &'a Value,
    places: Places,
}

impl<'a> Photo<'a> {
    fn new(image: &DynamicImage, path: &str, adjustments: &'a Value) -> Self {
        Self {
            small: SmallPhoto::new(image, is_raw_file(path)),
            adjustments,
            places: Places::new(adjustments, path, image.dimensions()),
        }
    }

    fn find(&self, optics: &Optics, rules: &Rules) -> Vec<Dust> {
        find_dust(&self.small, optics, rules)
    }

    /// Spots in the visible part of the photo that no brush stroke of an earlier retouch covers.
    fn is_open(&self, dust: &Dust) -> bool {
        let Some((x, y)) = self.places.to_edit((dust.x, dust.y)) else {
            return false;
        };
        let (width, height) = self.places.edit_size();
        let (width, height) = (width as f64, height as f64);
        let is_visible = match crop_in_pixels(&self.adjustments["crop"], width, height) {
            Some(crop) => {
                (crop.x..crop.x + crop.width).contains(&x)
                    && (crop.y..crop.y + crop.height).contains(&y)
            }
            None => (0.0..width).contains(&x) && (0.0..height).contains(&y),
        };
        is_visible
            && !sub_masks(self.adjustments)
                .flat_map(strokes)
                .any(|(px, py, radius)| (px - x).hypot(py - y) <= radius)
    }

    /// Part of the photo the edit shows, in pixels of the small photo.
    fn source_area(&self) -> (i64, i64, i64, i64) {
        let (width, height) = self.small.pixels.dimensions();
        let whole = (0, 0, width as i64, height as i64);
        let (edit_width, edit_height) = self.places.edit_size();
        let crop = crop_in_pixels(
            &self.adjustments["crop"],
            edit_width as f64,
            edit_height as f64,
        );
        let Some(crop) = crop else { return whole };
        let corners: Option<Vec<_>> = [
            (crop.x, crop.y),
            (crop.x + crop.width, crop.y),
            (crop.x, crop.y + crop.height),
            (crop.x + crop.width, crop.y + crop.height),
        ]
        .into_iter()
        .map(|corner| self.places.to_photo(corner))
        .collect();
        let Some(corners) = corners else { return whole };
        let factor = self.small.factor as f64;
        let least = |values: &mut dyn Iterator<Item = f64>| values.fold(f64::MAX, f64::min);
        let most = |values: &mut dyn Iterator<Item = f64>| values.fold(f64::MIN, f64::max);
        (
            ((least(&mut corners.iter().map(|c| c.0)) / factor).ceil() as i64).max(0),
            ((least(&mut corners.iter().map(|c| c.1)) / factor).ceil() as i64).max(0),
            ((most(&mut corners.iter().map(|c| c.0)) / factor).floor() as i64).min(whole.2),
            ((most(&mut corners.iter().map(|c| c.1)) / factor).floor() as i64).min(whole.3),
        )
    }

    /// One heal spot per shadow, as if made by hand. Shadows without a clean source are left out.
    fn heal(&self, dust: &[Dust], all: &[Dust], name: &str) -> Vec<Value> {
        let (width, height) = self.small.pixels.dimensions();
        let search = SearchImage::new(Arc::clone(&self.small.pixels), (width, height), true);
        let area = self.source_area();
        let factor = self.small.factor as f64;
        let anchor = snapshot(self.adjustments);
        let mut mask = GrayImage::new(width, height);
        let mut spots = Vec::with_capacity(dust.len());
        let patches = self.adjustments["aiPatches"].as_array();
        let is_dust = |patch: &&Value| patch["name"].as_str().is_some_and(|n| n.starts_with(name));
        let earlier = patches.map_or(0, |patches| patches.iter().filter(is_dust).count());
        for shadow in dust {
            let brush = shadow.radius / (1.0 - FEATHER);
            let bounds = paint(&mut mask, shadow, brush, factor, 255);
            let source = (0..SOURCE_TRIES).find_map(|variant| {
                let (dx, dy) = find_source_offset(&search, &mask, bounds, area, true, variant)?;
                let (x, y) = (shadow.x + dx as f64 * factor, shadow.y + dy as f64 * factor);
                all.iter()
                    .all(|other| (other.x - x).hypot(other.y - y) > brush + other.radius)
                    .then_some((x, y))
            });
            paint(&mut mask, shadow, brush, factor, 0);
            let placed = source.and_then(|source| {
                Some((
                    self.places.to_edit((shadow.x, shadow.y))?,
                    self.places.to_edit(source)?,
                    self.places.scale_at((shadow.x, shadow.y))?,
                ))
            });
            let Some(((x, y), (source_x, source_y), scale)) = placed else {
                continue;
            };
            spots.push(json!({
                "id": uuid::Uuid::new_v4().to_string(),
                "invert": false,
                "name": format!("{name} {}", earlier + spots.len() + 1),
                "patchData": null,
                "prompt": "",
                "subMasks": [{
                    "id": uuid::Uuid::new_v4().to_string(),
                    "invert": false,
                    "mode": "additive",
                    "opacity": 100,
                    "type": "heal",
                    "visible": true,
                    "parameters": {
                        "anchor": anchor,
                        "lines": [{
                            "brushSize": 2.0 * brush * scale,
                            "feather": FEATHER,
                            "points": [{ "x": x, "y": y }],
                            "tool": "brush",
                        }],
                        "sourceX": source_x,
                        "sourceY": source_y,
                    },
                }],
                "visible": true,
            }));
        }
        spots
    }
}

fn paint(
    mask: &mut GrayImage,
    dust: &Dust,
    radius: f64,
    factor: f64,
    value: u8,
) -> (usize, usize, usize, usize) {
    let (x, y, radius) = (dust.x / factor, dust.y / factor, (radius / factor).max(1.0));
    let (width, height) = mask.dimensions();
    let range = |middle: f64, size: u32| {
        let last = size.saturating_sub(1) as f64;
        (
            (middle - radius).floor().clamp(0.0, last) as u32,
            (middle + radius).floor().clamp(0.0, last) as u32,
        )
    };
    let ((x0, x1), (y0, y1)) = (range(x, width), range(y, height));
    for py in y0..=y1 {
        for px in x0..=x1 {
            if (px as f64 + 0.5 - x).hypot(py as f64 + 0.5 - y) <= radius {
                mask.put_pixel(px, py, Luma([value]));
            }
        }
    }
    (x0 as usize, x1 as usize, y0 as usize, y1 as usize)
}

fn orientation_of(path: &str, settings: &AppSettings) -> Orientation {
    crate::decode::image_loader::still_frame(Path::new(path), settings)
        .and_then(|(_, orientation)| Orientation::from_u16(orientation))
        .unwrap_or(Orientation::Normal)
}

fn open_photo(state: &State<'_, AppState>) -> Result<LoadedImage, String> {
    let loaded = state.original_image.lock().unwrap().clone();
    loaded
        .filter(|image| !image.footage)
        .ok_or_else(|| "No original image loaded".to_string())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FoundDust {
    patches: Vec<Value>,
    /// Open enough that dust would not show, or the photo does not name its f-number.
    is_too_open: bool,
}

/// Heal spots for the dust in the open photo.
#[tauri::command]
pub async fn find_dust_spots(
    mut js_adjustments: Value,
    name: String,
    state: State<'_, AppState>,
) -> Result<FoundDust, String> {
    let loaded = open_photo(&state)?;
    tauri::async_runtime::spawn_blocking(move || {
        let path = loaded.lens_path();
        let optics = Camera::read(path).optics.filter(Optics::shows_dust);
        let Some(optics) = optics else {
            return FoundDust {
                patches: Vec::new(),
                is_too_open: true,
            };
        };
        resolve_anchors(&mut js_adjustments, None, path, loaded.image.dimensions());
        let photo = Photo::new(&loaded.image, path, &js_adjustments);
        let all = photo.find(&optics, &SEARCH);
        let dust: Vec<Dust> = all.iter().copied().filter(|d| photo.is_open(d)).collect();
        FoundDust {
            patches: photo.heal(&dust, &all, &name),
            is_too_open: false,
        }
    })
    .await
    .map_err(|e| e.to_string())
}

#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DustReport {
    photos: usize,
    spots: usize,
    other_camera: usize,
    unsaved: Vec<crate::library::sidecars::UnsavedPhoto>,
}

/// Heals the open photo's heal spots in other photos of the same camera, where dust really shows.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn heal_dust_in_paths(
    mut js_adjustments: Value,
    name: String,
    paths: Vec<String>,
    batches: Option<Vec<BatchMark>>,
    on_written: Option<JavaScriptChannelId>,
    webview: Webview,
    state: State<'_, AppState>,
    app_handle: AppHandle,
) -> Result<DustReport, String> {
    let loaded = open_photo(&state)?;
    let settings = load_settings(app_handle.clone()).unwrap_or_default();
    let map = tauri::async_runtime::spawn_blocking(move || {
        let path = loaded.lens_path();
        let size = loaded.image.dimensions();
        resolve_anchors(&mut js_adjustments, None, path, size);
        let camera = Camera::read(path);
        let exposure = Exposure {
            size,
            orientation: orientation_of(path, &settings),
            sensor_mm: camera.optics.and_then(|optics| optics.sensor_mm),
        };
        let places = Places::new(&js_adjustments, path, size);
        DustMap {
            places: heal_dabs(&js_adjustments)
                .into_iter()
                .filter_map(|dab| Some(exposure.on_sensor(places.to_photo(dab)?)))
                .collect(),
            camera,
            exposure,
        }
    })
    .await
    .map_err(|e| e.to_string())?;
    // Decoding a photo takes seconds, its EXIF data almost nothing.
    let (map, paths, other_camera) = tauri::async_runtime::spawn_blocking(move || {
        let mut other_camera = 0;
        let paths: Vec<String> = paths
            .into_iter()
            .filter(|path| {
                let source = parse_virtual_path(path).0;
                match map.fit(&Camera::read(&source.to_string_lossy())) {
                    Fit::OtherCamera => other_camera += 1,
                    Fit::TooOpen => {}
                    Fit::Good | Fit::Unknown => return true,
                }
                false
            })
            .collect();
        (map, paths, other_camera)
    })
    .await
    .map_err(|e| e.to_string())?;
    let report = Arc::new(Mutex::new(DustReport {
        other_camera,
        ..Default::default()
    }));
    let counted = Arc::clone(&report);
    let unsaved = crate::library::sidecars::update_sidecars_from_images(
        paths,
        batches,
        on_written.map(|id| id.channel_on(webview)),
        app_handle,
        "dust spots",
        false,
        move |image, path, settings, adjustments| {
            let camera = Camera::read(path);
            if !camera.is_same(&map.camera) {
                counted.lock().unwrap().other_camera += 1;
                return false;
            }
            let Some(optics) = camera.optics.filter(Optics::shows_dust) else {
                return false;
            };
            let patches = dust_patches(image, path, settings, adjustments, (&map, &optics, &name));
            if patches.is_empty() {
                return false;
            }
            let mut counts = counted.lock().unwrap();
            counts.photos += 1;
            counts.spots += patches.len();
            match adjustments["aiPatches"].as_array_mut() {
                Some(earlier) => earlier.extend(patches),
                None => adjustments["aiPatches"] = Value::Array(patches),
            }
            true
        },
    )
    .await?;
    let counted = report.lock().unwrap().clone();
    Ok(DustReport { unsaved, ..counted })
}

fn dust_patches(
    image: &DynamicImage,
    path: &str,
    settings: &AppSettings,
    adjustments: &Value,
    (map, optics, name): (&DustMap, &Optics, &str),
) -> Vec<Value> {
    let mut resolved = adjustments.clone();
    resolve_anchors(&mut resolved, None, path, image.dimensions());
    let photo = Photo::new(image, path, &resolved);
    let exposure = Exposure {
        size: image.dimensions(),
        orientation: orientation_of(path, settings),
        sensor_mm: optics.sensor_mm,
    };
    let all = photo.find(optics, &EXPECTED);
    let mut dust = map.matching(all.clone(), &exposure);
    dust.retain(|shadow| photo.is_open(shadow));
    photo.heal(&dust, &all, name)
}

#[cfg(test)]
#[path = "rapidroom_dust_tests.rs"]
mod tests;
