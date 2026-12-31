//! Video clips on a memory card (issue #1091): where cameras put them, and when they were recorded.

use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use chrono::{DateTime, FixedOffset, Local, NaiveDate, TimeZone};
use regex::Regex;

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

const PROXY_FOLDERS: [&str; 2] = ["PRIVATE/M4ROOT/SUB", "M4ROOT/SUB"];

/// The folders below `root` in which a camera keeps photos and clips.
pub(crate) fn camera_folders(root: &Path) -> Vec<PathBuf> {
    existing(root, &CAMERA_FOLDERS)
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

fn proxy_count(root: &Path) -> usize {
    existing(root, &PROXY_FOLDERS)
        .iter()
        .filter_map(|folder| fs::read_dir(folder).ok())
        .flat_map(|entries| entries.flatten().map(|entry| entry.path()))
        .filter(|path| {
            let is_hidden = path
                .file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with('.'));
            !is_hidden && crate::decode::formats::is_video_file(path)
        })
        .count()
}

/// How many small copies of its clips a card holds. An import leaves them there and says so.
#[tauri::command]
pub async fn count_card_proxies(root: String) -> Result<usize, String> {
    tauri::async_runtime::spawn_blocking(move || proxy_count(Path::new(&root)))
        .await
        .map_err(|e| e.to_string())
}

/// The date a camera wrote next to a clip or into its stream: from Sony's `.XML`, or AVCHD. Both hold
/// the camera's clock with its time zone, which the container of the clip does not.
fn camera_date(clip: &Path) -> Option<DateTime<FixedOffset>> {
    sony_xml_date(clip).or_else(|| is_avchd(clip).then(|| avchd_date(clip)).flatten())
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

/// When a clip was recorded, on the clock of the camera. A container often holds UTC only: nothing
/// says where the camera was, so that is shown on the clock of this computer. Without any date, the
/// time the camera finished the file, never the time of the copy.
pub(crate) fn clip_capture_time(clip: &Path) -> Option<DateTime<FixedOffset>> {
    camera_date(clip)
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
    if let Some(date) = camera_date(clip) {
        let entries = [
            ("DateTimeOriginal", "%Y:%m:%d %H:%M:%S"),
            ("OffsetTimeOriginal", "%:z"),
        ];
        exif.extend(
            entries.map(|(key, format)| (key.to_string(), date.format(format).to_string())),
        );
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
