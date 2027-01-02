//! What "Set Location From…" starts from (#1225): when photos were taken, where those with a place
//! were taken, and the points of GPX files. Nothing here writes.

use super::rapidroom_location::{blocking, exif_gps, file_exif, shown_with};
use crate::decode::formats::{is_supported_image_file, is_video_file};
use crate::library::capture_dates::{
    effective_capture, folder_capture_shift, photo_capture_override,
};
use crate::library::file_ops::is_cloud_placeholder;
use crate::library::sidecars::parse_virtual_path;
use crate::metadata::exif_processing::{creation_datetime_with_offset, recorded_capture_offset};
use crate::metadata::sidecar::{Gps, load_sidecar_unlocked};
use crate::metadata::xmp::load_shown;
use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, TimeDelta, Utc};
use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};
use rayon::prelude::*;
use serde::Serialize;
use std::collections::HashMap;
use std::path::Path;
use tauri::AppHandle;

/// A correction by hand that is smaller than this sets the clock, and not another time zone.
const SAME_ZONE: TimeDelta = TimeDelta::hours(1);
/// A day with one point each second is about 15 MB.
const LONGEST_GPX: u64 = 256 << 20;

/// Times are seconds since 1970. `clock` is what the camera's clock showed, read as if it was UTC.
#[derive(Serialize, Debug, Clone, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PhotoMoment {
    pub path: String,
    /// Known only with a recorded time zone or the time of the GPS.
    pub utc: Option<i64>,
    pub clock: Option<i64>,
    /// The moment if the clock was set to the time zone of this computer.
    pub here: Option<i64>,
    /// What RapidRoom shows; for a source what the file says, also when it got another place here.
    pub gps: Option<Gps>,
    /// The file itself has a place, and the user did not remove it.
    pub in_file: bool,
    /// The user took the place away.
    pub is_removed: bool,
    /// The file can't be read now.
    pub is_away: bool,
}

/// `2024:11:05` and `08:15:23.5`, which is always UTC.
fn gps_time(exif: &HashMap<String, String>) -> Option<DateTime<Utc>> {
    let numbers = |name: &str| -> Option<Vec<f64>> {
        exif.get(name)?
            .split(|c: char| !c.is_ascii_digit() && c != '.')
            .filter(|part| !part.is_empty())
            .map(|part| part.parse().ok())
            .collect()
    };
    let (date, time) = (numbers("GPSDateStamp")?, numbers("GPSTimeStamp")?);
    let (&[year, month, day], &[hour, minute, second]) = (&date[..], &time[..]) else {
        return None;
    };
    let date = NaiveDate::from_ymd_opt(year as i32, month as u32, day as u32)?;
    let time = NaiveTime::from_hms_opt(hour as u32, minute as u32, second as u32)?;
    Some(date.and_time(time).and_utc())
}

/// The time the library shows. One that the user corrected by hours counts as the local time of the
/// place: the recorded zone may be just what was wrong.
fn times(
    exif: &HashMap<String, String>,
    corrected: Option<&str>,
    shift_minutes: i32,
) -> (Option<DateTime<Utc>>, Option<NaiveDateTime>) {
    let recorded = effective_capture(exif, None, 0);
    let Some(capture) = effective_capture(exif, corrected, shift_minutes) else {
        return (gps_time(exif), None);
    };
    let keeps_zone = recorded.is_some_and(|old| (old.wall - capture.wall).abs() < SAME_ZONE);
    let utc = if !keeps_zone {
        None
    } else if recorded_capture_offset(exif).is_some() {
        Some(capture.instant)
    } else {
        gps_time(exif)
    };
    (utc, Some(capture.wall))
}

fn moment(path: &str, is_source: bool, shifts: Option<&HashMap<String, i32>>) -> PhotoMoment {
    let (source, sidecar) = parse_virtual_path(path);
    let found = PhotoMoment {
        path: path.to_string(),
        ..Default::default()
    };
    if is_cloud_placeholder(&source) || !source.is_file() {
        return PhotoMoment {
            is_away: true,
            ..found
        };
    }
    // The photos of another folder are only looked at: an `.xmp` there is not taken over.
    let metadata = if is_source {
        load_sidecar_unlocked(&sidecar)
    } else {
        load_shown(&source, &sidecar, false)
    };
    let exif = file_exif(&metadata, &source, &sidecar);
    if exif.is_none() && std::fs::File::open(&source).is_err() {
        return PhotoMoment {
            is_away: true,
            ..found
        };
    }
    let exif = exif.unwrap_or_default();
    let recorded = exif_gps(&exif);
    let location = shown_with(&metadata.meta, || recorded.clone());
    let (utc, wall) = times(
        &exif,
        photo_capture_override(&source).as_deref(),
        folder_capture_shift(&source, shifts),
    );
    // A clip without a zone can have any time: that of the camera, of this computer, or UTC.
    let (utc, wall) = match is_video_file(&source) && utc.is_none() {
        true => (None, None),
        false => (utc, wall),
    };
    PhotoMoment {
        utc: utc.map(|utc| utc.timestamp()),
        clock: wall.map(|wall| wall.and_utc().timestamp()),
        here: wall.map(|wall| creation_datetime_with_offset(wall, None).timestamp()),
        in_file: !location.removed && recorded.is_some(),
        is_removed: location.removed,
        gps: match is_source && !location.removed {
            true => recorded,
            false => location.gps,
        },
        ..found
    }
}

/// `is_source`: these are the photos to take places from.
#[tauri::command]
pub async fn read_photo_moments(
    paths: Vec<String>,
    is_source: bool,
    app_handle: AppHandle,
) -> Result<Vec<PhotoMoment>, String> {
    let settings = crate::app::settings::load_settings(app_handle).unwrap_or_default();
    blocking(move || {
        let shifts = settings.folder_capture_time_shift_minutes.as_ref();
        Ok(paths
            .par_iter()
            .map(|path| moment(path, is_source, shifts))
            .collect())
    })
    .await
}

/// The photos in a folder and below it, without hidden folders and the bins of a NAS.
fn photos_below(folder: &Path) -> Result<Vec<String>, String> {
    std::fs::read_dir(folder).map_err(|error| format!("{}: {error}", folder.display()))?;
    let is_shown = |entry: &walkdir::DirEntry| {
        entry.depth() == 0
            || !entry
                .file_name()
                .to_string_lossy()
                .starts_with(['.', '#', '@', '$'])
    };
    Ok(walkdir::WalkDir::new(folder)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(is_shown)
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_file() && is_supported_image_file(entry.path()))
        .map(|entry| entry.path().to_string_lossy().into_owned())
        .collect())
}

#[tauri::command]
pub async fn list_photos_below(folder: String) -> Result<Vec<String>, String> {
    blocking(move || photos_below(Path::new(&folder))).await
}

/// Seconds since 1970, latitude, longitude, height, and a number for the track segment.
type TrackPoint = (i64, f64, f64, Option<f64>, usize);

#[derive(Serialize, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Track {
    points: Vec<TrackPoint>,
    /// Points that have no time, or no place on Earth.
    left_out: usize,
}

/// The standard asks for UTC. Some loggers leave the `Z` out.
fn gpx_time(text: &str) -> Option<i64> {
    let text = text.trim();
    DateTime::parse_from_rfc3339(text)
        .map(|time| time.timestamp())
        .ok()
        .or_else(|| {
            NaiveDateTime::parse_from_str(text, "%Y-%m-%dT%H:%M:%S%.f")
                .ok()
                .map(|time| time.and_utc().timestamp())
        })
}

fn track_place(point: &BytesStart) -> Option<(f64, f64)> {
    let number = |name: &str| -> Option<f64> {
        let value = point.try_get_attribute(name).ok()??.value;
        value.trim().parse().ok()
    };
    let (lat, lon) = (number("lat")?, number("lon")?);
    let is_on_earth = (-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon);
    // Without a fix, some loggers write zeros.
    (is_on_earth && (lat, lon) != (0.0, 0.0)).then_some((lat, lon))
}

/// GPX 1.0 and 1.1. Only the track points: a waypoint's time is often when it was typed in, and a
/// route is a plan. The reader loads nothing from elsewhere and leaves entities as they are.
fn read_track(gpx: &str, track: &mut Track) -> Result<(), String> {
    let mut reader = Reader::from_str(gpx);
    let mut open: Vec<String> = Vec::new();
    let mut is_gpx = false;
    let mut segment = track.points.last().map_or(0, |point| point.4);
    let mut place = None;
    let (mut time, mut height) = (String::new(), String::new());
    loop {
        let event = match reader.read_event() {
            // The file ends inside a tag.
            Err(quick_xml::Error::Syntax(_)) if is_gpx => break,
            event => event.map_err(|error| error.to_string())?,
        };
        match event {
            Event::Start(tag) => {
                let name = tag.local_name().as_ref().to_string();
                if open.is_empty() {
                    is_gpx = name == "gpx";
                }
                match name.as_str() {
                    // A new file starts with one as well.
                    "trkseg" => segment += 1,
                    "trkpt" => {
                        place = track_place(&tag);
                        time.clear();
                        height.clear();
                    }
                    _ => {}
                }
                open.push(name);
            }
            Event::Empty(tag) if tag.local_name().as_ref() == "trkpt" => track.left_out += 1,
            Event::Text(text) => {
                // A recorder's own data inside a point can have a time as well.
                if let [.., parent, name] = &open[..]
                    && parent == "trkpt"
                {
                    match name.as_str() {
                        "time" => time.push_str(&text),
                        "ele" => height.push_str(&text),
                        _ => {}
                    }
                }
            }
            Event::End(_) => {
                if open.pop().is_some_and(|name| name == "trkpt") {
                    match (place.take(), gpx_time(&time)) {
                        (Some((lat, lon)), Some(time)) => {
                            let height = height.trim().parse().ok().filter(|h: &f64| h.is_finite());
                            track.points.push((time, lat, lon, height, segment));
                        }
                        _ => track.left_out += 1,
                    }
                }
            }
            // The recorder was switched off in the middle of a point: what is there counts.
            Event::Eof => break,
            _ => {}
        }
    }
    if is_gpx {
        Ok(())
    } else {
        Err("This is not a GPX file".to_string())
    }
}

/// Only names and comments can have letters beyond ASCII, so one that can't be read does no harm.
fn gpx_text(path: &Path) -> Result<String, String> {
    let size = std::fs::metadata(path).map_err(|error| error.to_string())?;
    if size.len() > LONGEST_GPX {
        return Err("The file is too large".to_string());
    }
    let bytes = std::fs::read(path).map_err(|error| error.to_string())?;
    // Some programs on Windows write UTF-16.
    let wide = match bytes[..] {
        [0xFF, 0xFE, ..] => u16::from_le_bytes,
        [0xFE, 0xFF, ..] => u16::from_be_bytes,
        _ => return Ok(String::from_utf8_lossy(&bytes).into_owned()),
    };
    let units = bytes[2..].as_chunks::<2>().0.iter().map(|unit| wide(*unit));
    Ok(char::decode_utf16(units)
        .map(|unit| unit.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect())
}

fn read_tracks(paths: &[String]) -> Result<Track, String> {
    let mut track = Track::default();
    for path in paths {
        let path = Path::new(path);
        gpx_text(path)
            .and_then(|gpx| read_track(&gpx, &mut track))
            .map_err(|error| {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                format!("{name}: {error}")
            })?;
    }
    Ok(track)
}

#[tauri::command]
pub async fn read_gpx_points(paths: Vec<String>) -> Result<Track, String> {
    blocking(move || read_tracks(&paths)).await
}

#[cfg(test)]
#[path = "rapidroom_places_tests.rs"]
mod tests;
