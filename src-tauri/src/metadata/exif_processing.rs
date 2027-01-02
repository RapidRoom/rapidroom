use std::collections::HashMap;
use std::fs;
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::decode::formats::is_raw_file;
use crate::decode::rapidroom_image_loader::{RawBytes, RawFile};
use crate::library::file_ops;
use crate::metadata::exif_cache::{
    get_exif_from_rrcache, get_file_stamp, query_cached_exif, read_cached_exif_read_only,
    save_exif_to_rrcache,
};
use crate::metadata::rapidroom_sidecar::{
    forget_unwritten_refresh, remember_unwritten_refresh, unwritten_refresh,
};
use crate::metadata::sidecar::{
    ImageMetadata, get_primary_sidecar_path, load_primary_metadata, load_sidecar_unlocked,
    update_primary_metadata,
};
use chrono::{DateTime, FixedOffset, Local, LocalResult, NaiveDateTime, TimeZone, Utc};
use exif::{Exif, In, Value};
use rawler::decoders::RawMetadata;
use rawler::lens::LensDescription;
#[path = "rapidroom_exif_processing.rs"]
mod rapidroom_exif_processing;
use rapidroom_exif_processing::*;
pub(crate) use rapidroom_exif_processing::{
    creation_datetime_with_offset, current_exif, on_camera_clock, query_exif, read_exif_data_in,
    read_exif_for_export, read_exif_in, read_exposure_settings_in, read_raw_metadata_in,
    read_source_exif, sony_correction_metadata_in,
};
pub use rapidroom_exif_processing::{
    parse_capture_offset, read_exif_for_query, read_rrexif_sidecar_read_only,
    recorded_capture_offset, resolve_rating, try_embedded_rating, try_get_exif_creation_date,
};
#[cfg(test)]
pub use rapidroom_exif_processing::{
    read_embedded_rating, read_image_rating, sony_correction_metadata,
};

fn clean_creation_datetime_str(s: &str) -> &str {
    s.trim().trim_matches('"').trim_matches('\'').trim()
}

pub fn format_creation_datetime(s: &str, format: &str) -> String {
    if let Some(dt) = parse_creation_datetime(s) {
        return dt.format(format).to_string();
    }
    clean_creation_datetime_str(s).to_string()
}

fn fmt_date_str(s: String) -> String {
    format_creation_datetime(&s, "%Y-%m-%d %H:%M:%S")
}

fn normalize_creation_datetime(s: &str) -> Option<String> {
    let normalized = s.replace('T', " ");
    let (date, time) = normalized.split_once(' ')?;
    Some(format!("{} {}", date.replace(':', "-"), time))
}

pub(crate) fn parse_creation_datetime(s: &str) -> Option<NaiveDateTime> {
    let clean = clean_creation_datetime_str(s);
    if clean.is_empty() {
        return None;
    }

    let normalized = normalize_creation_datetime(clean);
    for candidate in std::iter::once(clean).chain(normalized.as_deref()) {
        for format in [
            "%Y:%m:%d %H:%M:%S",
            "%Y:%m:%d %H:%M:%S%.f",
            "%Y-%m-%d %H:%M:%S",
            "%Y-%m-%d %H:%M:%S%.f",
        ] {
            if let Ok(dt) = NaiveDateTime::parse_from_str(candidate, format) {
                return Some(dt);
            }
        }
    }

    None
}

fn creation_datetime_to_utc(dt: NaiveDateTime) -> DateTime<Utc> {
    match Local.from_local_datetime(&dt) {
        LocalResult::Single(local_dt) | LocalResult::Ambiguous(local_dt, _) => {
            local_dt.with_timezone(&Utc)
        }
        LocalResult::None => DateTime::from_naive_utc_and_offset(dt, Utc),
    }
}

pub(crate) fn camera_time(
    date: NaiveDateTime,
    offset: Option<FixedOffset>,
) -> DateTime<FixedOffset> {
    on_camera_clock(date, creation_datetime_with_offset(date, offset))
}

fn parse_creation_field(
    field: &exif::Field,
    exif: &Exif,
    offset_tag: exif::Tag,
) -> Option<DateTime<FixedOffset>> {
    let offset = [offset_tag, exif::Tag::OffsetTime].iter().find_map(|tag| {
        exif.get_field(*tag, In::PRIMARY)
            .and_then(|field| clean_ascii_value(&field.value))
            .and_then(|value| parse_capture_offset(&value))
    });
    parse_creation_datetime(&field.display_value().to_string())
        .map(|date| camera_time(date, offset))
}

fn parse_raw_creation_date(
    date_str: Option<&str>,
    offsets: [Option<&str>; 2],
) -> Option<DateTime<FixedOffset>> {
    let offset = offsets.into_iter().flatten().find_map(parse_capture_offset);
    parse_creation_datetime(date_str?).map(|date| camera_time(date, offset))
}

fn clean_ascii_value(value: &exif::Value) -> Option<String> {
    let exif::Value::Ascii(ref components) = *value else {
        return None;
    };

    let cleaned: Vec<String> = components
        .iter()
        .map(|c| {
            String::from_utf8_lossy(c)
                .trim_matches(char::from(0))
                .trim()
                .to_string()
        })
        .filter(|s| !s.is_empty())
        .collect();

    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned.join(" "))
    }
}

fn rational_to_f32_checked(r: &exif::Rational) -> Option<f32> {
    if r.denom == 0 {
        None
    } else {
        Some(r.num as f32 / r.denom as f32)
    }
}

fn rawler_rational_to_f32_checked(r: &rawler::formats::tiff::Rational) -> Option<f32> {
    if r.d == 0 {
        None
    } else {
        Some(r.n as f32 / r.d as f32)
    }
}

fn format_min_max(min: f32, max: f32, tolerance: f32) -> String {
    if (min - max).abs() < tolerance {
        format!("{min}")
    } else {
        format!("{min}-{max}")
    }
}

fn format_lens_spec(focal_min: f32, focal_max: f32, aperture: Option<(f32, f32)>) -> String {
    let mut spec = format!("{} mm", format_min_max(focal_min, focal_max, 0.01));
    if let Some((amin, amax)) = aperture {
        spec.push_str(&format!(", f/{}", format_min_max(amin, amax, 0.01)));
    }
    spec
}

fn format_lens_specification(components: &[exif::Rational]) -> Option<String> {
    if components.len() < 4 {
        return None;
    }

    let focal_min = rational_to_f32_checked(&components[0])?;
    let focal_max = rational_to_f32_checked(&components[1])?;
    let aperture =
        rational_to_f32_checked(&components[2]).zip(rational_to_f32_checked(&components[3]));

    Some(format_lens_spec(focal_min, focal_max, aperture))
}

pub fn is_tiff(file_bytes: &[u8]) -> bool {
    file_bytes.starts_with(b"II*\0") || file_bytes.starts_with(b"MM\0*")
}

pub fn read_exif(file_bytes: &[u8]) -> Option<Exif> {
    read_exif_in(file_bytes)
}

pub fn read_exif_from_path(path: &Path) -> Option<Exif> {
    read_exif_in(&RawFile::open_or_read(path).ok()?)
}

#[cfg(target_os = "android")]
pub fn read_raw_metadata(file_bytes: &[u8]) -> Option<RawMetadata> {
    read_raw_metadata_in(file_bytes)
}

pub fn read_raw_metadata_from_path(path_str: &str) -> Option<RawMetadata> {
    read_raw_metadata_in(&RawFile::open_or_read(Path::new(path_str)).ok()?)
}

fn insert_missing_lens_fields(map: &mut HashMap<String, String>, lens: &LensDescription) {
    let rat =
        |r: &rawler::formats::tiff::Rational| rawler_rational_to_f32_checked(r).unwrap_or(0.0);

    let aperture = (rat(&lens.aperture_range[0]), rat(&lens.aperture_range[1]));
    let spec = format_lens_spec(
        rat(&lens.focal_range[0]),
        rat(&lens.focal_range[1]),
        Some(aperture).filter(|(amin, amax)| *amin > 0.0 || *amax > 0.0),
    );

    for (key, val) in [
        ("LensModel", lens.lens_model.as_str()),
        ("LensMake", lens.lens_make.as_str()),
        ("LensSpecification", spec.as_str()),
    ] {
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            map.entry(key.to_string())
                .or_insert_with(|| truncate_large_exif(trimmed));
        }
    }
}

fn apex_seconds(shutter_speed_value: f32) -> f32 {
    2f32.powf(-shutter_speed_value)
}

fn apex_f_number(aperture_value: f32) -> f32 {
    2f32.powf(aperture_value / 2.0)
}

pub fn exposure_time_in(map: &HashMap<String, String>) -> Option<f32> {
    let Some(text) = map.get("ExposureTime") else {
        return map
            .get("ShutterSpeedValue")?
            .trim_end_matches("EV")
            .trim()
            .parse::<f32>()
            .ok()
            .map(apex_seconds);
    };
    let cleaned = text.replace(" s", "");
    match cleaned.split_once('/') {
        Some((num, den)) => {
            let (num, den) = (num.parse::<f32>().ok()?, den.parse::<f32>().ok()?);
            (den != 0.0).then(|| num / den)
        }
        None => cleaned.parse::<f32>().ok(),
    }
}

pub fn iso_in(map: &HashMap<String, String>) -> Option<u32> {
    map.get("ISOSpeed")
        .or(map.get("PhotographicSensitivity"))
        .or(map.get("ISOSpeedRatings"))?
        .parse::<u32>()
        .ok()
}

#[derive(Clone, Copy, Default)]
pub struct ExposureSettings {
    pub seconds: Option<f32>,
    pub iso: Option<u32>,
    pub f_number: Option<f32>,
}

impl ExposureSettings {
    fn from_map(map: &HashMap<String, String>) -> Self {
        Self {
            seconds: exposure_time_in(map),
            iso: iso_in(map),
            f_number: None,
        }
    }

    fn from_raw(exif: &rawler::exif::Exif) -> Self {
        let rational = |value: &Option<rawler::formats::tiff::Rational>| {
            value.as_ref().and_then(rawler_rational_to_f32_checked)
        };
        Self {
            seconds: rational(&exif.exposure_time).or_else(|| {
                exif.shutter_speed_value
                    .filter(|speed| speed.d != 0)
                    .map(|speed| apex_seconds(speed.n as f32 / speed.d as f32))
            }),
            iso: exif.iso_speed.or(exif.iso_speed_ratings.map(u32::from)),
            f_number: rational(&exif.fnumber)
                .or_else(|| rational(&exif.aperture_value).map(apex_f_number)),
        }
    }

    fn from_exif(exif: &Exif) -> Self {
        let field = |tag| exif.get_field(tag, In::PRIMARY);
        let rational = |tag| match &field(tag)?.value {
            Value::Rational(values) => values.first().and_then(rational_to_f32_checked),
            Value::SRational(values) => values
                .first()
                .filter(|value| value.denom != 0)
                .map(|value| value.num as f32 / value.denom as f32),
            _ => None,
        };
        Self {
            seconds: rational(exif::Tag::ExposureTime)
                .or_else(|| rational(exif::Tag::ShutterSpeedValue).map(apex_seconds)),
            iso: field(exif::Tag::ISOSpeed)
                .or_else(|| field(exif::Tag::PhotographicSensitivity))
                .and_then(|field| field.value.get_uint(0)),
            f_number: rational(exif::Tag::FNumber)
                .or_else(|| rational(exif::Tag::ApertureValue).map(apex_f_number)),
        }
    }

    fn or_else(self, fallback: impl FnOnce() -> Option<Self>) -> Self {
        if self.seconds.is_some() && self.iso.is_some() && self.f_number.is_some() {
            return self;
        }
        let Some(other) = fallback() else {
            return self;
        };
        Self {
            seconds: self.seconds.or(other.seconds),
            iso: self.iso.or(other.iso),
            f_number: self.f_number.or(other.f_number),
        }
    }
}

pub fn read_exposure_settings(path: &str, file_bytes: &[u8]) -> ExposureSettings {
    read_exposure_settings_in(path, file_bytes)
}

pub fn read_focal_length_35mm(file_bytes: &[u8]) -> Option<f32> {
    focal_length_35mm(read_exif(file_bytes)?)
}

#[cfg(test)]
pub fn extract_metadata(file_bytes: &[u8]) -> Option<HashMap<String, String>> {
    extract_metadata_in(file_bytes)
}

/// On the clock of the camera, or of this computer when only the file has a time.
pub fn get_creation_date_from_path(path: &Path) -> DateTime<FixedOffset> {
    if let Some(dt) = try_get_exif_capture(path) {
        return dt;
    }

    fs::metadata(path)
        .ok()
        .and_then(|m| m.created().ok())
        .map_or_else(Local::now, DateTime::<Local>::from)
        .fixed_offset()
}

pub fn try_get_exif_capture(path: &Path) -> Option<DateTime<FixedOffset>> {
    if let Some(map) = read_rrexif_sidecar(path)
        && let Some(dt_str) = map.get("DateTimeOriginal").or(map.get("CreateDate"))
        && let Some(dt) = parse_creation_datetime(dt_str)
    {
        let specific_offset = if map.contains_key("DateTimeOriginal") {
            "OffsetTimeOriginal"
        } else {
            "OffsetTimeDigitized"
        };
        let offset = [specific_offset, "OffsetTime"]
            .iter()
            .filter_map(|key| map.get(*key))
            .find_map(|value| parse_capture_offset(value));
        return Some(camera_time(dt, offset));
    }

    if let Some(exif_obj) = read_exif_from_path(path) {
        for tag in [exif::Tag::DateTimeOriginal, exif::Tag::DateTime] {
            if let Some(field) = exif_obj.get_field(tag, exif::In::PRIMARY)
                && let Some(dt) = parse_creation_field(
                    field,
                    &exif_obj,
                    if tag == exif::Tag::DateTimeOriginal {
                        exif::Tag::OffsetTimeOriginal
                    } else {
                        exif::Tag::OffsetTime
                    },
                )
            {
                return Some(dt);
            }
        }
    }

    if is_raw_file(path)
        && let Some(metadata) = read_raw_metadata_from_path(&path.to_string_lossy())
    {
        if let Some(dt) = parse_raw_creation_date(
            metadata.exif.date_time_original.as_deref(),
            [
                metadata.exif.offset_time_original.as_deref(),
                metadata.exif.offset_time.as_deref(),
            ],
        ) {
            return Some(dt);
        }
        if let Some(dt) = parse_raw_creation_date(
            metadata.exif.create_date.as_deref(),
            [
                metadata.exif.offset_time_digitized.as_deref(),
                metadata.exif.offset_time.as_deref(),
            ],
        ) {
            return Some(dt);
        }
    }

    None
}

#[cfg(target_os = "android")]
pub fn get_creation_date_from_bytes(path_hint: &str, file_bytes: &[u8]) -> DateTime<FixedOffset> {
    if let Some(exif_obj) = read_exif(file_bytes) {
        for tag in [exif::Tag::DateTimeOriginal, exif::Tag::DateTime] {
            if let Some(field) = exif_obj.get_field(tag, exif::In::PRIMARY)
                && let Some(dt) = parse_creation_field(
                    field,
                    &exif_obj,
                    if tag == exif::Tag::DateTimeOriginal {
                        exif::Tag::OffsetTimeOriginal
                    } else {
                        exif::Tag::OffsetTime
                    },
                )
            {
                return dt;
            }
        }
    }

    if is_raw_file(path_hint)
        && let Some(metadata) = read_raw_metadata(file_bytes)
    {
        if let Some(dt) = parse_raw_creation_date(
            metadata.exif.date_time_original.as_deref(),
            [
                metadata.exif.offset_time_original.as_deref(),
                metadata.exif.offset_time.as_deref(),
            ],
        ) {
            return dt;
        }
        if let Some(dt) = parse_raw_creation_date(
            metadata.exif.create_date.as_deref(),
            [
                metadata.exif.offset_time_digitized.as_deref(),
                metadata.exif.offset_time.as_deref(),
            ],
        ) {
            return dt;
        }
    }

    Local::now().fixed_offset()
}

pub fn read_rrexif_sidecar(image_path: &Path) -> Option<HashMap<String, String>> {
    let primary = get_primary_sidecar_path(image_path);

    if primary.exists() {
        let metadata = load_primary_metadata(image_path);
        if let Some(exif) = metadata.exif {
            return Some(
                if snapshot_is_stale(image_path, &primary, &metadata.exif_stamp) {
                    refresh_exif_snapshot(image_path, exif)
                } else {
                    exif
                },
            );
        }
    }

    if let Some(exif) = get_exif_from_rrcache(image_path) {
        return Some(exif);
    }

    let legacy = get_rrexif_path(image_path);
    if legacy.exists()
        && let Ok(content) = fs::read_to_string(&legacy)
        && let Ok(map) = serde_json::from_str::<HashMap<String, String>>(&content)
    {
        save_exif_to_rrcache(image_path, map.clone());
        if !file_ops::is_card_read_only_path(&legacy) {
            let _ = fs::remove_file(&legacy);
        }
        return Some(map);
    }

    None
}

pub fn read_exif_data_from_bytes(path: &str, file_bytes: &[u8]) -> HashMap<String, String> {
    read_exif_data_in(path, file_bytes)
}

pub fn write_rrexif_sidecar(source_path_str: &str, target_image_path: &Path) -> Result<(), String> {
    let source_path = Path::new(source_path_str);

    let exif_data = if let Some(existing) = read_rrexif_sidecar(source_path) {
        existing
    } else if let Ok(bytes) = fs::read(source_path) {
        read_exif_data_from_bytes(source_path_str, &bytes)
    } else {
        return clear_exif_stamp(target_image_path);
    };

    if exif_data.is_empty() {
        return clear_exif_stamp(target_image_path);
    }

    // The target is a derived file (denoise, edit-in): its snapshot is the source's EXIF,
    // so it carries no stamp and is not replaced by the target's own tags.
    update_primary_metadata(target_image_path, true, |metadata| {
        metadata.exif = Some(exif_data);
        metadata.exif_stamp = None;
    })
    .map(|_| ())
    .map_err(|e| format!("Failed to write sidecar: {}", e))
}

pub fn get_rrexif_path(image_path: &Path) -> PathBuf {
    let mut filename = image_path.file_name().unwrap_or_default().to_os_string();
    filename.push(".rrexif");
    image_path.with_file_name(filename)
}

pub fn truncate_large_exif(value: &str) -> String {
    if value.len() <= 500 {
        return value.to_string();
    }

    let mut start_idx = 200;
    while !value.is_char_boundary(start_idx) {
        start_idx -= 1;
    }

    let mut end_idx = value.len() - 200;
    while !value.is_char_boundary(end_idx) {
        end_idx += 1;
    }

    if start_idx < end_idx {
        let start_str = &value[..start_idx];
        let end_str = &value[end_idx..];
        return format!("{}...{}", start_str, end_str);
    }

    value.to_string()
}

/// Whether a stored value is only the start and the end of a longer one (`truncate_large_exif`).
pub fn is_shortened(value: &str) -> bool {
    (397..=403).contains(&value.len()) && (197..=200).any(|at| value.get(at..at + 3) == Some("..."))
}

#[cfg(test)]
#[path = "rapidroom_exif_processing_card_mode_tests.rs"]
mod card_mode_tests;

#[cfg(test)]
#[path = "rapidroom_exif_processing_exif_snapshot_tests.rs"]
mod exif_snapshot_tests;

#[cfg(test)]
#[path = "rapidroom_exif_processing_rating_samples.rs"]
pub mod rating_samples;

#[cfg(test)]
#[path = "rapidroom_exif_processing_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "rapidroom_exif_processing_capture_offset_tests.rs"]
mod capture_offset_tests;

#[cfg(test)]
#[path = "rapidroom_exif_processing_exposure_time_tests.rs"]
mod exposure_time_tests;

#[cfg(test)]
#[path = "rapidroom_exif_processing_readonly_query_tests.rs"]
mod readonly_query_tests;

#[cfg(test)]
#[path = "rapidroom_exif_processing_ranged_container_tests.rs"]
mod ranged_container_tests;

#[cfg(all(test, unix))]
#[path = "rapidroom_exif_processing_large_tiff_tests.rs"]
mod large_tiff_tests;

#[cfg(all(test, target_os = "linux"))]
#[path = "rapidroom_exif_processing_opened_tiff_tests.rs"]
mod opened_tiff_tests;

#[cfg(test)]
#[path = "rapidroom_exif_processing_panasonic_lens_type_tests.rs"]
mod panasonic_lens_type_tests;
