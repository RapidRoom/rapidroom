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

fn parse_creation_datetime(s: &str) -> Option<NaiveDateTime> {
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

pub fn parse_capture_offset(value: &str) -> Option<FixedOffset> {
    let value = clean_creation_datetime_str(value);
    if value == "Z" {
        return FixedOffset::east_opt(0);
    }
    let bytes = value.as_bytes();
    if bytes.len() != 6
        || !matches!(bytes[0], b'+' | b'-')
        || bytes[3] != b':'
        || ![bytes[1], bytes[2], bytes[4], bytes[5]]
            .iter()
            .all(u8::is_ascii_digit)
    {
        return None;
    }
    let hours = value[1..3].parse::<i32>().ok()?;
    let minutes = value[4..6].parse::<i32>().ok()?;
    if hours > 23 || minutes > 59 {
        return None;
    }
    let seconds = (hours * 60 + minutes) * 60 * if bytes[0] == b'-' { -1 } else { 1 };
    FixedOffset::east_opt(seconds)
}

pub fn recorded_capture_offset(exif: &HashMap<String, String>) -> Option<FixedOffset> {
    ["OffsetTimeOriginal", "OffsetTime"]
        .iter()
        .filter_map(|key| exif.get(*key))
        .find_map(|value| parse_capture_offset(value))
}

fn creation_datetime_with_offset(dt: NaiveDateTime, offset: Option<FixedOffset>) -> DateTime<Utc> {
    offset
        .and_then(|zone| zone.from_local_datetime(&dt).single())
        .map(|date| date.with_timezone(&Utc))
        .unwrap_or_else(|| creation_datetime_to_utc(dt))
}

fn parse_creation_field(
    field: &exif::Field,
    exif: &Exif,
    offset_tag: exif::Tag,
) -> Option<DateTime<Utc>> {
    let offset = [offset_tag, exif::Tag::OffsetTime].iter().find_map(|tag| {
        exif.get_field(*tag, In::PRIMARY)
            .and_then(|field| clean_ascii_value(&field.value))
            .and_then(|value| parse_capture_offset(&value))
    });
    parse_creation_datetime(&field.display_value().to_string())
        .map(|date| creation_datetime_with_offset(date, offset))
}

fn parse_raw_creation_date(
    date_str: Option<&str>,
    offsets: [Option<&str>; 2],
) -> Option<DateTime<Utc>> {
    let offset = offsets.into_iter().flatten().find_map(parse_capture_offset);
    parse_creation_datetime(date_str?).map(|date| creation_datetime_with_offset(date, offset))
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

/// `read_exif` over any byte source: a TIFF is tried on growing prefixes
/// before the whole file is read.
pub(crate) fn read_exif_in<B: RawBytes + ?Sized>(file_bytes: &B) -> Option<Exif> {
    let exifreader = exif::Reader::new();
    if is_tiff(&file_bytes.range(0, file_bytes.len().min(4))?) {
        let mut len = 64 * 1024;
        while len < file_bytes.len() && len <= 16 * 1024 * 1024 {
            if let Ok(exif) = exifreader.read_raw(file_bytes.range(0, len)?.into_owned()) {
                return Some(exif);
            }
            len *= 4;
        }
    }
    exifreader
        // Through a reader, so a JPEG, HEIF or non-TIFF raw on a network share is
        // read only as far as the container parser goes.
        .read_from_container(&mut std::io::BufReader::with_capacity(
            64 << 10,
            crate::decode::rapidroom_image_loader::RawReader::new(file_bytes),
        ))
        .ok()
}

pub fn read_exif_from_path(path: &Path) -> Option<Exif> {
    read_exif_in(&RawFile::open_or_read(path).ok()?)
}

#[cfg(target_os = "android")]
pub fn read_raw_metadata(file_bytes: &[u8]) -> Option<RawMetadata> {
    read_raw_metadata_in(file_bytes)
}

pub(crate) fn read_raw_metadata_in<B: RawBytes + ?Sized>(file_bytes: &B) -> Option<RawMetadata> {
    crate::decode::raw_processing::read_from_prefix(file_bytes, |bytes, whole_file| {
        let raw_source = rawler::rawsource::RawSource::new_from_slice(bytes);
        let decoder = rawler::get_decoder(&raw_source).ok()?;
        let mut metadata = decoder
            .raw_metadata(&raw_source, &Default::default())
            .ok()?;
        if metadata.lens.is_none() && metadata.exif.lens_model.is_none() {
            match rw2_panasonic_lens_type(decoder.as_ref(), &raw_source) {
                Some(lens) => metadata.exif.lens_model = lens,
                None if !whole_file => return None,
                None => {}
            }
        }
        Some(metadata)
    })
}

pub fn read_raw_metadata_from_path(path_str: &str) -> Option<RawMetadata> {
    read_raw_metadata_in(&RawFile::open_or_read(Path::new(path_str)).ok()?)
}

fn panasonic_lens_type(exif: &Exif) -> Option<String> {
    let field = exif.get_field(exif::Tag::MakerNote, In::PRIMARY)?;
    let Value::Undefined(note, _) = &field.value else {
        return None;
    };
    let little_endian = exif.little_endian();
    let read_u16 = |b: &[u8]| {
        let b = [b[0], b[1]];
        if little_endian {
            u16::from_le_bytes(b)
        } else {
            u16::from_be_bytes(b)
        }
    };
    let read_u32 = |b: &[u8]| {
        let b = [b[0], b[1], b[2], b[3]];
        if little_endian {
            u32::from_le_bytes(b)
        } else {
            u32::from_be_bytes(b)
        }
    };

    let ifd = note.strip_prefix(b"Panasonic\0\0\0")?;
    let count = read_u16(ifd.get(..2)?) as usize;
    let entry = (0..count)
        .filter_map(|i| ifd.get(2 + i * 12..14 + i * 12))
        .find(|entry| read_u16(&entry[..2]) == 0x0051 && read_u16(&entry[2..4]) == 2)?;
    let len = read_u32(&entry[4..8]) as usize;
    let value = if len <= 4 {
        entry.get(8..8 + len)?
    } else {
        let start = read_u32(&entry[8..12]) as usize;
        exif.buf().get(start..start.checked_add(len)?)?
    };
    let value = value.split(|&byte| byte == 0).next()?;
    let lens = String::from_utf8_lossy(value).trim().replace("/F", "mm F");
    (!lens.is_empty()).then_some(lens)
}

/// Older Panasonic bodies name the lens only in the MakerNote of their embedded JPEG.
/// `None` when that JPEG is not in `raw_source`, for example past the end of a prefix.
fn rw2_panasonic_lens_type(
    decoder: &dyn rawler::decoders::Decoder,
    raw_source: &rawler::rawsource::RawSource,
) -> Option<Option<String>> {
    if decoder.format_hint() != rawler::decoders::FormatHint::RW2 {
        return Some(None);
    }
    let root = decoder
        .ifd(
            raw_source,
            &Default::default(),
            rawler::decoders::WellKnownIFD::Root,
        )
        .ok()??;
    let jpeg = root.entries.get(&0x002e)?.value.get_data().ok()?;
    let exif = exif::Reader::new()
        .read_from_container(&mut Cursor::new(jpeg))
        .ok()?;
    Some(panasonic_lens_type(&exif))
}

/// Map an XMP `xmp:Rating` textual value onto a star rating.
/// `-1` ("rejected") is intentionally not a star rating, so it yields `None`.
fn parse_xmp_rating(raw: &str) -> Option<u8> {
    let v: i32 = raw.trim().parse().ok()?;
    match v {
        -1 => None,
        0..=5 => Some(v as u8),
        _ => None,
    }
}

const MAX_RATING_IFDS: usize = 8;
const MAX_IFD_ENTRIES: usize = 1024;
const MAX_XMP_PACKET: u64 = 1 << 20;
const MAX_JPEG_SEGMENTS: usize = 64;
const MAX_BMFF_BOXES: usize = 64;
const XMP_UUID: [u8; 16] = [
    0xbe, 0x7a, 0xcf, 0xcb, 0x97, 0xa9, 0x42, 0xe8, 0x9c, 0x71, 0x99, 0x94, 0x91, 0xe3, 0xaf, 0xac,
];

fn xmp_rating(packet: &[u8]) -> Option<u8> {
    static PATTERN: OnceLock<regex::bytes::Regex> = OnceLock::new();
    let pattern = PATTERN.get_or_init(|| {
        regex::bytes::Regex::new(
            r#"(?:xmp|xap):Rating\s*=\s*["']\s*(-?[0-9]+)\s*["']|<(?:xmp|xap):Rating\s*>\s*(-?[0-9]+)\s*</(?:xmp|xap):Rating\s*>"#,
        )
        .unwrap()
    });
    pattern.captures_iter(packet).find_map(|caps| {
        let m = caps.get(1).or_else(|| caps.get(2))?;
        parse_xmp_rating(std::str::from_utf8(m.as_bytes()).ok()?)
    })
}

fn read_bytes<R: Read + Seek>(reader: &mut R, offset: u64, len: u64) -> Option<Vec<u8>> {
    if len > MAX_XMP_PACKET {
        return None;
    }
    reader.seek(SeekFrom::Start(offset)).ok()?;
    let mut buf = vec![0; len as usize];
    reader.read_exact(&mut buf).ok()?;
    Some(buf)
}

/// Star rating (0..=5) stored in the file by the camera or another tool: the
/// embedded XMP `xmp:Rating`, or else the EXIF Rating tag (0x4746). Reads only
/// the headers it needs and never decodes pixels.
pub fn read_image_rating<R: Read + Seek>(reader: &mut R) -> Option<u8> {
    let mut header = [0u8; 16];
    reader.read_exact(&mut header).ok()?;
    match header {
        [b'I', b'I', ..] | [b'M', b'M', ..] => tiff_rating(reader, 0),
        [0xff, 0xd8, ..] => jpeg_rating(reader, 2),
        [_, _, _, _, b'f', b't', b'y', b'p', ..] => bmff_rating(reader),
        _ if &header[..15] == b"FUJIFILMCCD-RAW" => {
            let jpeg_offset = u32::from_be_bytes(read_bytes(reader, 84, 4)?.try_into().ok()?);
            let soi = read_bytes(reader, jpeg_offset as u64, 2)?;
            (soi == [0xff, 0xd8]).then_some(())?;
            jpeg_rating(reader, jpeg_offset as u64 + 2)
        }
        _ => None,
    }
}

pub fn read_embedded_rating(path: &Path) -> Option<u8> {
    let mut file = fs::File::open(path).ok()?;
    file_ops::advise_random_access(&file);
    read_image_rating(&mut file)
}

/// The rating to show: the user's rating from the sidecar wins, including a
/// cleared one; otherwise the rating embedded in the file. Never writes a sidecar.
pub fn resolve_rating(image_path: &Path, metadata: &ImageMetadata) -> u8 {
    if metadata.rating != 0
        || metadata.rating_is_explicit
        || file_ops::is_cloud_placeholder(image_path)
    {
        return metadata.rating;
    }
    read_embedded_rating(image_path).unwrap_or(0)
}

fn tiff_rating<R: Read + Seek>(reader: &mut R, base: u64) -> Option<u8> {
    let header = read_bytes(reader, base, 8)?;
    let little = match &header[..2] {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let u16_at = |b: &[u8]| {
        let b = [b[0], b[1]];
        if little {
            u16::from_le_bytes(b)
        } else {
            u16::from_be_bytes(b)
        }
    };
    let u32_at = |b: &[u8]| {
        let b = [b[0], b[1], b[2], b[3]];
        if little {
            u32::from_le_bytes(b)
        } else {
            u32::from_be_bytes(b)
        }
    };
    // 42 is TIFF; Olympus ORF and Panasonic RW2 use their own magic numbers.
    if !matches!(u16_at(&header[2..]), 42 | 0x4f52 | 0x5352 | 0x55) {
        return None;
    }

    let mut pending = vec![u32_at(&header[4..])];
    let mut visited = Vec::new();
    let mut exif_rating = None;
    while let Some(offset) = pending.pop() {
        if offset == 0 || visited.contains(&offset) || visited.len() >= MAX_RATING_IFDS {
            continue;
        }
        visited.push(offset);
        let ifd_start = base.checked_add(offset as u64)?;
        let Some(count) = read_bytes(reader, ifd_start, 2).map(|b| u16_at(&b) as usize) else {
            continue;
        };
        if count == 0 || count > MAX_IFD_ENTRIES {
            continue;
        }
        let Some(entries) = read_bytes(reader, ifd_start + 2, count as u64 * 12 + 4) else {
            continue;
        };
        for entry in entries[..count * 12].as_chunks::<12>().0 {
            let (tag, kind, len) = (u16_at(entry), u16_at(&entry[2..]), u32_at(&entry[4..]));
            match (tag, kind) {
                (0x4746, 3) if len == 1 => {
                    let value = u16_at(&entry[8..]);
                    if value <= 5 {
                        exif_rating = Some(value as u8);
                    }
                }
                (0x02bc, 1 | 7) if len > 4 => {
                    if let Some(rating) = base
                        .checked_add(u32_at(&entry[8..]) as u64)
                        .and_then(|start| read_bytes(reader, start, len as u64))
                        .and_then(|packet| xmp_rating(&packet))
                    {
                        return Some(rating);
                    }
                }
                (0x8769, 4 | 13) if len == 1 => pending.push(u32_at(&entry[8..])),
                _ => {}
            }
        }
        pending.push(u32_at(&entries[count * 12..]));
    }
    exif_rating
}

fn jpeg_rating<R: Read + Seek>(reader: &mut R, start: u64) -> Option<u8> {
    reader.seek(SeekFrom::Start(start)).ok()?;
    let mut exif_rating = None;
    for _ in 0..MAX_JPEG_SEGMENTS {
        let mut marker = [0u8; 2];
        reader.read_exact(&mut marker).ok()?;
        if marker[0] != 0xff || matches!(marker[1], 0xd9 | 0xda) {
            break;
        }
        if matches!(marker[1], 0x01 | 0xd0..=0xd8 | 0xff) {
            if marker[1] == 0xff {
                reader.seek(SeekFrom::Current(-1)).ok()?;
            }
            continue;
        }
        let mut len = [0u8; 2];
        reader.read_exact(&mut len).ok()?;
        let len = u16::from_be_bytes(len).checked_sub(2)? as usize;
        if marker[1] != 0xe1 {
            reader.seek(SeekFrom::Current(len as i64)).ok()?;
            continue;
        }
        let mut payload = vec![0; len];
        reader.read_exact(&mut payload).ok()?;
        if let Some(packet) = payload.strip_prefix(b"http://ns.adobe.com/xap/1.0/\0")
            && let Some(rating) = xmp_rating(packet)
        {
            return Some(rating);
        }
        if let Some(tiff) = payload.strip_prefix(b"Exif\0\0") {
            exif_rating = exif_rating.or_else(|| tiff_rating(&mut Cursor::new(tiff), 0));
        }
    }
    exif_rating
}

fn bmff_rating<R: Read + Seek>(reader: &mut R) -> Option<u8> {
    let mut offset = 0u64;
    for _ in 0..MAX_BMFF_BOXES {
        let header = read_bytes(reader, offset, 8)?;
        let mut size = u32::from_be_bytes(header[..4].try_into().ok()?) as u64;
        let mut header_len = 8;
        if size == 1 {
            size = u64::from_be_bytes(read_bytes(reader, offset + 8, 8)?.try_into().ok()?);
            header_len = 16;
        }
        if size < header_len {
            return None;
        }
        if &header[4..] == b"uuid" && read_bytes(reader, offset + header_len, 16)? == XMP_UUID {
            let start = offset + header_len + 16;
            let packet = read_bytes(reader, start, size.checked_sub(header_len + 16)?)?;
            return xmp_rating(&packet);
        }
        offset = offset.checked_add(size)?;
    }
    None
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

fn exposure_time_in(map: &HashMap<String, String>) -> Option<f32> {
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

fn iso_in(map: &HashMap<String, String>) -> Option<u32> {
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

pub(crate) fn read_exposure_settings_in<B: RawBytes + ?Sized>(
    path: &str,
    file_bytes: &B,
) -> ExposureSettings {
    let file = is_raw_file(path)
        .then(|| read_raw_metadata_in(file_bytes))
        .flatten()
        .map_or_else(ExposureSettings::default, |meta| {
            ExposureSettings::from_raw(&meta.exif)
        })
        .or_else(|| read_exif_in(file_bytes).map(|exif| ExposureSettings::from_exif(&exif)));
    let Some(sidecar) = read_rrexif_sidecar(Path::new(path)) else {
        return file;
    };
    let formatted = read_exif_data_in(path, file_bytes);
    let edits: HashMap<String, String> = sidecar
        .into_iter()
        .filter(|(key, value)| formatted.get(key) != Some(value))
        .collect();
    ExposureSettings::from_map(&edits).or_else(|| Some(file))
}

pub fn read_focal_length_35mm(file_bytes: &[u8]) -> Option<f32> {
    focal_length_35mm(read_exif(file_bytes)?)
}

pub(crate) fn read_focal_length_35mm_from_path(path: &Path) -> Option<f32> {
    let file = RawFile::open_or_read(path).ok()?;
    focal_length_35mm(read_exif_in(&file)?)
}

fn focal_length_35mm(exif: Exif) -> Option<f32> {
    let field = exif.get_field(exif::Tag::FocalLengthIn35mmFilm, In::PRIMARY)?;
    let value = field.value.get_uint(0)? as f32;
    (value > 0.0).then_some(value)
}

#[cfg(test)]
pub fn extract_metadata(file_bytes: &[u8]) -> Option<HashMap<String, String>> {
    extract_metadata_in(file_bytes)
}

fn extract_metadata_in<B: RawBytes + ?Sized>(file_bytes: &B) -> Option<HashMap<String, String>> {
    let mut map = HashMap::new();

    if let Some(exif_obj) = read_exif_in(file_bytes) {
        for field in exif_obj.fields() {
            match field.tag {
                exif::Tag::ExposureTime => {
                    if let exif::Value::Rational(ref v) = field.value
                        && !v.is_empty()
                    {
                        let r = &v[0];
                        if r.num == 1 && r.denom > 1 {
                            map.insert("ExposureTime".to_string(), format!("1/{} s", r.denom));
                        } else {
                            let val = r.num as f32 / r.denom as f32;
                            if val < 1.0 && val > 0.0 {
                                map.insert(
                                    "ExposureTime".to_string(),
                                    format!("1/{} s", (1.0 / val).round()),
                                );
                            } else {
                                map.insert("ExposureTime".to_string(), format!("{} s", val));
                            }
                        }
                    }
                }
                exif::Tag::ShutterSpeedValue => {
                    if let exif::Value::SRational(ref v) = field.value
                        && !v.is_empty()
                    {
                        let val = v[0].num as f32 / v[0].denom as f32;
                        map.insert("ShutterSpeedValue".to_string(), val.to_string());
                    }
                }
                exif::Tag::FNumber => {
                    if let exif::Value::Rational(ref v) = field.value
                        && !v.is_empty()
                    {
                        let val = v[0].num as f32 / v[0].denom as f32;
                        map.insert("FNumber".to_string(), format!("f/{}", val));
                    }
                }
                exif::Tag::ApertureValue => {
                    if let exif::Value::Rational(ref v) = field.value
                        && !v.is_empty()
                    {
                        let val = v[0].num as f32 / v[0].denom as f32;
                        map.insert("ApertureValue".to_string(), format!("f/{}", val));
                    }
                }
                exif::Tag::FocalLength => {
                    if let exif::Value::Rational(ref v) = field.value
                        && !v.is_empty()
                    {
                        let val = v[0].num as f32 / v[0].denom as f32;
                        map.insert("FocalLength".to_string(), val.to_string());
                    }
                }
                exif::Tag::PhotographicSensitivity | exif::Tag::ISOSpeed => {
                    map.insert(
                        "PhotographicSensitivity".to_string(),
                        field.display_value().to_string(),
                    );
                    map.insert("ISOSpeed".to_string(), field.display_value().to_string());
                }
                exif::Tag::DateTimeOriginal => {
                    map.insert(
                        "DateTimeOriginal".to_string(),
                        fmt_date_str(field.display_value().to_string()),
                    );
                }
                exif::Tag::DateTime => {
                    map.insert(
                        "CreateDate".to_string(),
                        fmt_date_str(field.display_value().to_string()),
                    );
                }
                exif::Tag::DateTimeDigitized => {
                    map.insert(
                        "ModifyDate".to_string(),
                        fmt_date_str(field.display_value().to_string()),
                    );
                }
                exif::Tag::LensSpecification => {
                    if let exif::Value::Rational(ref v) = field.value
                        && v.len() >= 4
                        && let (Some(focal_min), Some(focal_max)) = (
                            rational_to_f32_checked(&v[0]),
                            rational_to_f32_checked(&v[1]),
                        )
                    {
                        let aperture = match (
                            rational_to_f32_checked(&v[2]),
                            rational_to_f32_checked(&v[3]),
                        ) {
                            (Some(amin), Some(amax)) => Some((amin, amax)),
                            _ => read_raw_metadata_in(file_bytes).and_then(|meta| {
                                let lens_desc = meta.lens?;
                                let amin =
                                    rawler_rational_to_f32_checked(&lens_desc.aperture_range[0])?;
                                let amax =
                                    rawler_rational_to_f32_checked(&lens_desc.aperture_range[1])?;
                                Some((amin, amax))
                            }),
                        };

                        let aperture = aperture.filter(|(amin, amax)| *amin > 0.0 || *amax > 0.0);

                        map.insert(
                            "LensSpecification".to_string(),
                            format_lens_spec(focal_min, focal_max, aperture),
                        );
                    }
                }
                _ => match &field.value {
                    exif::Value::Ascii(_) => {
                        if let Some(val) = clean_ascii_value(&field.value) {
                            map.insert(field.tag.to_string(), truncate_large_exif(&val));
                        }
                    }
                    _ => {
                        let val = field.display_value().with_unit(&exif_obj).to_string();
                        if !val.trim().is_empty() {
                            map.insert(field.tag.to_string(), truncate_large_exif(&val));
                        }
                    }
                },
            }
        }
    }

    if !map.is_empty() {
        if !map.contains_key("LensModel")
            && let Some(lens) = read_raw_metadata_in(file_bytes).and_then(|meta| meta.lens)
        {
            insert_missing_lens_fields(&mut map, &lens);
        }
        insert_sony_correction_metadata(&mut map, file_bytes);
        if let Some(distance) = crate::metadata::sony_focus::focus_distance(file_bytes) {
            map.insert("FocusDistance".to_string(), distance);
        }
        return Some(map);
    }

    let metadata = read_raw_metadata_in(file_bytes)?;

    let exif = metadata.exif;

    let fmt_rat = |r: &rawler::formats::tiff::Rational| -> f32 {
        if r.d == 0 {
            0.0
        } else {
            r.n as f32 / r.d as f32
        }
    };

    let fmt_srat = |r: &rawler::formats::tiff::SRational| -> f32 {
        if r.d == 0 {
            0.0
        } else {
            r.n as f32 / r.d as f32
        }
    };

    let mut insert_if_present = |key: &str, val: String| {
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            map.insert(key.to_string(), truncate_large_exif(trimmed));
        }
    };

    insert_if_present("Make", metadata.make);
    insert_if_present("Model", metadata.model);

    if let Some(v) = exif.artist {
        insert_if_present("Artist", v);
    }
    if let Some(v) = exif.copyright {
        insert_if_present("Copyright", v);
    }
    if let Some(v) = exif.owner_name {
        insert_if_present("OwnerName", v);
    }
    if let Some(v) = exif.serial_number {
        insert_if_present("SerialNumber", v);
    }
    if let Some(v) = exif.image_number {
        insert_if_present("ImageNumber", v.to_string());
    }
    if let Some(v) = exif.user_comment {
        insert_if_present("UserComment", v);
    }

    if let Some(v) = exif.date_time_original {
        insert_if_present("DateTimeOriginal", fmt_date_str(v));
    }
    if let Some(v) = exif.create_date {
        insert_if_present("CreateDate", fmt_date_str(v));
    }
    if let Some(v) = exif.modify_date {
        insert_if_present("ModifyDate", fmt_date_str(v));
    }

    if let Some(v) = exif.offset_time {
        insert_if_present("OffsetTime", v);
    }
    if let Some(v) = exif.offset_time_original {
        insert_if_present("OffsetTimeOriginal", v);
    }
    if let Some(v) = exif.offset_time_digitized {
        insert_if_present("OffsetTimeDigitized", v);
    }
    if let Some(v) = exif.sub_sec_time {
        insert_if_present("SubSecTime", v);
    }
    if let Some(v) = exif.sub_sec_time_original {
        insert_if_present("SubSecTimeOriginal", v);
    }
    if let Some(v) = exif.sub_sec_time_digitized {
        insert_if_present("SubSecTimeDigitized", v);
    }

    if let Some(v) = exif.lens_model {
        insert_if_present("LensModel", v);
    }

    if let Some(v) = exif.lens_make {
        insert_if_present("LensMake", v);
    }

    if let Some(v) = exif.lens_serial_number {
        insert_if_present("LensSerialNumber", v);
    }

    if let Some(v) = exif.orientation {
        insert_if_present("Orientation", v.to_string());
    }

    if let Some(r) = exif.fnumber {
        let val = fmt_rat(&r);
        insert_if_present("FNumber", format!("f/{}", val));
    }

    if let Some(r) = exif.aperture_value {
        let val = fmt_rat(&r);
        insert_if_present("ApertureValue", format!("f/{}", val));
    }

    if let Some(r) = exif.max_aperture_value {
        insert_if_present("MaxApertureValue", fmt_rat(&r).to_string());
    }

    if let Some(r) = exif.exposure_time {
        if r.n == 1 && r.d > 1 {
            insert_if_present("ExposureTime", format!("1/{} s", r.d));
        } else {
            let val = fmt_rat(&r);
            if val < 1.0 && val > 0.0 {
                insert_if_present("ExposureTime", format!("1/{} s", (1.0 / val).round()));
            } else {
                insert_if_present("ExposureTime", format!("{} s", val));
            }
        }
    }

    if let Some(r) = exif.shutter_speed_value {
        insert_if_present("ShutterSpeedValue", fmt_srat(&r).to_string());
    }

    if let Some(v) = exif.iso_speed {
        insert_if_present("PhotographicSensitivity", v.to_string());
        insert_if_present("ISOSpeed", v.to_string());
    } else if let Some(v) = exif.iso_speed_ratings {
        insert_if_present("PhotographicSensitivity", v.to_string());
        insert_if_present("ISOSpeedRatings", v.to_string());
    }

    if let Some(v) = exif.recommended_exposure_index {
        insert_if_present("RecommendedExposureIndex", v.to_string());
    }
    if let Some(v) = exif.sensitivity_type {
        insert_if_present("SensitivityType", v.to_string());
    }

    if let Some(r) = exif.focal_length {
        let val = fmt_rat(&r);
        insert_if_present("FocalLength", val.to_string());
    }

    if let Some(r) = exif.exposure_bias {
        insert_if_present("ExposureBiasValue", fmt_srat(&r).to_string());
    }

    if let Some(v) = exif.metering_mode {
        insert_if_present("MeteringMode", v.to_string());
    }
    if let Some(v) = exif.light_source {
        insert_if_present("LightSource", v.to_string());
    }
    if let Some(v) = exif.flash {
        insert_if_present("Flash", v.to_string());
    }
    if let Some(v) = exif.white_balance {
        insert_if_present("WhiteBalance", v.to_string());
    }
    if let Some(v) = exif.exposure_program {
        insert_if_present("ExposureProgram", v.to_string());
    }
    if let Some(v) = exif.exposure_mode {
        insert_if_present("ExposureMode", v.to_string());
    }
    if let Some(v) = exif.scene_capture_type {
        insert_if_present("SceneCaptureType", v.to_string());
    }
    if let Some(v) = exif.color_space {
        insert_if_present("ColorSpace", v.to_string());
    }
    if let Some(r) = exif.flash_energy {
        insert_if_present("FlashEnergy", fmt_rat(&r).to_string());
    }
    if let Some(r) = exif.brightness_value {
        insert_if_present("BrightnessValue", fmt_srat(&r).to_string());
    }

    if let Some(r) = exif.subject_distance {
        insert_if_present("SubjectDistance", fmt_rat(&r).to_string());
    }
    if let Some(v) = exif.subject_distance_range {
        insert_if_present("SubjectDistanceRange", v.to_string());
    }

    if let Some(gps) = exif.gps {
        let fmt_gps_coord = |coords: &[rawler::formats::tiff::Rational; 3]| -> String {
            format!(
                "{} deg {} min {} sec",
                fmt_rat(&coords[0]),
                fmt_rat(&coords[1]),
                fmt_rat(&coords[2])
            )
        };

        if let Some(lat) = gps.gps_latitude {
            insert_if_present("GPSLatitude", fmt_gps_coord(&lat));
        }
        if let Some(lat_ref) = gps.gps_latitude_ref {
            insert_if_present("GPSLatitudeRef", lat_ref);
        }
        if let Some(lon) = gps.gps_longitude {
            insert_if_present("GPSLongitude", fmt_gps_coord(&lon));
        }
        if let Some(lon_ref) = gps.gps_longitude_ref {
            insert_if_present("GPSLongitudeRef", lon_ref);
        }
        if let Some(alt) = gps.gps_altitude {
            insert_if_present("GPSAltitude", fmt_rat(&alt).to_string());
        }
        if let Some(alt_ref) = gps.gps_altitude_ref {
            insert_if_present("GPSAltitudeRef", alt_ref.to_string());
        }
        if let Some(v) = gps.gps_img_direction {
            insert_if_present("GPSImgDirection", fmt_rat(&v).to_string());
        }
        if let Some(v) = gps.gps_img_direction_ref {
            insert_if_present("GPSImgDirectionRef", v);
        }
        if let Some(v) = gps.gps_speed {
            insert_if_present("GPSSpeed", fmt_rat(&v).to_string());
        }
        if let Some(v) = gps.gps_speed_ref {
            insert_if_present("GPSSpeedRef", v);
        }
        if let Some(v) = gps.gps_status {
            insert_if_present("GPSStatus", v);
        }
        if let Some(v) = gps.gps_measure_mode {
            insert_if_present("GPSMeasureMode", v);
        }
        if let Some(v) = gps.gps_dop {
            insert_if_present("GPSDOP", fmt_rat(&v).to_string());
        }
        if let Some(v) = gps.gps_map_datum {
            insert_if_present("GPSMapDatum", v);
        }
    }

    if let Some(lens) = &metadata.lens {
        insert_missing_lens_fields(&mut map, lens);
    }

    insert_sony_correction_metadata(&mut map, file_bytes);
    if let Some(distance) = crate::metadata::sony_focus::focus_distance(file_bytes) {
        map.insert("FocusDistance".to_string(), distance);
    }

    Some(map)
}

pub fn get_creation_date_from_path(path: &Path) -> DateTime<Utc> {
    if let Some(dt) = try_get_exif_creation_date(path) {
        return dt;
    }

    fs::metadata(path)
        .ok()
        .and_then(|m| m.created().ok())
        .map(DateTime::<Utc>::from)
        .unwrap_or_else(Utc::now)
}

pub fn try_get_exif_creation_date(path: &Path) -> Option<DateTime<Utc>> {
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
        return Some(creation_datetime_with_offset(dt, offset));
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
pub fn get_creation_date_from_bytes(path_hint: &str, file_bytes: &[u8]) -> DateTime<Utc> {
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

    Utc::now()
}

// Query variants deliberately do not heal primary metadata, migrate legacy
// files, invalidate dirty cache entries or initialize a cache-writer thread.
fn query_primary_exif(path: &Path) -> Option<HashMap<String, String>> {
    let bytes = fs::read(path).ok()?;
    let metadata: ImageMetadata = serde_json::from_slice(&bytes).ok()?;
    metadata.exif.map(|map| {
        map.into_iter()
            .map(|(key, value)| (key, truncate_large_exif(&value)))
            .collect()
    })
}

pub fn read_exif_for_query(
    sidecar_path: &Path,
    source_path: &Path,
) -> Option<HashMap<String, String>> {
    if let Some(exif) = query_primary_exif(sidecar_path)
        .or_else(|| query_primary_exif(&get_primary_sidecar_path(source_path)))
        .or_else(|| query_cached_exif(source_path))
        .or_else(|| {
            fs::read(get_rrexif_path(source_path))
                .ok()
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        })
    {
        return Some(exif);
    }
    read_source_exif_for_query(source_path)
}

pub(crate) fn read_source_exif_for_query(source_path: &Path) -> Option<HashMap<String, String>> {
    let path = source_path.to_string_lossy();
    let exif = read_exif_data_in(&path, &RawFile::open_or_read(source_path).ok()?);
    (!exif.is_empty()).then_some(exif)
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

/// Like [`read_rrexif_sidecar`], but it never writes: it does not refresh a stale snapshot, heal
/// the sidecar, migrate a legacy `.rrexif` file or touch the folder cache. A stale snapshot is
/// returned as stored, as `read_exif_for_query` does. For the read-only list paths.
pub fn read_rrexif_sidecar_read_only(image_path: &Path) -> Option<HashMap<String, String>> {
    let primary = get_primary_sidecar_path(image_path);
    if primary.exists()
        && let Some(exif) = load_sidecar_unlocked(&primary).exif
    {
        return Some(exif);
    }
    read_cached_exif_read_only(image_path).or_else(|| {
        fs::read(get_rrexif_path(image_path))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
    })
}

fn snapshot_is_stale(image_path: &Path, primary: &Path, stamp: &Option<(u128, u64)>) -> bool {
    match stamp {
        Some(stamp) => get_file_stamp(image_path).is_some_and(|s| s != *stamp),
        None => modified_after(image_path, primary),
    }
}

fn modified_after(path: &Path, other: &Path) -> bool {
    let modified = |p: &Path| fs::metadata(p).and_then(|m| m.modified()).ok();
    matches!((modified(path), modified(other)), (Some(a), Some(b)) if a > b)
}

/// The EXIF fields the metadata panel edits; they stay in the sidecar when the source changes.
const USER_EXIF_KEYS: [&str; 4] = ["ImageDescription", "Artist", "Copyright", "UserComment"];

/// Re-reads the source EXIF after the file changed since the sidecar snapshot (for example a
/// lens set with exiftool), keeping the fields edited in the app, and stamps the result.
///
/// When the sidecar cannot be written, the file EXIF is remembered in memory for this file stamp
/// (see `rapidroom_sidecar::unwritten_refresh`), so later calls neither parse the file nor retry.
fn refresh_exif_snapshot(
    image_path: &Path,
    snapshot: HashMap<String, String>,
) -> HashMap<String, String> {
    if crate::decode::formats::is_video_file(image_path)
        || file_ops::is_cloud_placeholder(image_path)
        || file_ops::is_card_read_only_path(image_path)
    {
        return snapshot;
    }
    let stamp = get_file_stamp(image_path);
    let remembered = stamp.and_then(|stamp| unwritten_refresh(image_path, stamp));
    let already_failed = remembered.is_some();
    let fresh = match remembered {
        Some(fresh) => fresh,
        None => {
            let Ok(file) = RawFile::open(image_path) else {
                return snapshot;
            };
            read_exif_data_in(&image_path.to_string_lossy(), &file)
        }
    };
    let merge = |current: &HashMap<String, String>| {
        if fresh.is_empty() {
            return current.clone();
        }
        let mut exif = fresh.clone();
        for key in USER_EXIF_KEYS {
            if let Some(value) = current.get(key) {
                exif.insert(key.to_string(), value.clone());
            }
        }
        exif
    };
    if already_failed {
        return merge(&snapshot);
    }

    // Merge from the locked sidecar so a concurrent metadata edit or refresh is not lost.
    let mut refreshed = None;
    let written = update_primary_metadata(image_path, false, |metadata| {
        let current = metadata.exif.as_ref().unwrap_or(&snapshot);
        let exif = if stamp.is_some() && metadata.exif_stamp == stamp {
            current.clone()
        } else {
            merge(current)
        };
        metadata.exif = Some(exif.clone());
        metadata.exif_stamp = stamp;
        refreshed = Some(exif);
    });
    let result = refreshed.unwrap_or_else(|| merge(&snapshot));
    // `Ok(false)` means the sidecar vanished before the lock: nothing failed to be written.
    match (written, stamp) {
        (Ok(true), _) => forget_unwritten_refresh(image_path),
        (Err(_), Some(stamp)) => remember_unwritten_refresh(image_path, stamp, fresh),
        _ => {}
    }
    result
}

/// Reads the Sony correction tables stored in ARW SubIFDs.
///
/// The values are intentionally preserved as metadata only. Their physical
/// units and interpolation are not documented by Sony, so rendering must not
/// infer a correction from this raw table.
#[cfg(test)]
pub fn sony_correction_metadata(file_bytes: &[u8]) -> HashMap<&'static str, Vec<i16>> {
    sony_correction_metadata_in(file_bytes)
}

pub(crate) fn sony_correction_metadata_in<B: RawBytes + ?Sized>(
    file_bytes: &B,
) -> HashMap<&'static str, Vec<i16>> {
    const MAX_IFDS: usize = 32;
    const SUB_IFDS: u16 = 0x014a;
    const VIGNETTING: u16 = 0x7032;
    const CA: u16 = 0x7035;
    const DISTORTION: u16 = 0x7037;

    let Some(endian) = file_bytes.range(0, 2) else {
        return HashMap::new();
    };
    let little = match &*endian {
        b"II" => true,
        b"MM" => false,
        _ => return HashMap::new(),
    };
    let u16_at = |at: usize| -> Option<u16> {
        let bytes: [u8; 2] = (*file_bytes.range(at as u64, 2)?).try_into().ok()?;
        Some(if little {
            u16::from_le_bytes(bytes)
        } else {
            u16::from_be_bytes(bytes)
        })
    };
    let u32_at = |at: usize| -> Option<u32> {
        let bytes: [u8; 4] = (*file_bytes.range(at as u64, 4)?).try_into().ok()?;
        Some(if little {
            u32::from_le_bytes(bytes)
        } else {
            u32::from_be_bytes(bytes)
        })
    };
    if u16_at(2) != Some(42) {
        return HashMap::new();
    }
    let Some(first_ifd) = u32_at(4).and_then(|offset| usize::try_from(offset).ok()) else {
        return HashMap::new();
    };

    let mut result = HashMap::new();
    let mut pending = vec![first_ifd];
    // Bound both processed and queued IFDs. An untrusted IFD can name up to
    // 32 SubIFDs, so limiting only the pop loop would still allow a crafted
    // file to grow `pending` without bound before those offsets are visited.
    let mut queued = std::collections::HashSet::from([first_ifd]);
    let mut seen = std::collections::HashSet::new();
    while let Some(ifd) = pending.pop() {
        if !seen.insert(ifd) || seen.len() > MAX_IFDS {
            continue;
        }
        let Some(count) = u16_at(ifd).map(usize::from) else {
            continue;
        };
        let Some(entries_end) = ifd
            .checked_add(2)
            .and_then(|n| n.checked_add(count.checked_mul(12)?))
        else {
            continue;
        };
        if entries_end as u64 > file_bytes.len() {
            continue;
        }
        for entry in 0..count {
            let at = ifd + 2 + entry * 12;
            let (Some(tag), Some(kind), Some(values)) =
                (u16_at(at), u16_at(at + 2), u32_at(at + 4))
            else {
                continue;
            };
            // Sony's correction arrays are signed SHORTs. Refuse any type or
            // count change instead of accidentally treating offsets as values.
            let expected = match tag {
                VIGNETTING | DISTORTION => Some(17),
                CA => Some(33),
                _ => None,
            };
            if let Some(expected) = expected {
                if kind != 8 || values != expected {
                    continue;
                }
                let Some(start) = u32_at(at + 8).and_then(|offset| usize::try_from(offset).ok())
                else {
                    continue;
                };
                let Some(end) = start.checked_add(expected as usize * 2) else {
                    continue;
                };
                if end as u64 > file_bytes.len() {
                    continue;
                }
                let values: Option<Vec<i16>> = (0..expected as usize)
                    .map(|index| u16_at(start + index * 2).map(|n| n as i16))
                    .collect();
                let Some(values) = values else { continue };
                let key = match tag {
                    VIGNETTING => "SonyVignettingCorrParams",
                    CA => "SonyChromaticAberrationCorrParams",
                    DISTORTION => "SonyDistortionCorrParams",
                    _ => unreachable!(),
                };
                result.insert(key, values);
            } else if tag == SUB_IFDS && (kind == 4 || kind == 13) {
                let count = values.min(MAX_IFDS as u32) as usize;
                let start = if count == 1 {
                    at + 8
                } else if let Some(offset) = u32_at(at + 8).and_then(|n| usize::try_from(n).ok()) {
                    offset
                } else {
                    continue;
                };
                for index in 0..count {
                    if let Some(offset) =
                        u32_at(start + index * 4).and_then(|n| usize::try_from(n).ok())
                        && queued.len() < MAX_IFDS
                        && queued.insert(offset)
                    {
                        pending.push(offset);
                    }
                }
            }
        }
    }
    result
}

fn insert_sony_correction_metadata<B: RawBytes + ?Sized>(
    map: &mut HashMap<String, String>,
    file_bytes: &B,
) {
    for (key, values) in sony_correction_metadata_in(file_bytes) {
        map.insert(
            key.to_string(),
            values
                .into_iter()
                .map(|value| value.to_string())
                .collect::<Vec<_>>()
                .join(" "),
        );
    }
}

pub fn read_exif_data_from_bytes(path: &str, file_bytes: &[u8]) -> HashMap<String, String> {
    read_exif_data_in(path, file_bytes)
}

/// `read_exif_data_from_bytes` over any byte source, such as a `RawFile`
/// that reads only the parts of a file on a network share it looks at.
pub(crate) fn read_exif_data_in<B: RawBytes + ?Sized>(
    path: &str,
    file_bytes: &B,
) -> HashMap<String, String> {
    // A partial read (the share dropped mid-way) would be cached as the
    // photo's EXIF; report nothing instead and read again next time.
    let complete = |map: HashMap<String, String>| {
        if file_bytes.read_failed() {
            HashMap::new()
        } else {
            map
        }
    };
    if is_raw_file(path)
        && let Some(map) = extract_metadata_in(file_bytes)
    {
        return complete(map);
    }

    let mut exif_data = HashMap::new();
    if let Some(exif) = read_exif_in(file_bytes) {
        for field in exif.fields() {
            let raw_val = match &field.value {
                exif::Value::Ascii(_) => match clean_ascii_value(&field.value) {
                    Some(v) => v,
                    None => continue,
                },
                exif::Value::Rational(v) if field.tag == exif::Tag::LensSpecification => {
                    match format_lens_specification(v) {
                        Some(s) => s,
                        None => continue,
                    }
                }
                _ => field.display_value().with_unit(&exif).to_string(),
            };
            exif_data.insert(field.tag.to_string(), truncate_large_exif(&raw_val));
        }
        if !exif_data.contains_key("LensModel")
            && let Some(lens) = panasonic_lens_type(&exif)
        {
            exif_data.insert("LensModel".to_string(), lens);
        }
    }
    complete(exif_data)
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

/// A sidecar copied from the source carries the source's stamp, which never matches the target.
fn clear_exif_stamp(target_image_path: &Path) -> Result<(), String> {
    if load_primary_metadata(target_image_path)
        .exif_stamp
        .is_none()
    {
        return Ok(());
    }
    update_primary_metadata(target_image_path, false, |metadata| {
        metadata.exif_stamp = None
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

#[cfg(test)]
mod card_mode_tests {
    use super::*;
    use crate::library::file_ops::card_mode_test_support::{CardMode, folders, snapshot};

    #[test]
    fn legacy_rrexif_is_kept_on_the_card() {
        let f = folders();
        let exif = r#"{"Make":"Canon"}"#;
        for folder in [&f.dcim, &f.library] {
            fs::remove_file(folder.join("IMG_0001.jpg.rrdata")).unwrap();
            fs::write(folder.join("IMG_0001.jpg.rrexif"), exif).unwrap();
        }
        {
            let _mode = CardMode::on(&f.card);
            let before = snapshot(&f.card);
            let map = read_rrexif_sidecar(&f.dcim.join("IMG_0001.jpg")).unwrap();
            assert_eq!(map["Make"], "Canon");
            assert_eq!(snapshot(&f.card), before);
        }
        let _mode = CardMode::off();
        read_rrexif_sidecar(&f.library.join("IMG_0001.jpg")).unwrap();
        assert!(!f.library.join("IMG_0001.jpg.rrexif").exists());
    }

    #[test]
    fn stale_exif_snapshot_is_not_rewritten_on_the_card() {
        let f = folders();
        let image = f.dcim.join("IMG_0001.jpg");
        fs::write(
            f.dcim.join("IMG_0001.jpg.rrdata"),
            r#"{"version":1,"rating":0,"adjustments":{},"exif":{"Make":"Canon"}}"#,
        )
        .unwrap();
        fs::File::options()
            .write(true)
            .open(&image)
            .unwrap()
            .set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(5))
            .unwrap();
        let _mode = CardMode::on(&f.card);
        let before = snapshot(&f.card);
        assert_eq!(read_rrexif_sidecar(&image).unwrap()["Make"], "Canon");
        assert_eq!(snapshot(&f.card), before);
    }
}

#[cfg(test)]
mod exif_snapshot_tests {
    use super::*;
    use crate::metadata::sidecar::read_exif_data;
    use std::time::{Duration, SystemTime};

    fn tiff_with_make(make: &[u8; 5]) -> Vec<u8> {
        let mut value = make.to_vec();
        value.push(0);
        rating_samples::tiff(true, &[(0x010f, 2, 6, value)])
    }

    fn set_mtime(path: &Path, time: SystemTime) {
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(time)
            .unwrap();
    }

    fn make(exif: &HashMap<String, String>) -> &str {
        exif["Make"].trim_matches('"')
    }

    /// IFD0 holding only the Exif IFD pointer, followed by an Exif IFD.
    fn tiff_with_exif_ifd(entries: &[(u16, u16, u32, Vec<u8>)]) -> Vec<u8> {
        let mut out = b"II".to_vec();
        out.extend(42u16.to_le_bytes());
        out.extend(8u32.to_le_bytes());
        out.extend(1u16.to_le_bytes());
        let exif_at = 8 + 2 + 12 + 4;
        out.extend(0x8769u16.to_le_bytes());
        out.extend(4u16.to_le_bytes());
        out.extend(1u32.to_le_bytes());
        out.extend((exif_at as u32).to_le_bytes());
        out.extend(0u32.to_le_bytes());
        out.extend((entries.len() as u16).to_le_bytes());
        let mut data_offset = exif_at + 2 + entries.len() * 12 + 4;
        let mut data: Vec<u8> = Vec::new();
        for (tag, kind, count, value) in entries {
            out.extend(tag.to_le_bytes());
            out.extend(kind.to_le_bytes());
            out.extend(count.to_le_bytes());
            if value.len() <= 4 {
                let mut inline = value.clone();
                inline.resize(4, 0);
                out.extend(inline);
            } else {
                out.extend((data_offset as u32).to_le_bytes());
                data_offset += value.len();
                data.extend(value);
            }
        }
        out.extend(0u32.to_le_bytes());
        out.extend(data);
        out
    }

    #[test]
    fn focal_length_is_not_fabricated_as_35mm_equivalent() {
        let rational = [18000u32.to_le_bytes(), 1000u32.to_le_bytes()].concat();
        let without_equivalent = tiff_with_exif_ifd(&[(0x920a, 5, 1, rational.clone())]);
        let map = extract_metadata(&without_equivalent).unwrap();
        assert_eq!(map["FocalLength"], "18");
        assert!(!map.contains_key("FocalLengthIn35mmFilm"));

        let with_equivalent = tiff_with_exif_ifd(&[
            (0x920a, 5, 1, rational),
            (0xa405, 3, 1, 29u16.to_le_bytes().to_vec()),
        ]);
        let map = extract_metadata(&with_equivalent).unwrap();
        assert_eq!(map["FocalLength"], "18");
        assert!(map["FocalLengthIn35mmFilm"].starts_with("29"));
    }

    #[test]
    fn changed_source_replaces_a_stamped_snapshot_and_keeps_user_fields() {
        let dir = tempfile::tempdir().unwrap();
        let image = dir.path().join("photo.tif");
        fs::write(&image, tiff_with_make(b"Canon")).unwrap();
        update_primary_metadata(&image, true, |_| {}).unwrap();
        let first = read_exif_data(&image.to_string_lossy(), &fs::read(&image).unwrap());
        assert_eq!(make(&first), "Canon");
        assert_eq!(
            load_primary_metadata(&image).exif_stamp,
            get_file_stamp(&image)
        );
        update_primary_metadata(&image, false, |m| {
            let exif = m.exif.as_mut().unwrap();
            exif.insert("Artist".into(), "Me".into());
        })
        .unwrap();
        assert_eq!(make(&read_rrexif_sidecar(&image).unwrap()), "Canon");

        fs::write(&image, tiff_with_make(b"Nikon")).unwrap();
        set_mtime(&image, SystemTime::now() + Duration::from_secs(5));
        let after = read_rrexif_sidecar(&image).unwrap();
        assert_eq!(make(&after), "Nikon");
        assert_eq!(after["Artist"], "Me");
        let stored = load_primary_metadata(&image);
        assert_eq!(make(stored.exif.as_ref().unwrap()), "Nikon");
        assert_eq!(stored.exif_stamp, get_file_stamp(&image));
    }

    #[test]
    fn unstamped_snapshot_is_refreshed_only_when_the_source_is_newer() {
        let dir = tempfile::tempdir().unwrap();
        let image = dir.path().join("photo.tif");
        fs::write(&image, tiff_with_make(b"Nikon")).unwrap();
        set_mtime(&image, SystemTime::now() - Duration::from_secs(60));
        update_primary_metadata(&image, true, |m| {
            m.exif = Some(HashMap::from([
                ("Make".to_string(), "Canon".to_string()),
                ("Artist".to_string(), "Me".to_string()),
            ]));
        })
        .unwrap();
        assert_eq!(make(&read_rrexif_sidecar(&image).unwrap()), "Canon");
        assert!(load_primary_metadata(&image).exif_stamp.is_none());

        set_mtime(&image, SystemTime::now() + Duration::from_secs(5));
        let after = read_rrexif_sidecar(&image).unwrap();
        assert_eq!(make(&after), "Nikon");
        assert_eq!(after["Artist"], "Me");
        assert_eq!(
            load_primary_metadata(&image).exif_stamp,
            get_file_stamp(&image)
        );
    }

    #[test]
    fn refresh_merges_from_the_locked_sidecar_and_takes_new_file_values() {
        let dir = tempfile::tempdir().unwrap();
        let image = dir.path().join("photo.tif");
        let mut artist = b"Studio".to_vec();
        artist.push(0);
        let mut nikon = b"Nikon".to_vec();
        nikon.push(0);
        fs::write(
            &image,
            rating_samples::tiff(true, &[(0x010f, 2, 6, nikon), (0x013b, 2, 7, artist)]),
        )
        .unwrap();
        let old = HashMap::from([("Make".to_string(), "Canon".to_string())]);
        update_primary_metadata(&image, true, |m| {
            let mut edited = old.clone();
            edited.insert("Copyright".into(), "Me".into());
            m.exif = Some(edited);
        })
        .unwrap();

        // `old` is the copy read before the lock; the Copyright edit landed after it.
        let after = refresh_exif_snapshot(&image, old);
        assert_eq!(make(&after), "Nikon");
        assert_eq!(after["Artist"].trim_matches('"'), "Studio");
        assert_eq!(after["Copyright"], "Me");
        assert_eq!(load_primary_metadata(&image).exif, Some(after));
    }

    /// Every file under `root` with its bytes and mtime, so a rewrite with equal bytes shows.
    fn tree(root: &Path) -> std::collections::BTreeMap<PathBuf, (Option<Vec<u8>>, SystemTime)> {
        walkdir::WalkDir::new(root)
            .into_iter()
            .filter_map(Result::ok)
            .map(|entry| {
                let bytes = entry
                    .file_type()
                    .is_file()
                    .then(|| fs::read(entry.path()).unwrap());
                let modified = entry.metadata().unwrap().modified().unwrap();
                (entry.path().to_path_buf(), (bytes, modified))
            })
            .collect()
    }

    /// Makes a folder read-only for the test and restores it afterwards so the tempdir can go.
    #[cfg(unix)]
    struct ReadOnlyDir(PathBuf);

    #[cfg(unix)]
    impl ReadOnlyDir {
        /// `None` when the folder stays writable anyway (running as root).
        fn lock(path: &Path) -> Option<Self> {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o555)).unwrap();
            let guard = Self(path.to_path_buf());
            let probe = path.join("probe");
            if fs::write(&probe, b"").is_ok() {
                let _ = fs::remove_file(probe);
                return None;
            }
            Some(guard)
        }
    }

    #[cfg(unix)]
    impl Drop for ReadOnlyDir {
        fn drop(&mut self) {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755));
        }
    }

    #[cfg(unix)]
    #[test]
    fn failed_write_back_serves_the_file_exif_without_parsing_it_again() {
        let dir = tempfile::tempdir().unwrap();
        let image = dir.path().join("photo.tif");
        fs::write(&image, tiff_with_make(b"Canon")).unwrap();
        update_primary_metadata(&image, true, |m| {
            m.exif = Some(HashMap::from([
                ("Make".to_string(), "Canon".to_string()),
                ("Artist".to_string(), "Me".to_string()),
            ]));
            m.exif_stamp = get_file_stamp(&image);
        })
        .unwrap();
        fs::write(&image, tiff_with_make(b"Nikon")).unwrap();
        set_mtime(&image, SystemTime::now() + Duration::from_secs(5));
        let nikon_mtime = fs::metadata(&image).unwrap().modified().unwrap();
        let sidecar = get_primary_sidecar_path(&image);
        let sidecar_before = fs::read(&sidecar).unwrap();

        let Some(_readonly) = ReadOnlyDir::lock(dir.path()) else {
            return;
        };
        let first = read_rrexif_sidecar(&image).unwrap();
        assert_eq!(make(&first), "Nikon");
        assert_eq!(first["Artist"], "Me");
        assert_eq!(fs::read(&sidecar).unwrap(), sidecar_before);

        // Same size and mtime, different tag: only a second parse would see "Leica".
        fs::write(&image, tiff_with_make(b"Leica")).unwrap();
        set_mtime(&image, nikon_mtime);
        assert_eq!(get_file_stamp(&image).unwrap().0, {
            nikon_mtime
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        });
        let second = read_rrexif_sidecar(&image).unwrap();
        assert_eq!(make(&second), "Nikon", "the file was parsed again");
        assert_eq!(second["Artist"], "Me");

        // A real change to the file is picked up again.
        fs::write(&image, tiff_with_make(b"Sony!")).unwrap();
        set_mtime(&image, nikon_mtime + Duration::from_secs(5));
        assert_eq!(make(&read_rrexif_sidecar(&image).unwrap()), "Sony!");
        assert_eq!(fs::read(&sidecar).unwrap(), sidecar_before);
    }

    #[cfg(unix)]
    #[test]
    fn write_back_works_again_once_the_folder_is_writable() {
        let dir = tempfile::tempdir().unwrap();
        let image = dir.path().join("photo.tif");
        fs::write(&image, tiff_with_make(b"Canon")).unwrap();
        update_primary_metadata(&image, true, |m| {
            m.exif = Some(HashMap::from([("Make".to_string(), "Canon".to_string())]));
            m.exif_stamp = get_file_stamp(&image);
        })
        .unwrap();
        fs::write(&image, tiff_with_make(b"Nikon")).unwrap();
        set_mtime(&image, SystemTime::now() + Duration::from_secs(5));

        let Some(readonly) = ReadOnlyDir::lock(dir.path()) else {
            return;
        };
        assert_eq!(make(&read_rrexif_sidecar(&image).unwrap()), "Nikon");
        assert_eq!(
            make(load_primary_metadata(&image).exif.as_ref().unwrap()),
            "Canon"
        );
        drop(readonly);

        // The file changes again once the folder is writable: the refresh is saved.
        fs::write(&image, tiff_with_make(b"Leica")).unwrap();
        set_mtime(&image, SystemTime::now() + Duration::from_secs(10));
        assert_eq!(make(&read_rrexif_sidecar(&image).unwrap()), "Leica");
        let stored = load_primary_metadata(&image);
        assert_eq!(make(stored.exif.as_ref().unwrap()), "Leica");
        assert_eq!(stored.exif_stamp, get_file_stamp(&image));
    }

    #[test]
    fn read_only_reads_never_write_and_return_the_stored_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path();

        // A stale stamped snapshot whose Make no longer matches the file.
        let stale = folder.join("stale.tif");
        fs::write(&stale, tiff_with_make(b"Canon")).unwrap();
        update_primary_metadata(&stale, true, |m| {
            m.exif = Some(HashMap::from([("Make".to_string(), "Canon".to_string())]));
            m.exif_stamp = get_file_stamp(&stale);
        })
        .unwrap();
        fs::write(&stale, tiff_with_make(b"Nikon")).unwrap();
        set_mtime(&stale, SystemTime::now() + Duration::from_secs(5));

        // A sidecar a normal read would auto-heal: one EXIF value over the 500-byte limit.
        let bloated = folder.join("bloated.tif");
        fs::write(&bloated, tiff_with_make(b"Canon")).unwrap();
        fs::write(
            get_primary_sidecar_path(&bloated),
            format!(
                r#"{{"version":1,"rating":0,"adjustments":{{}},"exif":{{"Make":"Canon","MakerNote":"{}"}}}}"#,
                "x".repeat(900)
            ),
        )
        .unwrap();

        // A legacy `.rrexif` a normal read would migrate and delete.
        let legacy = folder.join("legacy.tif");
        fs::write(&legacy, tiff_with_make(b"Canon")).unwrap();
        fs::write(get_rrexif_path(&legacy), r#"{"Make":"Canon"}"#).unwrap();

        // A photo with no stored EXIF at all.
        let bare = folder.join("bare.tif");
        fs::write(&bare, tiff_with_make(b"Nikon")).unwrap();

        // Folder-cache entries: one current, one stale (its file changed after it was cached).
        let cached = folder.join("cached.tif");
        let cached_stale = folder.join("cached-stale.tif");
        for path in [&cached, &cached_stale] {
            fs::write(path, tiff_with_make(b"Nikon")).unwrap();
            save_exif_to_rrcache(
                path,
                HashMap::from([("Make".to_string(), "Cached".to_string())]),
            );
        }
        set_mtime(&cached_stale, SystemTime::now() + Duration::from_secs(5));
        // Settle the seeding itself, so only the reads below can mark the folder dirty.
        crate::metadata::exif_cache::flush_all_dirty_caches();
        assert!(!crate::metadata::exif_cache::folder_cache_is_dirty(folder));

        let before = tree(folder);
        assert_eq!(
            make(&read_rrexif_sidecar_read_only(&cached).unwrap()),
            "Cached"
        );
        assert!(read_rrexif_sidecar_read_only(&cached_stale).is_none());
        assert_eq!(
            make(&read_rrexif_sidecar_read_only(&stale).unwrap()),
            "Canon"
        );
        assert_eq!(
            make(&read_rrexif_sidecar_read_only(&bloated).unwrap()),
            "Canon"
        );
        assert_eq!(
            make(&read_rrexif_sidecar_read_only(&legacy).unwrap()),
            "Canon"
        );
        assert!(read_rrexif_sidecar_read_only(&bare).is_none());
        for path in [&stale, &bloated, &legacy, &bare, &cached, &cached_stale] {
            let bytes = fs::read(path).unwrap();
            let exif =
                crate::metadata::sidecar::read_exif_data_read_only(&path.to_string_lossy(), &bytes);
            assert!(!exif.is_empty(), "{}", path.display());
        }
        assert_eq!(tree(folder), before);
        // Reading a stale folder-cache entry would have removed it and marked the folder dirty.
        assert!(!crate::metadata::exif_cache::folder_cache_is_dirty(folder));
        assert!(get_rrexif_path(&legacy).exists());
        assert!(!get_primary_sidecar_path(&bare).exists());
    }

    #[test]
    fn derived_target_drops_a_copied_stamp_when_the_source_has_no_exif() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.bin");
        let target = dir.path().join("target.tif");
        fs::write(&source, b"no exif").unwrap();
        fs::write(&target, tiff_with_make(b"Nikon")).unwrap();
        update_primary_metadata(&target, true, |m| m.exif_stamp = Some((1, 2))).unwrap();
        write_rrexif_sidecar(&source.to_string_lossy(), &target).unwrap();
        assert!(load_primary_metadata(&target).exif_stamp.is_none());
    }
}

#[cfg(test)]
pub mod rating_samples {
    pub fn xmp_packet(rating: &str) -> Vec<u8> {
        format!(
            "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\
             <x:xmpmeta xmlns:x=\"adobe:ns:meta/\" x:xmptk=\"XMP Core 5.1.2\">\
             <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\
             <rdf:Description rdf:about=\"\" xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\" \
             xmp:Rating=\"{rating}\"/></rdf:RDF></x:xmpmeta><?xpacket end=\"w\"?>"
        )
        .into_bytes()
    }

    /// A TIFF with one IFD; values longer than four bytes go after the IFD.
    pub fn tiff(little: bool, entries: &[(u16, u16, u32, Vec<u8>)]) -> Vec<u8> {
        let u16b = |v: u16| {
            if little {
                v.to_le_bytes()
            } else {
                v.to_be_bytes()
            }
        };
        let u32b = |v: u32| {
            if little {
                v.to_le_bytes()
            } else {
                v.to_be_bytes()
            }
        };
        let mut out = if little {
            b"II".to_vec()
        } else {
            b"MM".to_vec()
        };
        out.extend(u16b(42));
        out.extend(u32b(8));
        out.extend(u16b(entries.len() as u16));
        let mut data_offset = 8 + 2 + entries.len() * 12 + 4;
        let mut data: Vec<u8> = Vec::new();
        for (tag, kind, count, value) in entries {
            out.extend(u16b(*tag));
            out.extend(u16b(*kind));
            out.extend(u32b(*count));
            if value.len() <= 4 {
                let mut inline = value.clone();
                inline.resize(4, 0);
                out.extend(inline);
            } else {
                out.extend(u32b(data_offset as u32));
                data_offset += value.len();
                data.extend(value);
            }
        }
        out.extend(u32b(0));
        out.extend(data);
        out
    }

    /// Laid out like a Sony ARW: IFD0 with Make, Model, the EXIF Rating tag
    /// and the XMP packet (tag 700).
    pub fn sony_arw(little: bool, xmp_rating: Option<&str>, exif_rating: Option<u16>) -> Vec<u8> {
        let short = |v: u16| {
            if little {
                v.to_le_bytes()
            } else {
                v.to_be_bytes()
            }
            .to_vec()
        };
        let mut entries = vec![
            (0x010f, 2, 5, b"SONY\0".to_vec()),
            (0x0110, 2, 10, b"ILCE-7CM2\0".to_vec()),
        ];
        if let Some(rating) = exif_rating {
            entries.push((0x4746, 3, 1, short(rating)));
        }
        if let Some(rating) = xmp_rating {
            let packet = xmp_packet(rating);
            entries.push((0x02bc, 1, packet.len() as u32, packet));
        }
        tiff(little, &entries)
    }

    pub fn jpeg(segments: &[(u8, Vec<u8>)]) -> Vec<u8> {
        let mut out = vec![0xff, 0xd8];
        for (marker, payload) in segments {
            out.extend([0xff, *marker]);
            out.extend(((payload.len() + 2) as u16).to_be_bytes());
            out.extend(payload);
        }
        out.extend([0xff, 0xda, 0x00, 0x02, 0xff, 0xd9]);
        out
    }

    pub fn xmp_app1(rating: &str) -> (u8, Vec<u8>) {
        let mut payload = b"http://ns.adobe.com/xap/1.0/\0".to_vec();
        payload.extend(xmp_packet(rating));
        (0xe1, payload)
    }

    pub fn exif_app1(rating: u16) -> (u8, Vec<u8>) {
        let mut payload = b"Exif\0\0".to_vec();
        payload.extend(tiff(
            false,
            &[(0x4746, 3, 1, rating.to_be_bytes().to_vec())],
        ));
        (0xe1, payload)
    }
}

#[cfg(test)]
mod tests {
    use super::rating_samples::*;
    use super::{
        XMP_UUID, parse_xmp_rating, read_image_rating, sony_correction_metadata, xmp_rating,
    };
    use std::io::Cursor;

    fn rating(bytes: &[u8]) -> Option<u8> {
        read_image_rating(&mut Cursor::new(bytes))
    }

    #[test]
    fn xmp_attribute_rating() {
        assert_eq!(
            xmp_rating(b"<rdf:Description xmp:Rating=\"4\"></rdf:Description>"),
            Some(4)
        );
        assert_eq!(xmp_rating(b"<rdf:Description xmp:Rating='2'/>"), Some(2));
        assert_eq!(
            xmp_rating(b"<rdf:Description xap:Rating = \" 1 \"/>"),
            Some(1)
        );
    }

    #[test]
    fn xmp_element_rating() {
        assert_eq!(
            xmp_rating(b"<rdf:Description><xmp:Rating>3</xmp:Rating></rdf:Description>"),
            Some(3)
        );
    }

    #[test]
    fn xmp_rating_mapping() {
        assert_eq!(parse_xmp_rating("-1"), None);
        assert_eq!(parse_xmp_rating("0"), Some(0));
        assert_eq!(parse_xmp_rating("5"), Some(5));
        assert_eq!(parse_xmp_rating("7"), None);
        assert_eq!(parse_xmp_rating("abc"), None);
        assert_eq!(parse_xmp_rating("99999999999"), None);
        assert_eq!(xmp_rating(b"<rdf:RDF></rdf:RDF> no rating present"), None);
    }

    #[test]
    fn sony_arw_xmp_rating_both_byte_orders() {
        for little in [true, false] {
            assert_eq!(rating(&sony_arw(little, Some("3"), None)), Some(3));
            assert_eq!(rating(&sony_arw(little, None, Some(4))), Some(4));
            assert_eq!(rating(&sony_arw(little, Some("5"), Some(1))), Some(5));
            assert_eq!(rating(&sony_arw(little, Some("0"), None)), Some(0));
            assert_eq!(rating(&sony_arw(little, None, None)), None);
        }
    }

    #[test]
    fn rejected_or_out_of_range_xmp_falls_back_to_exif() {
        assert_eq!(rating(&sony_arw(true, Some("-1"), Some(2))), Some(2));
        assert_eq!(rating(&sony_arw(true, Some("9"), None)), None);
        assert_eq!(rating(&sony_arw(true, None, Some(9))), None);
    }

    #[test]
    fn exif_sub_ifd_rating() {
        // IFD0 points to an EXIF IFD at offset 26 that holds the Rating tag.
        let mut bytes = b"II*\0\x08\0\0\0".to_vec();
        bytes.extend(1u16.to_le_bytes());
        bytes.extend([0x69, 0x87, 4, 0, 1, 0, 0, 0, 26, 0, 0, 0]);
        bytes.extend(0u32.to_le_bytes());
        bytes.extend(1u16.to_le_bytes());
        bytes.extend([0x46, 0x47, 3, 0, 1, 0, 0, 0, 2, 0, 0, 0]);
        bytes.extend(0u32.to_le_bytes());
        assert_eq!(rating(&bytes), Some(2));
    }

    #[test]
    fn sony_correction_parser_bounds_malformed_subifd_fanout() {
        let mut bytes = b"II*\0\x08\0\0\0".to_vec();
        bytes.extend(1u16.to_le_bytes());
        // IFD0 points at 32 otherwise-empty IFDs. The parser must dedupe and
        // bound this graph before queueing more offsets from untrusted input.
        bytes.extend([0x4a, 0x01, 4, 0, 32, 0, 0, 0, 26, 0, 0, 0]);
        bytes.extend(0u32.to_le_bytes());
        bytes.resize(26 + 32 * 4, 0);
        for index in 0..32 {
            let offset = 154 + index * 2;
            bytes[26 + index * 4..30 + index * 4].copy_from_slice(&(offset as u32).to_le_bytes());
        }
        bytes.resize(218, 0); // each referenced IFD has a zero entry count

        assert!(sony_correction_metadata(&bytes).is_empty());
    }

    #[test]
    fn jpeg_ratings() {
        assert_eq!(rating(&jpeg(&[xmp_app1("4")])), Some(4));
        assert_eq!(rating(&jpeg(&[exif_app1(2)])), Some(2));
        assert_eq!(rating(&jpeg(&[exif_app1(2), xmp_app1("5")])), Some(5));
        assert_eq!(rating(&jpeg(&[(0xe0, b"JFIF\0".to_vec())])), None);
    }

    #[test]
    fn fuji_raf_embedded_jpeg() {
        let jpeg = jpeg(&[exif_app1(1), xmp_app1("3")]);
        let mut bytes = b"FUJIFILMCCD-RAW 0201FF383501".to_vec();
        bytes.resize(84, 0);
        bytes.extend(100u32.to_be_bytes());
        bytes.extend((jpeg.len() as u32).to_be_bytes());
        bytes.resize(100, 0);
        bytes.extend(jpeg);
        assert_eq!(rating(&bytes), Some(3));
    }

    #[test]
    fn canon_cr3_xmp_box() {
        let mut bytes = Vec::new();
        bytes.extend(16u32.to_be_bytes());
        bytes.extend(b"ftypcrx \0\0\0\x01");
        bytes.extend(12u32.to_be_bytes());
        bytes.extend(b"moov\0\0\0\0");
        let packet = xmp_packet("2");
        bytes.extend(((8 + 16 + packet.len()) as u32).to_be_bytes());
        bytes.extend(b"uuid");
        bytes.extend(XMP_UUID);
        bytes.extend(packet);
        assert_eq!(rating(&bytes), Some(2));
    }

    #[test]
    fn malformed_data_returns_none() {
        let le = |v: u32| v.to_le_bytes();
        let cases: Vec<Vec<u8>> = vec![
            vec![],
            b"II*\0".to_vec(),
            vec![0x42; 4096],
            // IFD offset past the end of the file.
            [b"II*\0".as_slice(), &le(0xffff_fff0), &[0; 8]].concat(),
            // Wrong TIFF magic.
            [b"II\x2b\0".as_slice(), &le(8), &[0; 8]].concat(),
            // 65535 entries claimed, none present.
            [b"II*\0".as_slice(), &le(8), &[0xff, 0xff], &[0; 8]].concat(),
            // IFD0 whose next-IFD pointer is itself.
            [
                b"II*\0".as_slice(),
                &le(8),
                &[1, 0, 0x0f, 1, 2, 0, 1, 0, 0, 0, 0, 0, 0, 0],
                &le(8),
            ]
            .concat(),
            // XMP packet claiming 4 GiB, and one pointing past the end.
            tiff(true, &[(0x02bc, 7, u32::MAX, le(64).to_vec())]),
            tiff(true, &[(0x02bc, 7, 64, le(0xffff_0000).to_vec())]),
            // JPEG with a segment length below 2, and a truncated APP1.
            vec![
                0xff, 0xd8, 0xff, 0xe1, 0x00, 0x01, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            ],
            vec![
                0xff, 0xd8, 0xff, 0xe1, 0xff, 0xff, b'E', b'x', b'i', b'f', 0, 0, 0, 0, 0, 0,
            ],
            // ISO BMFF boxes with size 0, a zero 64-bit size, and an overflowing one.
            [&0u32.to_be_bytes()[..], b"ftypcrx \0\0\0\0"].concat(),
            [
                &1u32.to_be_bytes()[..],
                b"ftyp",
                &0u64.to_be_bytes(),
                b"crx ",
            ]
            .concat(),
            [
                &1u32.to_be_bytes()[..],
                b"ftyp",
                &u64::MAX.to_be_bytes(),
                b"crx ",
            ]
            .concat(),
            // RAF whose JPEG offset is past the end.
            [
                b"FUJIFILMCCD-RAW ".as_slice(),
                &[0; 68],
                &u32::MAX.to_be_bytes(),
                &[0; 8],
            ]
            .concat(),
        ];
        for (i, bytes) in cases.iter().enumerate() {
            assert_eq!(rating(bytes), None, "case {i}");
        }
    }

    #[test]
    fn truncated_and_corrupted_files_do_not_panic() {
        let samples = [
            sony_arw(true, Some("3"), Some(3)),
            sony_arw(false, Some("3"), Some(3)),
            jpeg(&[exif_app1(2), xmp_app1("4")]),
        ];
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        for sample in &samples {
            for len in 0..sample.len() {
                let _ = rating(&sample[..len]);
            }
            for _ in 0..2000 {
                let mut bytes = sample.clone();
                for _ in 0..4 {
                    seed ^= seed << 13;
                    seed ^= seed >> 7;
                    seed ^= seed << 17;
                    let at = (seed as usize) % bytes.len();
                    bytes[at] = (seed >> 32) as u8;
                }
                if let Some(r) = rating(&bytes) {
                    assert!(r <= 5);
                }
            }
        }
    }
}

#[cfg(test)]
mod capture_offset_tests {
    use super::*;
    use little_exif::exif_tag::ExifTag;
    use little_exif::metadata::Metadata;

    const EXIF_DATETIME_FORMAT: &str = "%Y:%m:%d %H:%M:%S";

    #[test]
    fn real_jpeg_capture_offset_is_read_without_rewriting_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hawaii.jpg");
        image::RgbImage::from_pixel(8, 6, image::Rgb([40, 90, 120]))
            .save(&path)
            .unwrap();
        let mut metadata = Metadata::new();
        metadata.set_tag(ExifTag::DateTimeOriginal("2026:10:19 23:30:00".into()));
        metadata.set_tag(ExifTag::OffsetTimeOriginal("-10:00".into()));
        metadata.write_to_file(&path).unwrap();
        let before = std::fs::read(&path).unwrap();
        let expected = DateTime::parse_from_rfc3339("2026-10-20T09:30:00Z")
            .unwrap()
            .with_timezone(&Utc);
        assert_eq!(try_get_exif_creation_date(&path), Some(expected));
        let decoded = extract_metadata(&before).unwrap();
        assert_eq!(
            decoded.get("OffsetTimeOriginal").map(String::as_str),
            Some("-10:00")
        );
        assert_eq!(std::fs::read(path).unwrap(), before);
    }

    #[test]
    fn raw_offsets_cover_rollovers_fractional_zones_and_invalid_fallbacks() {
        for (date, offset, expected) in [
            ("2026:10:19 23:30:00", "-10:00", "2026-10-20T09:30:00Z"),
            ("2026-10-20 18:30:00", "+09:00", "2026-10-20T09:30:00Z"),
            ("2026:01:01 00:15:00", "+05:45", "2025-12-31T18:30:00Z"),
            ("2026:01:01 00:00:00", "Z", "2026-01-01T00:00:00Z"),
        ] {
            let actual = parse_raw_creation_date(Some(date), [Some(offset), None]);
            assert_eq!(
                actual,
                Some(
                    DateTime::parse_from_rfc3339(expected)
                        .unwrap()
                        .with_timezone(&Utc)
                )
            );
        }
        for bad in ["+24:00", "-10:60", "9:00", "no zone", "+é:00"] {
            assert!(parse_capture_offset(bad).is_none());
        }
        let date = "2026:10:19 23:30:00";
        let legacy = creation_datetime_to_utc(
            NaiveDateTime::parse_from_str(date, EXIF_DATETIME_FORMAT).unwrap(),
        );
        assert_eq!(
            parse_raw_creation_date(Some(date), [Some("invalid"), None]),
            Some(legacy)
        );
        assert_eq!(
            parse_raw_creation_date(Some(date), [Some("invalid"), Some("-10:00")]),
            parse_raw_creation_date(Some(date), [Some("-10:00"), None])
        );
    }
}

#[cfg(test)]
mod readonly_query_tests {
    use super::*;
    use crate::metadata::exif_cache::{get_file_stamp, query_cache_file};
    use little_exif::exif_tag::ExifTag;
    use little_exif::filetype::FileExtension;
    use little_exif::metadata::Metadata;

    fn snapshot(paths: &[&Path]) -> Vec<(Vec<u8>, std::time::SystemTime)> {
        paths
            .iter()
            .map(|p| {
                (
                    fs::read(p).unwrap(),
                    p.metadata().unwrap().modified().unwrap(),
                )
            })
            .collect()
    }

    #[test]
    fn queries_preserve_long_primary_legacy_physical_exif_and_cache_files() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("source.jpg");
        let mut encoded = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(2, 1, image::Rgb([30, 60, 90])))
            .write_to(&mut encoded, image::ImageFormat::Jpeg)
            .unwrap();
        let mut bytes = encoded.into_inner();
        let mut tags = Metadata::new();
        tags.set_tag(ExifTag::Make("Canon".into()));
        tags.write_to_vec(&mut bytes, FileExtension::JPEG).unwrap();
        fs::write(&source, &bytes).unwrap();
        let primary = get_primary_sidecar_path(&source);
        let legacy = get_rrexif_path(&source);
        let cache = directory.path().join("exif-cache.json");
        fs::write(&legacy, r#"{"Make":"Legacy","unknown":"keep"}"#).unwrap();
        let (mtime, size) = get_file_stamp(&source).unwrap();
        fs::write(
            &cache,
            serde_json::to_vec(&serde_json::json!({
                "source.jpg": {
                    "mtime_ns": mtime,
                    "size": size,
                    "data": { "Make": "Cache" },
                    "future": 42
                }
            }))
            .unwrap(),
        )
        .unwrap();
        for primary_exif in [
            serde_json::json!({"Make":"Primary","LongField":"z".repeat(900)}),
            serde_json::Value::Null,
        ] {
            fs::write(
                &primary,
                serde_json::to_vec(&serde_json::json!({
                    "version": 1,
                    "rating": 0,
                    "exif": primary_exif,
                    "adjustments": { "exposure": 0.7 },
                    "future_owner_field": { "keep": true }
                }))
                .unwrap(),
            )
            .unwrap();
            serde_json::from_slice::<ImageMetadata>(&fs::read(&primary).unwrap()).unwrap();
            let paths = [
                source.as_path(),
                primary.as_path(),
                legacy.as_path(),
                cache.as_path(),
            ];
            let before = snapshot(&paths);
            let exif = read_exif_for_query(&primary, &source).unwrap();
            if primary_exif.is_null() {
                assert_eq!(exif["Make"], "Legacy");
            } else {
                assert_eq!(exif["Make"], "Primary");
                assert!(exif["LongField"].len() < 500);
            }
            assert_eq!(query_cache_file(&source, &cache).unwrap()["Make"], "Cache");
            assert_eq!(snapshot(&paths), before);
        }
        fs::remove_file(&legacy).unwrap();
        let paths = [source.as_path(), primary.as_path(), cache.as_path()];
        let before = snapshot(&paths);
        assert_eq!(
            read_exif_for_query(&primary, &source).unwrap()["Make"],
            "Canon"
        );
        assert_eq!(snapshot(&paths), before);
        let virtual_sidecar = directory.path().join("source-copy.rrdata");
        fs::write(
            &virtual_sidecar,
            r#"{"version":1,"rating":0,"adjustments":{"exposure":1},"future":"keep"}"#,
        )
        .unwrap();
        fs::write(
            &primary,
            r#"{"version":1,"rating":0,"adjustments":null,"exif":{"Make":"Physical primary"},"future":"keep"}"#,
        )
        .unwrap();
        let paths = [
            source.as_path(),
            primary.as_path(),
            virtual_sidecar.as_path(),
            cache.as_path(),
        ];
        let before = snapshot(&paths);
        assert_eq!(
            read_exif_for_query(&virtual_sidecar, &source).unwrap()["Make"],
            "Physical primary"
        );
        assert_eq!(snapshot(&paths), before);
    }
}

#[cfg(test)]
mod panasonic_lens_type_tests {
    use super::*;

    /// A TIFF with an EXIF IFD whose Panasonic MakerNote holds LensType (0x0051) out of line,
    /// padded with NULs and junk the way the G3's embedded JPEG stores it (CyberTimon/RapidRAW#2340).
    fn tiff_with_lens_type(little_endian: bool, lens_type: &[u8]) -> Vec<u8> {
        let u16b = |v: u16| {
            if little_endian {
                v.to_le_bytes()
            } else {
                v.to_be_bytes()
            }
        };
        let u32b = |v: u32| {
            if little_endian {
                v.to_le_bytes()
            } else {
                v.to_be_bytes()
            }
        };
        let entry = |tag: u16, kind: u16, count: u32, value: u32| {
            [&u16b(tag)[..], &u16b(kind), &u32b(count), &u32b(value)].concat()
        };
        let mut note = b"Panasonic\0\0\0".to_vec();
        note.extend(u16b(1));
        let note_offset = 8 + 18 + 18;
        let lens_offset = note_offset + note.len() as u32 + 12 + 4;
        note.extend(entry(0x0051, 2, lens_type.len() as u32, lens_offset));
        note.extend(u32b(0));

        let mut tiff = if little_endian {
            b"II*\0".to_vec()
        } else {
            b"MM\0*".to_vec()
        };
        tiff.extend(u32b(8));
        tiff.extend(u16b(1));
        tiff.extend(entry(0x8769, 4, 1, 8 + 18));
        tiff.extend(u32b(0));
        tiff.extend(u16b(1));
        tiff.extend(entry(0x927c, 7, note.len() as u32, note_offset));
        tiff.extend(u32b(0));
        assert_eq!(tiff.len() as u32, note_offset);
        tiff.extend(note);
        assert_eq!(tiff.len() as u32, lens_offset);
        tiff.extend(lens_type);
        tiff
    }

    #[test]
    fn panasonic_lens_type_is_read_like_exiftool_in_both_byte_orders() {
        for little_endian in [true, false] {
            let tiff = tiff_with_lens_type(little_endian, b"LUMIX G 25/F1.7\0\0 \0\0\0\0\0");
            let exif = exif::Reader::new().read_raw(tiff).unwrap();
            assert_eq!(
                panasonic_lens_type(&exif).as_deref(),
                Some("LUMIX G 25mm F1.7")
            );
        }
        let zoom = tiff_with_lens_type(true, b"LUMIX G VARIO 14-42/F3.5-5.6 II\0");
        let exif = exif::Reader::new().read_raw(zoom).unwrap();
        assert_eq!(
            panasonic_lens_type(&exif).as_deref(),
            Some("LUMIX G VARIO 14-42mm F3.5-5.6 II")
        );
    }

    #[test]
    fn other_maker_notes_are_ignored() {
        let mut tiff = tiff_with_lens_type(true, b"LUMIX G 25/F1.7\0");
        let note = tiff.windows(9).position(|w| w == b"Panasonic").unwrap();
        tiff[note..note + 9].copy_from_slice(b"Olympus\0\0");
        let exif = exif::Reader::new().read_raw(tiff).unwrap();
        assert_eq!(panasonic_lens_type(&exif), None);
    }
}

#[cfg(test)]
mod ranged_container_tests {
    use super::*;
    use crate::decode::rapidroom_image_loader::{FileRanges, RawFile};

    /// A JPEG whose APP1 holds a one-tag EXIF block (Make = SONY), followed
    /// by 2 MB that the EXIF reader has no reason to touch.
    fn jpeg_with_make() -> Vec<u8> {
        let tiff = b"II*\0\x08\0\0\0\x01\0\x0f\x01\x02\0\x05\0\0\0\x1a\0\0\0\0\0\0\0SONY\0";
        let mut image = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(16, 16)
            .write_to(&mut image, image::ImageFormat::Jpeg)
            .unwrap();
        let image = image.into_inner();
        let mut out = image[..2].to_vec();
        out.extend_from_slice(&[0xFF, 0xE1]);
        out.extend_from_slice(&((2 + 6 + tiff.len()) as u16).to_be_bytes());
        out.extend_from_slice(b"Exif\0\0");
        out.extend_from_slice(tiff);
        out.extend_from_slice(&image[2..]);
        out.resize(out.len() + (2 << 20), 0);
        out
    }

    fn make(exif: &Option<exif::Exif>) -> Option<String> {
        let field = exif
            .as_ref()?
            .get_field(exif::Tag::Make, exif::In::PRIMARY)?;
        Some(field.display_value().to_string())
    }

    /// Non-TIFF files (JPEG, HEIF, ORF, RW2, RAF, CR3) go to the container
    /// reader. On a share it reads through a buffered reader over the chunks,
    /// so only the first chunk is fetched, and a file cut short gives nothing.
    #[test]
    fn container_exif_reads_only_the_chunks_it_reaches() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("photo.jpg");
        let bytes = jpeg_with_make();
        std::fs::write(&path, &bytes).unwrap();

        let mapped = read_exif_in(&bytes[..]);
        assert_eq!(make(&mapped).as_deref(), Some("\"SONY\""));
        let ranges = FileRanges::open(&path).unwrap();
        assert_eq!(make(&read_exif_in(&ranges)), make(&mapped));
        assert_eq!(ranges.chunks_read(), 1);

        let file = RawFile::Ranges(FileRanges::open(&path).unwrap());
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(10)
            .unwrap();
        assert!(read_exif_in(&file).is_none());
    }
}
