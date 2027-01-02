use super::*;
use crate::metadata::rapidroom_edit_of::{self, is_same_shot};
use std::borrow::Cow;

#[path = "rapidroom_tiff_header.rs"]
mod tiff_header;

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

pub fn creation_datetime_with_offset(
    dt: NaiveDateTime,
    offset: Option<FixedOffset>,
) -> DateTime<Utc> {
    offset
        .and_then(|zone| zone.from_local_datetime(&dt).single())
        .map(|date| date.with_timezone(&Utc))
        .unwrap_or_else(|| creation_datetime_to_utc(dt))
}

/// A moment together with the clock it was recorded on (issue #1132). It compares and sorts as
/// the moment; its year, day and hour are the camera's, wherever this computer is.
pub fn on_camera_clock(wall: NaiveDateTime, instant: DateTime<Utc>) -> DateTime<FixedOffset> {
    let ahead = (wall - instant.naive_utc()).num_seconds();
    i32::try_from(ahead)
        .ok()
        .and_then(FixedOffset::east_opt)
        .map_or_else(
            || instant.fixed_offset(),
            |zone| instant.with_timezone(&zone),
        )
}

pub fn try_get_exif_creation_date(path: &Path) -> Option<DateTime<Utc>> {
    try_get_exif_capture(path).map(|capture| capture.to_utc())
}

/// A longer TIFF is not handed to an EXIF parser as a whole.
const LONGEST_PREFIX: u64 = 16 * 1024 * 1024;

/// The metadata of a photo for its export. The parser reads the whole file and copies every
/// value, so a large TIFF gives it a copy without the pixels, the layers and most of
/// the values that are too long for an export anyway.
pub fn read_exif_for_export(path: &Path) -> std::io::Result<little_exif::metadata::Metadata> {
    use little_exif::{filetype, metadata::Metadata};
    let small_copy = || {
        // The parser refuses other names, such as those of raw photos, whatever is in the file.
        filetype::get_file_type(path).ok()?;
        let file = RawFile::open_or_read(path).ok()?;
        if file.len() <= LONGEST_PREFIX || !is_tiff(&file.range(0, 4)?) {
            return None;
        }
        tiff_header::copy_for_export(&file)
    };
    match small_copy() {
        Some(copy) => Metadata::new_from_vec(&copy, filetype::FileExtension::TIFF),
        None => Metadata::new_from_path(path),
    }
}

/// `read_exif` over any byte source: a TIFF is tried on growing prefixes, and one
/// with fields further into the file from a copy of its directories alone.
pub fn read_exif_in<B: RawBytes + ?Sized>(file_bytes: &B) -> Option<Exif> {
    const FIRST_PREFIX: u64 = 64 * 1024;
    let exifreader = exif::Reader::new();
    if is_tiff(&file_bytes.range(0, file_bytes.len().min(4))?) {
        let read_prefix = |len| {
            exifreader
                .read_raw(file_bytes.range(0, len)?.into_owned())
                .ok()
        };
        let mut len = FIRST_PREFIX;
        if let Some(exif) = read_prefix(len.min(file_bytes.len())) {
            return Some(exif);
        }
        let (header, end) = tiff_header::copy_header(file_bytes)?;
        if end > LONGEST_PREFIX {
            return exifreader.read_raw(header).ok();
        }
        while len < end {
            len *= 4;
        }
        return read_prefix(len.min(file_bytes.len()));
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

pub fn read_raw_metadata_in<B: RawBytes + ?Sized>(file_bytes: &B) -> Option<RawMetadata> {
    crate::decode::raw_processing::read_from_prefix(file_bytes, |bytes, whole_file| {
        let raw_source = rawler::rawsource::RawSource::new_from_slice(bytes);
        let decoder = crate::decode::rapidroom_raw_size::get_decoder(&raw_source).ok()?;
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

pub fn panasonic_lens_type(exif: &Exif) -> Option<String> {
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
pub fn rw2_panasonic_lens_type(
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
pub fn parse_xmp_rating(raw: &str) -> Option<u8> {
    let v: i32 = raw.trim().parse().ok()?;
    match v {
        -1 => None,
        0..=5 => Some(v as u8),
        _ => None,
    }
}

pub const MAX_RATING_IFDS: usize = 8;

pub const MAX_IFD_ENTRIES: usize = 1024;

pub const MAX_XMP_PACKET: u64 = 1 << 20;

pub const MAX_JPEG_SEGMENTS: usize = 64;

pub const MAX_BMFF_BOXES: usize = 64;

pub const XMP_UUID: [u8; 16] = [
    0xbe, 0x7a, 0xcf, 0xcb, 0x97, 0xa9, 0x42, 0xe8, 0x9c, 0x71, 0x99, 0x94, 0x91, 0xe3, 0xaf, 0xac,
];

pub fn xmp_rating(packet: &[u8]) -> Option<u8> {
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

pub fn read_bytes<R: Read + Seek>(reader: &mut R, offset: u64, len: u64) -> Option<Vec<u8>> {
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
    try_embedded_rating(path).ok().flatten()
}

/// `read_embedded_rating` that tells a file that cannot be opened from one without a rating.
pub fn try_embedded_rating(path: &Path) -> std::io::Result<Option<u8>> {
    let mut file = fs::File::open(path)?;
    file_ops::advise_random_access(&file);
    Ok(read_image_rating(&mut file))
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

pub fn tiff_rating<R: Read + Seek>(reader: &mut R, base: u64) -> Option<u8> {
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

/// Hands the APP1 segments (EXIF, XMP) of a JPEG to `find` until it returns something.
fn find_in_jpeg_app1<R: Read + Seek, T>(
    reader: &mut R,
    start: u64,
    mut find: impl FnMut(&[u8]) -> Option<T>,
) -> Option<T> {
    reader.seek(SeekFrom::Start(start)).ok()?;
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
        if let Some(found) = find(&payload) {
            return Some(found);
        }
    }
    None
}

fn xmp_packet(app1: &[u8]) -> Option<&[u8]> {
    app1.strip_prefix(b"http://ns.adobe.com/xap/1.0/\0")
}

pub fn jpeg_rating<R: Read + Seek>(reader: &mut R, start: u64) -> Option<u8> {
    let mut exif_rating = None;
    find_in_jpeg_app1(reader, start, |app1| {
        if let Some(tiff) = app1.strip_prefix(b"Exif\0\0") {
            exif_rating = exif_rating.or_else(|| tiff_rating(&mut Cursor::new(tiff), 0));
        }
        xmp_packet(app1).and_then(xmp_rating)
    })
    .or(exif_rating)
}

/// The XMP inside a JPEG.
fn jpeg_xmp<B: RawBytes + ?Sized>(file_bytes: &B) -> Option<String> {
    if *file_bytes.range(0, 2)? != [0xff, 0xd8] {
        return None;
    }
    let mut reader = crate::decode::rapidroom_image_loader::RawReader::new(file_bytes);
    find_in_jpeg_app1(&mut reader, 2, |app1| {
        String::from_utf8(xmp_packet(app1)?.to_vec()).ok()
    })
}

pub fn bmff_rating<R: Read + Seek>(reader: &mut R) -> Option<u8> {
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

pub fn read_exposure_settings_in<B: RawBytes + ?Sized>(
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
    // Versions up to 2.8 stored a raw's 0.4 s as "1/3 s": that is not an edit.
    let rounded = file
        .seconds
        .filter(|seconds| (0.3..1.0).contains(seconds))
        .map(|seconds| format!("1/{} s", (1.0 / seconds).round()));
    let edits: HashMap<String, String> = sidecar
        .into_iter()
        .filter(|(key, value)| formatted.get(key) != Some(value))
        .filter(|(key, value)| key != "ExposureTime" || rounded.as_ref() != Some(value))
        .collect();
    ExposureSettings::from_map(&edits).or_else(|| Some(file))
}

pub fn focal_length_35mm(exif: Exif) -> Option<f32> {
    let field = exif.get_field(exif::Tag::FocalLengthIn35mmFilm, In::PRIMARY)?;
    let value = field.value.get_uint(0)? as f32;
    (value > 0.0).then_some(value)
}

/// As cameras write it: 1/250, and from 0.3 s on in seconds (0.4, not 1/3).
pub(super) fn exposure_time_text(num: u32, den: u32) -> String {
    let seconds = if den == 0 {
        0.0
    } else {
        num as f32 / den as f32
    };
    if num == 1 && den > 1 {
        format!("1/{den} s")
    } else if seconds > 0.0 && seconds < 0.3 {
        format!("1/{} s", (1.0 / seconds).round())
    } else {
        format!("{seconds} s")
    }
}

pub fn extract_metadata_in<B: RawBytes + ?Sized>(
    file_bytes: &B,
) -> Option<HashMap<String, String>> {
    let mut map = HashMap::new();

    if let Some(exif_obj) = read_exif_in(file_bytes) {
        for field in exif_obj.fields() {
            match field.tag {
                exif::Tag::ExposureTime => {
                    if let exif::Value::Rational(ref v) = field.value
                        && !v.is_empty()
                    {
                        map.insert(
                            "ExposureTime".to_string(),
                            exposure_time_text(v[0].num, v[0].denom),
                        );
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
        insert_if_present("ExposureTime", exposure_time_text(r.n, r.d));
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

/// The camera data of a sidecar and the file stamp it was read at.
type Snapshot = (HashMap<String, String>, Option<(u128, u64)>);

// Query variants deliberately do not heal primary metadata, migrate legacy
// files, invalidate dirty cache entries or initialize a cache-writer thread.
fn query_primary(path: &Path) -> Option<Snapshot> {
    let bytes = fs::read(path).ok()?;
    let metadata: ImageMetadata = serde_json::from_slice(&bytes).ok()?;
    let exif = metadata.exif?.into_iter();
    let exif = exif.map(|(key, value)| (key, truncate_large_exif(&value)));
    Some((exif.collect(), metadata.exif_stamp))
}

/// Camera data stored in a sidecar, for a calculation. When the file changed since it was stored
/// (a lens set with exiftool), the file is read instead, keeping the fields edited in the app.
/// Nothing is written. An error means that the changed file could not be read.
pub fn current_exif<'a>(
    source_path: &Path,
    stored: &'a HashMap<String, String>,
    stamp: &Option<(u128, u64)>,
) -> std::io::Result<Cow<'a, HashMap<String, String>>> {
    if !snapshot_is_stale(source_path, &get_primary_sidecar_path(source_path), stamp)
        || crate::decode::formats::is_video_file(source_path)
        || file_ops::is_cloud_placeholder(source_path)
    {
        return Ok(Cow::Borrowed(stored));
    }
    let Some(mut fresh) = read_source_exif(source_path)? else {
        return Ok(Cow::Borrowed(stored));
    };
    for key in USER_EXIF_KEYS {
        if let Some(value) = stored.get(key) {
            fresh.insert(key.to_string(), value.clone());
        }
    }
    Ok(Cow::Owned(fresh))
}

/// [`read_exif_for_query`], and whether the answer may be remembered: `false` when the file
/// changed since the data was stored and could not be read now.
pub fn query_exif(
    sidecar_path: &Path,
    source_path: &Path,
) -> (Option<HashMap<String, String>>, bool) {
    if let Some((stored, stamp)) = query_primary(sidecar_path)
        .or_else(|| query_primary(&get_primary_sidecar_path(source_path)))
    {
        return match current_exif(source_path, &stored, &stamp) {
            Ok(exif) => (Some(exif.into_owned()), true),
            Err(_) => (Some(stored), false),
        };
    }
    let exif = query_cached_exif(source_path)
        .or_else(|| {
            fs::read(get_rrexif_path(source_path))
                .ok()
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        })
        .or_else(|| read_source_exif_for_query(source_path));
    (exif, true)
}

pub fn read_exif_for_query(
    sidecar_path: &Path,
    source_path: &Path,
) -> Option<HashMap<String, String>> {
    query_exif(sidecar_path, source_path).0
}

pub fn read_source_exif_for_query(source_path: &Path) -> Option<HashMap<String, String>> {
    let path = source_path.to_string_lossy();
    let exif = read_exif_data_in(&path, &RawFile::open_or_read(source_path).ok()?);
    (!exif.is_empty()).then_some(exif)
}

/// The EXIF of the file itself, `None` when it has none. An error means that it could not be
/// read this time, so the answer must not be remembered.
pub fn read_source_exif(source_path: &Path) -> std::io::Result<Option<HashMap<String, String>>> {
    let file = RawFile::open_or_read(source_path)?;
    let exif = read_exif_data_in(&source_path.to_string_lossy(), &file);
    if file.read_failed() {
        return Err(std::io::Error::other("file read failed"));
    }
    Ok((!exif.is_empty()).then_some(exif))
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

pub fn snapshot_is_stale(image_path: &Path, primary: &Path, stamp: &Option<(u128, u64)>) -> bool {
    match stamp {
        Some(stamp) => get_file_stamp(image_path).is_some_and(|s| s != *stamp),
        None => modified_after(image_path, primary),
    }
}

pub fn modified_after(path: &Path, other: &Path) -> bool {
    let modified = |p: &Path| fs::metadata(p).and_then(|m| m.modified()).ok();
    matches!((modified(path), modified(other)), (Some(a), Some(b)) if a > b)
}

/// The EXIF fields the metadata panel edits; they stay in the sidecar when the source changes.
pub const USER_EXIF_KEYS: [&str; 4] = ["ImageDescription", "Artist", "Copyright", "UserComment"];

/// Re-reads the source EXIF after the file changed since the sidecar snapshot (for example a
/// lens set with exiftool), keeping the fields edited in the app, and stamps the result.
///
/// When the sidecar cannot be written, the file EXIF is remembered in memory for this file stamp
/// (see `rapidroom_sidecar::unwritten_refresh`), so later calls neither parse the file nor retry.
pub fn refresh_exif_snapshot(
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
            let fresh = read_exif_data_in(&image_path.to_string_lossy(), &file);
            // Not stamped as read, so the next call tries again.
            if file.read_failed() {
                return snapshot;
            }
            fresh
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
        if metadata
            .exif
            .as_ref()
            .is_some_and(|old| metadata.exif_stamp != stamp && is_same_shot(old, &fresh))
        {
            metadata.extra.remove(rapidroom_edit_of::KEY);
        }
        metadata.exif = Some(exif.clone());
        metadata.exif_stamp = stamp;
        refreshed = Some(exif);
    });
    let result = refreshed.unwrap_or_else(|| merge(&snapshot));
    // The lens may have been found with the old EXIF.
    crate::adjustments::lens_correction::forget_lens_profiles(&image_path.to_string_lossy());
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

pub fn sony_correction_metadata_in<B: RawBytes + ?Sized>(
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

pub fn insert_sony_correction_metadata<B: RawBytes + ?Sized>(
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

/// `read_exif_data_from_bytes` over any byte source, such as a `RawFile`
/// that reads only the parts of a file on a network share it looks at.
pub fn read_exif_data_in<B: RawBytes + ?Sized>(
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
                exif::Value::Rational(v)
                    if field.tag == exif::Tag::ExposureTime && !v.is_empty() =>
                {
                    exposure_time_text(v[0].num, v[0].denom)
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
    if !exif_data.contains_key("GPSLatitude")
        && let Some(packet) = jpeg_xmp(file_bytes)
    {
        crate::metadata::rapidroom_location::fill_from_xmp(&mut exif_data, &packet);
    }
    complete(exif_data)
}

/// A sidecar copied from the source carries the source's stamp, which never matches the target.
pub fn clear_exif_stamp(target_image_path: &Path) -> Result<(), String> {
    let primary = get_primary_sidecar_path(target_image_path);
    let saved = crate::metadata::sidecar::try_load(&primary).map_err(|e| e.to_string())?;
    if saved.exif_stamp.is_none() {
        return Ok(());
    }
    update_primary_metadata(target_image_path, false, |metadata| {
        metadata.exif_stamp = None
    })
    .map(|_| ())
    .map_err(|e| format!("Failed to write sidecar: {}", e))
}
