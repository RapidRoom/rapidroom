//! Where a photo was taken, as set in the app (#649). `Meta::gps` wins over the file's own GPS.
//! `Meta::cleared` lists `gps` when the coordinates have to leave the `.xmp`, and `FILE_GPS` when
//! the user removed the location, so that the file's own GPS stays hidden as well.

use crate::library::file_ops::ensure_card_writable_for_paths;
use crate::library::sidecars::{UnsavedPhoto, ensure_online, parse_virtual_path, save_each};
use crate::metadata::exif_processing::read_exif_for_query;
use crate::metadata::sidecar::{Gps, ImageMetadata, Meta, still_there, update_sidecar_if};
use crate::metadata::xmp::{load_shown, try_load_shown};
use crate::video::metadata::dms;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, PoisonError};

pub const FILE_GPS: &str = "file_gps";

/// About eleven metres. An altitude and the other GPS values of the file still fit this place.
const SAME_PLACE: f64 = 1e-4;
/// About one metre: the same coordinates, rounded by another program.
const SAME_GPS: f64 = 1e-5;

/// What the `.rrdata` says, without the file's own GPS.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
pub struct OwnLocation {
    pub gps: Option<Gps>,
    pub removed: bool,
}

#[derive(Serialize, Debug, Clone, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ShownLocation {
    pub gps: Option<Gps>,
    /// Also when an `.xmp` repeats the GPS of the file.
    pub from_file: bool,
    pub removed: bool,
}

pub fn is_removed(meta: &Meta) -> bool {
    meta.gps.is_none() && meta.cleared.iter().any(|name| name == FILE_GPS)
}

/// For the library index: what the sidecars say about the location, without the file.
pub fn own_answer(meta: &Meta) -> Option<bool> {
    if meta.gps.is_some() {
        Some(true)
    } else {
        is_removed(meta).then_some(false)
    }
}

/// `cleared` is made new from the fields of the `.xmp` with every change, and has no `FILE_GPS`.
pub fn keep_removed(meta: &Meta, cleared: &mut Vec<String>) {
    if is_removed(meta) && !cleared.iter().any(|name| name == FILE_GPS) {
        cleared.push(FILE_GPS.to_string());
    }
}

fn within(limit: f64, a: (f64, f64), b: (f64, f64)) -> bool {
    let around = (a.1 - b.1).abs();
    (a.0 - b.0).abs() < limit && around.min(360.0 - around) < limit
}

pub fn same_place(a: (f64, f64), b: (f64, f64)) -> bool {
    within(SAME_PLACE, a, b)
}

/// Lightroom writes the file's own GPS to every `.xmp`. That is not a new place.
pub fn repeats_removed(gps: &Gps, current: &ImageMetadata, sidecar: &Path) -> bool {
    is_removed(&current.meta)
        && file_gps(current, &sidecar.with_extension(""), sidecar)
            .is_some_and(|file| same_place((gps.lat, gps.lon), (file.lat, file.lon)))
}

/// What a photo made from `path` starts with.
pub fn own_location(path: &str) -> OwnLocation {
    let (source, sidecar) = parse_virtual_path(path);
    own(&load_shown(&source, &sidecar, false).meta)
}

fn own(meta: &Meta) -> OwnLocation {
    OwnLocation {
        gps: meta.gps.clone(),
        removed: is_removed(meta),
    }
}

pub fn store(meta: &mut Meta, location: &OwnLocation) {
    meta.gps = location.gps.clone();
    meta.cleared.retain(|name| name != FILE_GPS);
    if location.removed && meta.gps.is_none() {
        meta.cleared.push(FILE_GPS.to_string());
    }
}

/// `48 deg 8 min 13.8 sec`, as the EXIF readers and the video probe write it.
fn degrees(text: &str) -> Option<f64> {
    let mut parts = text.split_whitespace();
    let mut value = 0.0;
    for (unit, share) in [("deg", 1.0), ("min", 60.0), ("sec", 3600.0)] {
        value += parts.next()?.parse::<f64>().ok()? / share;
        if parts.next()? != unit {
            return None;
        }
    }
    value.is_finite().then_some(value)
}

pub fn exif_gps(exif: &HashMap<String, String>) -> Option<Gps> {
    let axis = |name: &str, negative: &str| {
        let value = degrees(exif.get(name)?)?;
        let side = exif.get(&format!("{name}Ref"))?.trim();
        Some(if side.eq_ignore_ascii_case(negative) {
            -value
        } else {
            value
        })
    };
    let (lat, lon) = (axis("GPSLatitude", "S")?, axis("GPSLongitude", "W")?);
    let below = exif
        .get("GPSAltitudeRef")
        .is_some_and(|side| side.trim() == "1" || side.contains("below"));
    let alt = exif
        .get("GPSAltitude")
        .and_then(|text| text.split_whitespace().next()?.parse::<f64>().ok())
        .filter(|alt| alt.is_finite())
        .map(|alt| if below { -alt.abs() } else { alt });
    // Cameras without a fix write zeros.
    checked(&Gps { lat, lon, alt })
        .ok()
        .filter(|gps| (gps.lat, gps.lon) != (0.0, 0.0))
}

/// Some programs write a place only to the XMP inside a JPEG. It is the file's own GPS as well.
pub fn fill_from_xmp(exif: &mut HashMap<String, String>, packet: &str) {
    let Some(gps) = crate::metadata::xmp::rapidroom::gps_in(packet)
        .and_then(|gps| checked(&gps).ok())
        .filter(|gps| (gps.lat, gps.lon) != (0.0, 0.0))
    else {
        return;
    };
    let side = |value: f64, sides: [&str; 2]| sides[usize::from(value < 0.0)].to_string();
    let mut put = |name: &str, value: String| exif.insert(name.to_string(), value);
    put("GPSLatitude", dms(gps.lat));
    put("GPSLatitudeRef", side(gps.lat, ["N", "S"]));
    put("GPSLongitude", dms(gps.lon));
    put("GPSLongitudeRef", side(gps.lon, ["E", "W"]));
    if let Some(alt) = gps.alt {
        put("GPSAltitude", format!("{} m", alt.abs()));
        put("GPSAltitudeRef", side(alt, ["0", "1"]));
    }
}

fn file_gps(metadata: &ImageMetadata, source: &Path, sidecar: &Path) -> Option<Gps> {
    exif_gps(file_exif(metadata, source, sidecar)?.as_ref())
}

/// Reads only: no sidecar or cache is written.
pub(super) fn file_exif<'a>(
    metadata: &'a ImageMetadata,
    source: &Path,
    sidecar: &Path,
) -> Option<Cow<'a, HashMap<String, String>>> {
    if let Some(exif) = metadata.exif.as_ref().filter(|exif| !exif.is_empty()) {
        return Some(Cow::Borrowed(exif));
    }
    if crate::decode::formats::is_video_file(source) {
        let clip = crate::video::ffmpeg::probe(source).ok()?;
        return Some(Cow::Owned(clip.as_exif()));
    }
    read_exif_for_query(sidecar, source).map(Cow::Owned)
}

fn shown(path: &str) -> ShownLocation {
    let (source, sidecar) = parse_virtual_path(path);
    let metadata = load_shown(&source, &sidecar, false);
    shown_with(&metadata.meta, || file_gps(&metadata, &source, &sidecar))
}

pub(super) fn shown_with(meta: &Meta, file: impl FnOnce() -> Option<Gps>) -> ShownLocation {
    let OwnLocation { gps, removed } = own(meta);
    if removed {
        return ShownLocation {
            removed,
            ..Default::default()
        };
    }
    let file = file();
    ShownLocation {
        from_file: file.as_ref().is_some_and(|file| {
            gps.as_ref()
                .is_none_or(|gps| within(SAME_GPS, (gps.lat, gps.lon), (file.lat, file.lon)))
        }),
        gps: gps.or(file),
        removed: false,
    }
}

/// Rounded as in the `.xmp`, or the next sync would see another place.
fn checked(gps: &Gps) -> Result<Gps, String> {
    let round = |value: f64, scale: f64| (value * scale).round() / scale;
    let alt = gps.alt.unwrap_or(0.0);
    if !(-90.0..=90.0).contains(&gps.lat)
        || !(-180.0..=180.0).contains(&gps.lon)
        || !alt.is_finite()
    {
        return Err(format!("Not a location: {}, {}", gps.lat, gps.lon));
    }
    Ok(Gps {
        lat: round(gps.lat, 1e7),
        lon: round(gps.lon, 1e7),
        alt: gps.alt.map(|alt| round(alt, 100.0)),
    })
}

/// What to store for a photo, or `None` when it already has it.
fn wanted(shown: &ShownLocation, gps: Option<&Gps>) -> Option<OwnLocation> {
    let Some(gps) = gps else {
        return shown.gps.is_some().then_some(OwnLocation {
            gps: None,
            removed: true,
        });
    };
    let mut gps = gps.clone();
    if let Some(old) = &shown.gps {
        if gps.alt.is_none() && same_place((gps.lat, gps.lon), (old.lat, old.lon)) {
            gps.alt = old.alt;
        }
        if gps == *old {
            return None;
        }
    }
    Some(OwnLocation {
        gps: Some(gps),
        removed: false,
    })
}

/// Whether a location is still the same one, also after another program rounded it or left out the
/// altitude. An altitude that is new is a change.
fn is_same(now: &OwnLocation, before: &OwnLocation) -> bool {
    let is_near = |now: f64, before: Option<f64>| before.is_some_and(|alt| (now - alt).abs() < 1.0);
    now.removed == before.removed
        && match (&now.gps, &before.gps) {
            (Some(now), Some(before)) => {
                within(SAME_GPS, (now.lat, now.lon), (before.lat, before.lon))
                    && now.alt.is_none_or(|alt| is_near(alt, before.alt))
            }
            (now, before) => now.is_none() && before.is_none(),
        }
}

/// Answers with what the photo had. If that is not `expected`, nothing changes and the answer is
/// `None`: another program or computer can write right before this does.
fn write_if(
    path: &str,
    location: &OwnLocation,
    expected: impl FnOnce(&Meta) -> bool,
) -> Result<Option<OwnLocation>, String> {
    let (source, sidecar) = parse_virtual_path(path);
    crate::metadata::xmp::adopt_changes(&source, &sidecar);
    let mut before = None;
    update_sidecar_if(&sidecar, &source, None, |metadata| {
        if !expected(&metadata.meta) {
            return false;
        }
        before = Some(own(&metadata.meta));
        store(&mut metadata.meta, location);
        true
    })
    .map_err(|error| format!("{path}: {error}"))?;
    Ok(before)
}

fn write(path: &str, location: &OwnLocation) -> Result<OwnLocation, String> {
    write_if(path, location, |_| true).map(Option::unwrap_or_default)
}

/// Writes all photos that are still there or none. Keep the exact location written, including
/// altitude inherited from the photo, for the same guarded Undo as Set Location From.
fn write_all(
    locations: HashMap<String, OwnLocation>,
) -> Result<HashMap<String, PlaceRestore>, String> {
    let paths: Vec<String> = locations.keys().cloned().collect();
    ensure_online(&paths)?;
    ensure_card_writable_for_paths(&paths)?;
    let results: Vec<_> = still_there(&paths)?
        .into_par_iter()
        .map(|path| {
            let from = locations[&path].clone();
            write(&path, &from).map(|to| (path, PlaceRestore { from, to }))
        })
        .collect();
    let failed = results
        .iter()
        .find_map(|result| result.as_ref().err().cloned());
    let steps: HashMap<_, _> = results.into_iter().flatten().collect();
    let Some(error) = failed else {
        return Ok(steps);
    };
    for (path, step) in &steps {
        if let Err(error) = write_if(path, &step.to, |meta| is_same(&own(meta), &step.from)) {
            log::error!("Could not take back a location: {error}");
        }
    }
    Err(error)
}

/// A place for a photo that was shown with the location `seen`.
#[derive(Deserialize, Debug)]
pub struct Place {
    gps: Gps,
    seen: OwnLocation,
}

/// What `place_photos` changed, for `restore_places`.
#[derive(Serialize, Debug, Default)]
pub struct Placed {
    before: HashMap<String, OwnLocation>,
    after: HashMap<String, OwnLocation>,
    /// They got another location since they were shown, and keep it.
    changed: Vec<String>,
    unsaved: Vec<UnsavedPhoto>,
}

/// Each photo its own place. One that can't be saved does not keep the others from theirs.
fn place(places: &HashMap<String, Place>) -> Result<Placed, String> {
    let paths: Vec<String> = places.keys().cloned().collect();
    ensure_online(&paths)?;
    ensure_card_writable_for_paths(&paths)?;
    let placed = Mutex::new(Placed::default());
    let unsaved = save_each(&still_there(&paths)?, |path| {
        let Place { gps, seen } = &places[path];
        let (source, sidecar) = parse_virtual_path(path);
        // Edits that can't be read do not say that the location changed.
        let metadata =
            try_load_shown(&source, &sidecar, false).map_err(|error| format!("{path}: {error}"))?;
        let file = file_gps(&metadata, &source, &sidecar);
        let now = |meta: &Meta| shown_with(meta, || file.clone());
        let is_seen = |ShownLocation { gps, removed, .. }: ShownLocation| {
            is_same(&OwnLocation { gps, removed }, seen)
        };
        let shown = now(&metadata.meta);
        let old = if is_seen(shown.clone()) {
            let Some(location) = wanted(&shown, Some(&checked(gps)?)) else {
                return Ok(());
            };
            write_if(path, &location, |meta| is_seen(now(meta)))?.map(|old| (old, location))
        } else {
            None
        };
        let mut placed = placed.lock().unwrap_or_else(PoisonError::into_inner);
        match old {
            Some((before, after)) => {
                placed.before.insert(path.clone(), before);
                placed.after.insert(path.clone(), after);
            }
            None => placed.changed.push(path.clone()),
        }
        Ok(())
    })?;
    let mut placed = placed.into_inner().unwrap_or_else(PoisonError::into_inner);
    placed.changed.sort();
    Ok(Placed { unsaved, ..placed })
}

/// One photo of an undo or redo: what the step left, and what the photo gets back.
#[derive(Serialize, Deserialize, Debug)]
pub struct PlaceRestore {
    from: OwnLocation,
    to: OwnLocation,
}

#[derive(Serialize, Debug, Default)]
pub struct PlacesRestored {
    restored: Vec<String>,
    /// With another location since: they keep it.
    changed: Vec<String>,
    unsaved: Vec<UnsavedPhoto>,
}

fn restore(steps: &HashMap<String, PlaceRestore>) -> Result<PlacesRestored, String> {
    let paths: Vec<String> = steps.keys().cloned().collect();
    ensure_online(&paths)?;
    ensure_card_writable_for_paths(&paths)?;
    let answer = Mutex::new(PlacesRestored::default());
    let unsaved = save_each(&still_there(&paths)?, |path| {
        let PlaceRestore { from, to } = &steps[path];
        let (source, sidecar) = parse_virtual_path(path);
        let metadata =
            try_load_shown(&source, &sidecar, false).map_err(|error| format!("{path}: {error}"))?;
        // An `.xmp` that repeats the GPS of the file is no new place.
        let is_files_own = |meta: &Meta| {
            *from == OwnLocation::default()
                && shown_with(meta, || file_gps(&metadata, &source, &sidecar)).from_file
        };
        let is_expected = |meta: &Meta| is_same(&own(meta), from) || is_files_own(meta);
        let is_restored = is_expected(&metadata.meta) && write_if(path, to, is_expected)?.is_some();
        let mut answer = answer.lock().unwrap_or_else(PoisonError::into_inner);
        match is_restored {
            true => answer.restored.push(path.clone()),
            false => answer.changed.push(path.clone()),
        }
        Ok(())
    })?;
    let mut answer = answer.into_inner().unwrap_or_else(PoisonError::into_inner);
    answer.changed.sort();
    Ok(PlacesRestored { unsaved, ..answer })
}

pub(super) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn load_locations_for_paths(
    paths: Vec<String>,
) -> Result<HashMap<String, ShownLocation>, String> {
    blocking(move || {
        Ok(paths
            .into_par_iter()
            .map(|path| {
                let location = shown(&path);
                (path, location)
            })
            .collect())
    })
    .await
}

/// Sets the location, or removes it without `gps`. Answers with the steps for `restore_places`.
#[tauri::command]
pub async fn set_location_for_paths(
    paths: Vec<String>,
    gps: Option<Gps>,
) -> Result<HashMap<String, PlaceRestore>, String> {
    blocking(move || {
        ensure_online(&paths)?;
        let gps = gps.as_ref().map(checked).transpose()?;
        let changed = paths
            .into_par_iter()
            .filter_map(|path| {
                let location = wanted(&shown(&path), gps.as_ref())?;
                Some((path, location))
            })
            .collect();
        write_all(changed)
    })
    .await
}

/// A place for each photo, from "Set Location From…" (#1225).
#[tauri::command]
pub async fn place_photos(places: HashMap<String, Place>) -> Result<Placed, String> {
    blocking(move || place(&places)).await
}

/// Undo and redo of all location commands.
#[tauri::command]
pub async fn restore_places(
    steps: HashMap<String, PlaceRestore>,
) -> Result<PlacesRestored, String> {
    blocking(move || restore(&steps)).await
}

#[cfg(test)]
#[path = "rapidroom_location_tests.rs"]
mod tests;
