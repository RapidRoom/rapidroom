//! Video clips on a memory card (issue #1091): where cameras put them, and when they were recorded.

use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use chrono::{DateTime, Duration, FixedOffset, Local, NaiveDate, NaiveDateTime, TimeZone};
use regex::Regex;

use crate::metadata::exif_processing::camera_time;
use crate::video::camera_log::{children, read_body};

/// Photos (and most cameras' clips) are in `DCIM`. Sony writes XAVC clips to `M4ROOT/CLIP`, AVCHD
/// clips to `BDMV/STREAM` and older MP4 clips to `MP_ROOT`. `M4ROOT/SUB` holds only low-resolution
/// proxies of the same clips.
const CAMERA_FOLDERS: [&str; 6] = [
    "DCIM",
    "MP_ROOT",
    "PRIVATE/M4ROOT/CLIP",
    "M4ROOT/CLIP",
    "PRIVATE/AVCHD/BDMV/STREAM",
    "AVCHD/BDMV/STREAM",
];

/// The top folders in which cameras record, also in formats this app can't read (`XDROOT` and
/// `CONTENTS` hold the .MXF clips of professional cameras).
const RECORDING_FOLDERS: [&str; 7] = [
    "DCIM", "MP_ROOT", "PRIVATE", "M4ROOT", "AVCHD", "XDROOT", "CONTENTS",
];

/// The folders below `root` in which a camera keeps photos and clips.
pub(crate) fn camera_folders(root: &Path) -> Vec<PathBuf> {
    existing(root, &CAMERA_FOLDERS)
}

/// All folders below `root` that a camera recorded into.
pub(crate) fn recording_folders(root: &Path) -> Vec<PathBuf> {
    existing(root, &RECORDING_FOLDERS)
}

/// Whether `below` (a path below the card's root) is in one of the camera's photo and clip folders.
pub(crate) fn in_camera_folder(below: &Path) -> bool {
    let below = below.to_string_lossy().replace('\\', "/").to_lowercase();
    CAMERA_FOLDERS.iter().any(|folder| {
        below
            .strip_prefix(&folder.to_lowercase())
            .is_some_and(|rest| rest.starts_with('/'))
    })
}

fn existing(root: &Path, folders: &[&str]) -> Vec<PathBuf> {
    folders
        .iter()
        .filter_map(|folder| {
            [root.join(folder), root.join(folder.to_lowercase())]
                .into_iter()
                .find(|path| path.is_dir())
        })
        .collect()
}

/// The date a camera wrote next to a clip or into it, on the camera's clock: from Sony's `.XML`, from
/// AVCHD, or from the maker's data in an MP4 or MOV file. The last may not tell the time zone.
fn camera_date(clip: &Path) -> Option<(NaiveDateTime, Option<FixedOffset>)> {
    let with_zone = |date: DateTime<FixedOffset>| (date.naive_local(), Some(*date.offset()));
    sony_xml_date(clip).map(with_zone).or_else(|| {
        if is_avchd(clip) {
            avchd_date(clip).map(with_zone)
        } else {
            maker_date(clip)
        }
    })
}

fn is_avchd(clip: &Path) -> bool {
    clip.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            ["mts", "m2ts"]
                .iter()
                .any(|e| e.eq_ignore_ascii_case(extension))
        })
}

/// When a clip was recorded, on the clock of the camera. Where only the container has a date, nothing
/// says where the camera was, so that is read as UTC and shown on the clock of this computer. Without any date, the
/// time the camera finished the file, never the time of the copy.
pub(crate) fn clip_capture_time(clip: &Path) -> Option<DateTime<FixedOffset>> {
    camera_date(clip)
        .map(|(clock, zone)| camera_time(clock, zone))
        .or_else(|| {
            (!is_avchd(clip))
                .then(|| crate::video::metadata::captured_at(clip))
                .flatten()
        })
        .or_else(|| {
            let finished = fs::metadata(clip).ok()?.modified().ok()?;
            Some(DateTime::<Local>::from(finished).fixed_offset())
        })
}

/// Gives a clip in the library the date its import used, so that "Move to Date Folders", a rename and
/// the library agree with the import.
pub(crate) fn with_camera_date(
    clip: &Path,
    mut exif: HashMap<String, String>,
) -> HashMap<String, String> {
    if let Some((clock, zone)) = camera_date(clip) {
        let text = clock.format("%Y:%m:%d %H:%M:%S").to_string();
        exif.insert("DateTimeOriginal".into(), text);
        if let Some(zone) = zone {
            exif.insert("OffsetTimeOriginal".into(), zone.to_string());
        }
    }
    exif
}

fn read_start(path: &Path, limit: u64) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    fs::File::open(path)
        .ok()?
        .take(limit)
        .read_to_end(&mut bytes)
        .ok()?;
    Some(bytes)
}

/// `C0001M01.XML` belongs to `C0001.MP4`: `<CreationDate value="2024-05-03T14:22:31+09:00"/>`.
fn sony_xml_date(clip: &Path) -> Option<DateTime<FixedOffset>> {
    static CREATION_DATE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"<CreationDate\s+value="([^"]+)""#).unwrap());
    let stem = clip.file_stem()?.to_string_lossy();
    let xml = ["M01.XML", "M01.xml"]
        .iter()
        .find_map(|suffix| read_start(&clip.with_file_name(format!("{stem}{suffix}")), 4 << 20))?;
    let text = String::from_utf8_lossy(&xml);
    DateTime::parse_from_rfc3339(&CREATION_DATE.captures(&text)?[1]).ok()
}

/// The furthest that two clocks on Earth are apart, with room for a clip whose container has the time
/// of its end.
const FURTHEST_CLOCKS_MINUTES: i64 = 15 * 60;

/// Many cameras put the time of their own clock into the container, where the standard asks for UTC,
/// and two models of one maker can differ. Their own data in the clip (Canon's thumbnail, Nikon's
/// record) has EXIF dates, and those are the camera's clock. They count only when they agree with each
/// other and can be the same moment as the container's time; without them the clip keeps that time.
fn maker_date(clip: &Path) -> Option<(NaiveDateTime, Option<FixedOffset>)> {
    let movie = movie_dates(clip)?;
    on_the_cameras_clock(&movie)
}

/// The time in a clip's container, taken as UTC and shown on the clock of this computer.
pub(crate) fn container_time(clip: &Path) -> Option<DateTime<FixedOffset>> {
    let container = movie_dates(clip)?.container;
    Some(Local.from_utc_datetime(&container).fixed_offset())
}

/// The time in the container of an MP4 or MOV file, the length of the clip, and the EXIF dates in the
/// data of its maker.
struct MovieDates {
    container: NaiveDateTime,
    length: Duration,
    exif: Vec<NaiveDateTime>,
}

fn movie_dates(clip: &Path) -> Option<MovieDates> {
    let mut file = fs::File::open(clip).ok()?;
    let end = file.metadata().ok()?.len();
    let movie = children(&mut file, 0, end)
        .into_iter()
        .find(|atom| &atom.kind == b"moov")?;
    let mut header = Vec::new();
    let mut exif = Vec::new();
    for atom in children(&mut file, movie.body, movie.end) {
        match &atom.kind {
            b"mvhd" => header = read_body(&mut file, atom, 0, 32)?,
            b"udta" | b"uuid" => exif.extend(exif_dates(&read_body(&mut file, atom, 0, 4 << 20)?)),
            _ => {}
        }
    }
    Some(MovieDates {
        container: movie_time(&header)?,
        length: movie_length(&header).unwrap_or_default(),
        exif,
    })
}

/// The time in `mvhd`: seconds since 1904, or since 1970 in files that have that wrong.
fn movie_time(mvhd: &[u8]) -> Option<NaiveDateTime> {
    const FROM_1904_TO_1970: u64 = 2_082_844_800;
    let seconds = if mvhd.first()? == &1 {
        u64::from_be_bytes(mvhd.get(4..12)?.try_into().ok()?)
    } else {
        u32::from_be_bytes(mvhd.get(4..8)?.try_into().ok()?).into()
    };
    let seconds = seconds.checked_sub(FROM_1904_TO_1970).unwrap_or(seconds);
    let time = DateTime::from_timestamp(i64::try_from(seconds).ok()?, 0)?;
    (seconds > 0).then(|| time.naive_utc())
}

fn movie_length(mvhd: &[u8]) -> Option<Duration> {
    let number = |at: usize| Some(u32::from_be_bytes(mvhd.get(at..at + 4)?.try_into().ok()?));
    let (scale, length) = if mvhd.first()? == &1 {
        let length = u64::from_be_bytes(mvhd.get(24..32)?.try_into().ok()?);
        (number(20)?, length)
    } else {
        (number(12)?, number(16)?.into())
    };
    let seconds = length.checked_div(scale.into())?;
    Duration::try_seconds(i64::try_from(seconds).ok()?)
}

fn exif_dates(bytes: &[u8]) -> Vec<NaiveDateTime> {
    static DATE: LazyLock<regex::bytes::Regex> = LazyLock::new(|| {
        regex::bytes::Regex::new(r"(?-u)[0-9]{4}:[0-9]{2}:[0-9]{2} [0-9]{2}:[0-9]{2}:[0-9]{2}")
            .unwrap()
    });
    DATE.find_iter(bytes)
        .filter_map(|date| std::str::from_utf8(date.as_bytes()).ok())
        .filter_map(|date| NaiveDateTime::parse_from_str(date, "%Y:%m:%d %H:%M:%S").ok())
        .collect()
}

fn on_the_cameras_clock(
    MovieDates {
        container,
        length,
        exif,
    }: &MovieDates,
) -> Option<(NaiveDateTime, Option<FixedOffset>)> {
    let (&first, &last) = (exif.iter().min()?, exif.iter().max()?);
    let ahead = first - *container;
    if last - first > Duration::minutes(1) || ahead.num_minutes().abs() > FURTHEST_CLOCKS_MINUTES {
        return None;
    }
    // The camera's own clock at the end of a long clip is no time zone.
    if (ahead + *length).num_seconds().abs() <= 60 {
        return Some((first, None));
    }
    // A container in UTC tells the time zone: at least an hour, in steps of a quarter.
    let quarters = (ahead.num_seconds() as f64 / 900.0).round() as i32;
    let off = ahead.num_seconds() - i64::from(quarters) * 900;
    let zone = (quarters.abs() >= 4 && off.abs() <= 60)
        .then(|| FixedOffset::east_opt(quarters * 900))
        .flatten();
    Some((first, zone))
}

const TS_PACKET: usize = 188;
const MDPM: &[u8] = b"\x17\xee\x8c\x60\xf8\x4d\x11\xd9\x8c\xd6\x08\x00\x20\x0c\x9a\x66MDPM";

/// AVCHD has no date in its container. The camera writes it into the H.264 stream, as "modified DV
/// pack metadata" in the user data of the first frames.
fn avchd_date(clip: &Path) -> Option<DateTime<FixedOffset>> {
    let bytes = read_start(clip, 2 << 20)?;
    // AVCHD puts a 4-byte time code before each packet.
    let packet = [TS_PACKET + 4, TS_PACKET].into_iter().find(|size| {
        let sync = size - TS_PACKET;
        bytes.get(sync) == Some(&0x47) && bytes.get(sync + size) == Some(&0x47)
    })?;
    let mut streams: HashMap<u16, Vec<u8>> = HashMap::new();
    for ts in bytes.chunks_exact(packet).map(|p| &p[packet - TS_PACKET..]) {
        let start = match (ts[3] >> 4) & 3 {
            1 => 4,
            3 => 5 + usize::from(ts[4]),
            _ => continue,
        };
        if ts[0] == 0x47
            && let Some(payload) = ts.get(start..)
        {
            let pid = u16::from_be_bytes([ts[1] & 0x1f, ts[2]]);
            streams.entry(pid).or_default().extend_from_slice(payload);
        }
    }
    streams.values().find_map(|stream| {
        stream
            .windows(MDPM.len())
            .enumerate()
            .filter(|(_, window)| *window == MDPM)
            .find_map(|(at, _)| mdpm_date(&stream[at + MDPM.len()..]))
    })
}

/// A count, then that many entries of one tag and four bytes. Tag 0x18 holds the time zone, century,
/// year and month, tag 0x19 the day, hour, minute and second, as decimal digits.
fn mdpm_date(escaped: &[u8]) -> Option<DateTime<FixedOffset>> {
    let mut data = Vec::with_capacity(256);
    for &byte in escaped.iter().take(1024) {
        // H.264 puts a 3 after two zeros.
        if !(byte == 3 && data.ends_with(&[0, 0])) {
            data.push(byte);
        }
    }
    let (count, entries) = data.split_first()?;
    let entry = |tag: u8| {
        entries
            .as_chunks::<5>()
            .0
            .iter()
            .take(usize::from(*count))
            .find(|entry| entry[0] == tag)
    };
    let (date, time) = (entry(0x18)?, entry(0x19)?);
    let digits = |byte: u8| {
        let (tens, ones) = (byte >> 4, byte & 15);
        (tens < 10 && ones < 10).then(|| u32::from(tens * 10 + ones))
    };
    let year = digits(date[2])? * 100 + digits(date[3])?;
    let local = NaiveDate::from_ymd_opt(year as i32, digits(date[4])?, digits(time[1])?)?
        .and_hms_opt(digits(time[2])?, digits(time[3])?, digits(time[4])?)?;
    let zone = date[1];
    let mut minutes = i32::from((zone >> 1) & 15) * 60 + i32::from(zone & 1) * 30;
    if zone & 0x20 != 0 {
        minutes = -minutes;
    }
    // Summer time comes on top of the zone.
    if zone & 0x40 != 0 {
        minutes += 60;
    }
    FixedOffset::east_opt(minutes * 60)?
        .from_local_datetime(&local)
        .single()
}

#[cfg(test)]
#[path = "rapidroom_card_clips_tests.rs"]
mod tests;
