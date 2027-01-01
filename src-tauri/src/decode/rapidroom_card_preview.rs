//! The small picture of a file on a memory card, for the import list (issue #1091). It is the one the
//! camera stored: reading a card is slow, so only the parts of a file that hold it are read. Nothing
//! is written, neither to the card nor to the thumbnail cache.

use std::borrow::Cow;
use std::path::{Path, PathBuf};

use image::{DynamicImage, ImageFormat, codecs::jpeg::JpegEncoder};
use rawler::Orientation;

use crate::decode::formats::{is_raw_file, is_video_file};
use crate::decode::image_loader::exif_orientation;
use crate::decode::rapidroom_image_loader::{
    FileRanges, JpegHeaders, RawBytes, jpeg_dimensions, jpeg_headers, oriented, preview_rank,
    tiff_embedded_preview, tiff_jpeg_preview,
};

/// The longest side the list shows, with room for a high-resolution screen.
const LONGEST: u32 = 360;
/// Smaller stored pictures are used only when there is nothing better.
const WANTED: Option<u32> = Some(300);
/// Raw formats other than TIFF keep their picture within the first part of the file.
const SEARCHED: u64 = 1 << 20;
const LONGEST_JPEG: u64 = 16 << 20;

/// JPEG bytes of the picture for `path`, upright.
#[tauri::command]
pub async fn get_card_preview(path: String) -> Result<tauri::ipc::Response, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let path = Path::new(&path);
        std::panic::catch_unwind(|| preview_jpeg(path))
            .ok()
            .flatten()
            .map(tauri::ipc::Response::new)
            .ok_or_else(|| format!("No preview in {}", path.display()))
    })
    .await
    .map_err(|e| e.to_string())?
}

fn preview_jpeg(path: &Path) -> Option<Vec<u8>> {
    let mut image = if is_video_file(path) {
        clip_preview(path)?
    } else {
        let file = FileRanges::open(path).ok()?;
        if file.range(0, 3)?[..] == [0xFF, 0xD8, 0xFF] {
            jpeg_preview(&file)?
        } else if is_raw_file(path) {
            raw_preview(&file)?
        } else {
            heic_preview(&file)?
        }
    };
    if image.width().max(image.height()) > LONGEST {
        image = image.thumbnail(LONGEST, LONGEST);
    }
    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(&mut jpeg, 82)
        .encode_image(&image.to_rgb8())
        .ok()?;
    Some(jpeg)
}

/// Phones store no smaller JPEG in these, so the whole photo is decoded, one at a time.
fn heic_preview(file: &FileRanges) -> Option<DynamicImage> {
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    if !crate::decode::heic::is_heif(&file.range(0, file.len().min(64))?) {
        return None;
    }
    let _one = ONE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let photo = crate::decode::heic::decode(&file.range(0, file.len())?).ok()?;
    Some(DynamicImage::ImageRgb32F(photo.rgb))
}

/// Sony keeps a picture of `CLIP/C0001.MP4` in `THMBNL/C0001T01.JPG`, others next to the clip in
/// `MVI_0001.THM`. Otherwise it is a frame of the clip.
fn clip_preview(clip: &Path) -> Option<DynamicImage> {
    stored_clip_pictures(clip)
        .into_iter()
        .find_map(|picture| {
            let file = FileRanges::open(&picture).ok()?;
            decode_jpeg(&file.range(0, file.len().min(LONGEST_JPEG))?)
        })
        .or_else(|| crate::video::thumbnail_frame(clip, LONGEST).ok())
}

fn stored_clip_pictures(clip: &Path) -> Vec<PathBuf> {
    let Some(stem) = clip.file_stem().map(|stem| stem.to_string_lossy()) else {
        return Vec::new();
    };
    let sony = clip
        .parent()
        .and_then(Path::parent)
        .map(|root| root.join("THMBNL").join(format!("{stem}T01.JPG")));
    let beside = ["THM", "thm"].map(|extension| clip.with_extension(extension));
    sony.into_iter().chain(beside).collect()
}

fn decode_jpeg(bytes: &[u8]) -> Option<DynamicImage> {
    image::load_from_memory_with_format(bytes, ImageFormat::Jpeg).ok()
}

/// The larger pictures cameras append to a JPEG, else the one in its EXIF data, else the photo.
fn jpeg_preview(file: &FileRanges) -> Option<DynamicImage> {
    let len = file.len();
    let whole = || decode_jpeg(&file.range(0, len.min(4 * LONGEST_JPEG))?);
    let Some(JpegHeaders::End(end)) = jpeg_headers(file, 0, len) else {
        return whole();
    };
    let header = file.range(0, end)?;
    let exif = exif::Reader::new()
        .read_from_container(&mut std::io::Cursor::new(&*header))
        .ok();
    let image = tiff_jpeg_preview(file, &appended_pictures(&header), WANTED)
        .or_else(|| {
            let picture = decode_jpeg(exif_picture(exif.as_ref()?)?)?;
            Some(without_bars(picture, jpeg_dimensions(file, 0, len)?))
        })
        .or_else(whole)?;
    let orientation = exif_orientation(exif.as_ref()).map(|orientation| orientation.to_u16());
    Some(oriented(image, orientation))
}

fn exif_picture(exif: &exif::Exif) -> Option<&[u8]> {
    let value = |tag| {
        let field = exif.get_field(tag, exif::In::THUMBNAIL)?;
        field.value.get_uint(0).map(|value| value as usize)
    };
    let start = value(exif::Tag::JPEGInterchangeFormat)?;
    let len = value(exif::Tag::JPEGInterchangeFormatLength)?;
    exif.buf().get(start..start.checked_add(len)?)
}

/// `(offset, length)` of the large thumbnails in the multi-picture index (CIPA DC-007).
fn appended_pictures(header: &[u8]) -> Vec<(u64, u64)> {
    const SIGNATURE: &[u8] = b"MPF\0";
    const ENTRIES: exif::Tag = exif::Tag(exif::Context::Tiff, 0xB002);
    let find = || {
        let start = position(header, SIGNATURE)? + SIGNATURE.len();
        let index = exif::Reader::new()
            .read_raw(header[start..].to_vec())
            .ok()?;
        let exif::Value::Undefined(entries, _) =
            &index.get_field(ENTRIES, exif::In::PRIMARY)?.value
        else {
            return None;
        };
        let number = |bytes: &[u8]| {
            let bytes = [bytes[0], bytes[1], bytes[2], bytes[3]];
            if index.little_endian() {
                u32::from_le_bytes(bytes)
            } else {
                u32::from_be_bytes(bytes)
            }
        };
        let pictures = entries
            .as_chunks::<16>()
            .0
            .iter()
            // Only the "large thumbnail" types: a phone's gain map is listed here too.
            .filter(|entry| matches!(number(&entry[..]) & 0xFF_FFFF, 0x1_0001 | 0x1_0002))
            .map(|entry| {
                let offset = start as u64 + u64::from(number(&entry[8..]));
                (offset, u64::from(number(&entry[4..])))
            });
        Some(pictures.collect())
    };
    find().unwrap_or_default()
}

fn position(bytes: &[u8], wanted: &[u8]) -> Option<usize> {
    bytes.windows(wanted.len()).position(|part| part == wanted)
}

/// EXIF pictures are 160x120 whatever the photo's shape, with black bars.
fn without_bars(picture: DynamicImage, (width, height): (u32, u32)) -> DynamicImage {
    let (w, h) = (picture.width(), picture.height());
    let shape = f64::from(width) / f64::from(height.max(1));
    let (inner_w, inner_h) = if shape > f64::from(w) / f64::from(h) {
        (w, (f64::from(w) / shape).round().max(1.0) as u32)
    } else {
        ((f64::from(h) * shape).round().max(1.0) as u32, h)
    };
    picture.crop_imm((w - inner_w) / 2, (h - inner_h) / 2, inner_w, inner_h)
}

fn raw_preview(file: &FileRanges) -> Option<DynamicImage> {
    if let Some((image, orientation)) = tiff_embedded_preview(file, WANTED) {
        return Some(oriented(image, orientation));
    }
    // Canon's CR3, Fujifilm's RAF, Panasonic's RW2 and Olympus' ORF: look for the JPEG itself.
    let start = file.range(0, file.len().min(SEARCHED))?;
    let mut found: Vec<(u32, u64)> = start
        .windows(3)
        .enumerate()
        .filter(|(_, bytes)| *bytes == [0xFF, 0xD8, 0xFF])
        .filter_map(|(at, _)| {
            let (at, len) = (at as u64, file.len() - at as u64);
            // Olympus' own data is full of what looks like the start of a JPEG.
            let Some(JpegHeaders::End(_)) = jpeg_headers(file, at, len) else {
                return None;
            };
            let (w, h) = jpeg_dimensions(file, at, len)?;
            Some((w.max(h), at))
        })
        .take(16)
        .collect();
    found.sort_by_key(|&(longest, _)| preview_rank(longest, WANTED));
    found.into_iter().find_map(|(_, at)| {
        let jpeg = jpeg_at(file, at)?;
        let image = decode_jpeg(&jpeg)?;
        let exif = exif::Reader::new()
            .read_from_container(&mut std::io::Cursor::new(&*jpeg))
            .ok();
        let orientation = exif_orientation(exif.as_ref())
            .map(|orientation: Orientation| orientation.to_u16())
            .or_else(|| container_orientation(&start));
        Some(oriented(image, orientation))
    })
}

/// The JPEG that starts at `at`: nothing says how long it is, so up to its end marker.
fn jpeg_at(file: &FileRanges, at: u64) -> Option<Cow<'_, [u8]>> {
    let limit = (file.len() - at).min(LONGEST_JPEG);
    let JpegHeaders::End(headers) = jpeg_headers(file, at, limit)? else {
        return None;
    };
    let mut from = headers;
    while from + 2 <= limit {
        let part = file.range(at + from, (limit - from).min(256 << 10))?;
        if let Some(end) = position(&part, &[0xFF, 0xD9]) {
            return file.range(at, from + end as u64 + 2);
        }
        // The marker may cross into the next part.
        from += (part.len() as u64 - 1).max(1);
    }
    None
}

/// Of the raw file around the JPEG: `CMT1` in a CR3, else the first directory of an ORF.
fn container_orientation(start: &[u8]) -> Option<u16> {
    let tiff = match position(start, b"CMT1") {
        Some(at) => &start[at + 4..],
        None => start,
    };
    let little_endian = match tiff.get(..2)? {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let u16_at = |at: usize| {
        let bytes: [u8; 2] = tiff.get(at..at.checked_add(2)?)?.try_into().ok()?;
        Some(if little_endian {
            u16::from_le_bytes(bytes)
        } else {
            u16::from_be_bytes(bytes)
        })
    };
    let (first, second) = (u16_at(4)?, u16_at(6)?);
    let directory = if little_endian {
        usize::from(first) | usize::from(second) << 16
    } else {
        usize::from(first) << 16 | usize::from(second)
    };
    (0..usize::from(u16_at(directory)?))
        .map(|index| directory + 2 + index * 12)
        .find(|&entry| u16_at(entry) == Some(0x0112))
        .and_then(|entry| u16_at(entry + 8))
}

#[cfg(test)]
#[path = "rapidroom_card_preview_tests.rs"]
mod tests;
