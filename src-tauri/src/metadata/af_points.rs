//! Camera autofocus areas read from maker notes, for the loupe and culling overlay.
//!
//! Areas are normalised (0..1, top-left origin) to the image as displayed, so
//! the EXIF orientation is already applied. Reading is read-only; a file with
//! no usable AF data gives an empty list, never an error.
//!
//! Sony is original work, written against ExifTool's `Sony.pm` and checked on
//! ILCE-7CM2 and DSC-RX100M7 raws. The Canon and Nikon interpretation (AF-image
//! frame, Y direction, in-focus and selected states, the Expeed 7 layout, the
//! area validation and the orientation table) is adapted from julyx10/lap's
//! `src-tauri/src/t_af_area.rs` (from julyx10/lap@c306fc9c, GPL-3.0-or-later,
//! original author fmontagut). Lap reads tag values through an ExifTool port;
//! here the same tags are decoded from the maker-note bytes, following
//! ExifTool's `Canon.pm` and `Nikon.pm` tables.

use super::sony_focus::{
    Tiff, ascii_tag, for_entries, located, long_tag, maker_note_has_header, short_tag, tag_bytes,
};
use serde::Serialize;
use std::io::Read;
use std::path::Path;

/// First read covers the maker notes of nearly every raw. A second, larger read
/// only happens when the first found nothing.
const FIRST_READ: u64 = 1 << 20;
const LARGE_READ: u64 = 16 << 20;
const MAX_AREAS: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum AfState {
    /// The AF area or point the camera used; no focus result is recorded.
    Selected,
    InFocus,
    OutOfFocus,
}

/// An AF area as a fraction of the displayed image.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct AfArea {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub state: AfState,
}

/// A candidate area in the image's own (sensor) orientation.
struct Raw {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    state: AfState,
}

#[tauri::command]
pub async fn get_af_areas(path: String) -> Result<Vec<AfArea>, String> {
    tokio::task::spawn_blocking(move || {
        let (source, _) = crate::library::sidecars::parse_virtual_path(&path);
        read_af_areas_from_path(&source)
    })
    .await
    .map_err(|error| error.to_string())
}

pub fn read_af_areas_from_path(path: &Path) -> Vec<AfArea> {
    let Ok(metadata) = std::fs::metadata(path) else {
        return Vec::new();
    };
    if !metadata.is_file() || crate::library::file_ops::is_cloud_placeholder(path) {
        return Vec::new();
    }
    for limit in [FIRST_READ, LARGE_READ] {
        let Ok(file) = std::fs::File::open(path) else {
            return Vec::new();
        };
        let mut bytes = Vec::new();
        if file.take(limit).read_to_end(&mut bytes).is_err() {
            return Vec::new();
        }
        let areas = read_af_areas(&bytes);
        if !areas.is_empty() || metadata.len() <= limit {
            return areas;
        }
    }
    Vec::new()
}

/// AF areas for a raw or JPEG held in memory (or its leading bytes).
pub fn read_af_areas(file_bytes: &[u8]) -> Vec<AfArea> {
    let Some(source) = Source::open(file_bytes) else {
        return Vec::new();
    };
    let raw = match source.make.to_ascii_lowercase().as_str() {
        make if make.starts_with("sony") => sony_areas(&source),
        make if make.starts_with("canon") => canon_areas(&source),
        make if make.starts_with("nikon") => nikon_areas(&source),
        _ => Vec::new(),
    };
    raw.into_iter()
        .filter_map(|area| {
            region(
                area.x,
                area.y,
                area.width,
                area.height,
                area.state,
                source.orientation,
            )
        })
        .take(MAX_AREAS)
        .collect()
}

/// The pieces of a file the maker-note readers need.
struct Source<'a> {
    make: String,
    model: String,
    orientation: u8,
    /// TIFF holding the maker-note directory.
    tiff: Tiff<'a>,
    /// Offset of the maker-note directory within `tiff`.
    maker_ifd: usize,
    /// The whole maker-note value, for makers with their own inner header.
    maker_bytes: &'a [u8],
}

impl<'a> Source<'a> {
    fn open(file_bytes: &'a [u8]) -> Option<Self> {
        if let Some(blocks) = cr3_blocks(file_bytes) {
            return Self::from_cr3(blocks);
        }
        let data = exif_tiff(file_bytes)?;
        let tiff = Tiff::open(data)?;
        let ifd0 = usize::try_from(tiff.u32(4)?).ok()?;
        let make = ascii_tag(&tiff, ifd0, 0x010F)?;
        let model = ascii_tag(&tiff, ifd0, 0x0110).unwrap_or_default();
        let orientation = orientation_of(&tiff, ifd0);
        let exif_ifd = long_tag(&tiff, ifd0, 0x8769)?;
        let (offset, size) = tag_bytes(&tiff, exif_ifd, 0x927C)?;
        let maker_bytes = data.get(offset..offset.checked_add(size)?)?;
        let maker_ifd = if maker_note_has_header(data, offset) {
            offset.checked_add(12)?
        } else {
            offset
        };
        Some(Self {
            make,
            model,
            orientation,
            tiff,
            maker_ifd,
            maker_bytes,
        })
    }

    fn from_cr3((cmt1, cmt3): (&'a [u8], &'a [u8])) -> Option<Self> {
        let main = Tiff::open(cmt1)?;
        let ifd0 = usize::try_from(main.u32(4)?).ok()?;
        let make = ascii_tag(&main, ifd0, 0x010F)?;
        let model = ascii_tag(&main, ifd0, 0x0110).unwrap_or_default();
        let orientation = orientation_of(&main, ifd0);
        let tiff = Tiff::open(cmt3)?;
        let maker_ifd = usize::try_from(tiff.u32(4)?).ok()?;
        Some(Self {
            make,
            model,
            orientation,
            tiff,
            maker_ifd,
            maker_bytes: cmt3,
        })
    }
}

fn orientation_of(tiff: &Tiff<'_>, ifd0: usize) -> u8 {
    short_tag(tiff, ifd0, 0x0112)
        .filter(|value| (1..=8).contains(value))
        .map_or(1, |value| value as u8)
}

/// The TIFF structure of a raw (the file itself) or of a JPEG's Exif segment.
fn exif_tiff(bytes: &[u8]) -> Option<&[u8]> {
    match bytes.get(..4)? {
        b"II*\0" | b"MM\0*" => Some(bytes),
        [0xFF, 0xD8, ..] => {
            let mut at = 2usize;
            loop {
                if *bytes.get(at)? != 0xFF {
                    return None;
                }
                let marker = *bytes.get(at + 1)?;
                if marker == 0xDA || marker == 0xD9 {
                    return None;
                }
                let length = usize::from(u16::from_be_bytes(
                    bytes.get(at + 2..at + 4)?.try_into().ok()?,
                ));
                let segment = bytes.get(at + 4..(at + 2).checked_add(length)?)?;
                if marker == 0xE1 && segment.starts_with(b"Exif\0\0") {
                    return Some(&segment[6..]);
                }
                at = (at + 2).checked_add(length)?;
            }
        }
        _ => None,
    }
}

/// `CMT1` (main IFD) and `CMT3` (Canon maker note) blocks of a CR3, each a TIFF.
fn cr3_blocks(bytes: &[u8]) -> Option<(&[u8], &[u8])> {
    const CANON_UUID: [u8; 16] = [
        0x85, 0xC0, 0xB6, 0x87, 0x82, 0x0F, 0x11, 0xE0, 0x81, 0x11, 0xF4, 0xCE, 0x46, 0x2B, 0x6A,
        0x48,
    ];
    if bytes.get(4..12)? != b"ftypcrx " {
        return None;
    }
    let moov = iso_boxes(bytes).find(|(kind, _)| kind == b"moov")?.1;
    let canon = iso_boxes(moov)
        .find(|(kind, body)| kind == b"uuid" && body.starts_with(&CANON_UUID))?
        .1
        .get(16..)?;
    let mut cmt1 = None;
    let mut cmt3 = None;
    for (kind, body) in iso_boxes(canon) {
        match &kind {
            b"CMT1" => cmt1 = Some(body),
            b"CMT3" => cmt3 = Some(body),
            _ => {}
        }
    }
    Some((cmt1?, cmt3?))
}

/// Boxes of an ISO base media file: four-character type and body. A box that
/// runs past the data is returned up to the end of the data.
fn iso_boxes(data: &[u8]) -> impl Iterator<Item = ([u8; 4], &[u8])> {
    let mut at = 0usize;
    std::iter::from_fn(move || {
        let header = data.get(at..at.checked_add(8)?)?;
        let size = u32::from_be_bytes(header[..4].try_into().ok()?) as usize;
        let kind: [u8; 4] = header[4..8].try_into().ok()?;
        let (body_start, end) = match size {
            0 => (at + 8, data.len()),
            1 => {
                let large = u64::from_be_bytes(data.get(at + 8..at + 16)?.try_into().ok()?);
                (at + 16, at.checked_add(usize::try_from(large).ok()?)?)
            }
            _ => (at + 8, at.checked_add(size)?),
        };
        if end < body_start {
            return None;
        }
        let body = data.get(body_start..end.min(data.len()))?;
        at = end;
        Some((kind, body))
    })
}

fn u16s(tiff: &Tiff<'_>, offset: usize, count: usize) -> Option<Vec<u16>> {
    (0..count)
        .map(|index| tiff.u16(offset.checked_add(index.checked_mul(2)?)?))
        .collect()
}

/// A SHORT-valued maker-note tag as numbers.
fn short_values(tiff: &Tiff<'_>, ifd: usize, wanted: u16) -> Option<Vec<u16>> {
    let mut found = None;
    for_entries(tiff, ifd, |tag, kind, count, value_at| {
        if tag != wanted || kind != 3 {
            return false;
        }
        found = located(tiff, kind, count, value_at)
            .and_then(|(offset, _)| u16s(tiff, offset, count as usize));
        true
    })?;
    found
}

/// An UNDEFINED or BYTE maker-note tag as bytes.
fn byte_values<'a>(tiff: &Tiff<'a>, ifd: usize, wanted: u16) -> Option<&'a [u8]> {
    let mut found = None;
    for_entries(tiff, ifd, |tag, kind, count, value_at| {
        if tag != wanted || !matches!(kind, 1 | 7) {
            return false;
        }
        found = located(tiff, kind, count, value_at)
            .and_then(|(offset, size)| tiff.data.get(offset..offset.checked_add(size)?));
        true
    })?;
    found
}

/// Validates a candidate area and rotates it to the displayed orientation.
/// (from julyx10/lap@c306fc9c, `region`)
fn region(x: f64, y: f64, w: f64, h: f64, state: AfState, orientation: u8) -> Option<AfArea> {
    if ![x, y, w, h].iter().all(|n| n.is_finite())
        || w <= 0.0
        || h <= 0.0
        || x < 0.0
        || y < 0.0
        || x + w > 1.001
        || y + h > 1.001
    {
        return None;
    }
    let (x, y, w, h) = match orientation {
        2 => (1.0 - x - w, y, w, h),
        3 => (1.0 - x - w, 1.0 - y - h, w, h),
        4 => (x, 1.0 - y - h, w, h),
        5 => (y, x, h, w),
        6 => (1.0 - y - h, x, h, w),
        7 => (1.0 - y - h, 1.0 - x - w, h, w),
        8 => (y, 1.0 - x - w, h, w),
        _ => (x, y, w, h),
    };
    Some(AfArea {
        x,
        y,
        width: w,
        height: h,
        state,
    })
}

// ---------------------------------------------------------------- Sony

/// One focal-plane AF point cell. The RX100 VII records points on a 640 x 428
/// grid with a pitch of about 21.5 x 23.5 (measured over 305 frames).
const SONY_CELL_WIDTH: f64 = 21.5 / 640.0;
const SONY_CELL_HEIGHT: f64 = 23.5 / 428.0;

/// Sony `FocusLocation` (0x2027), `FocusFrameSize` (0x2037) and, on compact
/// models, the `FocalPlaneAFPointLocation` list of tag 0x202a.
///
/// On the ILCE-7CM2 the 0x202a locations do not line up with the focus frame
/// (checked against the photos), so only compact models use them.
fn sony_areas(source: &Source<'_>) -> Vec<Raw> {
    let tiff = &source.tiff;
    let mut focus_mode = None;
    let mut location = None;
    let mut frame = None;
    let mut points_block = None;
    let _ = for_entries(tiff, source.maker_ifd, |tag, kind, count, value_at| {
        match tag {
            0x201B if kind == 1 && count >= 1 => focus_mode = tiff.data.get(value_at).copied(),
            0x2027 if kind == 3 && count == 4 => {
                location = located(tiff, kind, count, value_at)
                    .and_then(|(offset, _)| u16s(tiff, offset, 4));
            }
            // Written as three SHORTs by some bodies and as 6 undefined bytes by others.
            0x2037 if (kind == 3 && count == 3) || (kind == 7 && count == 6) => {
                frame = located(tiff, kind, count, value_at)
                    .and_then(|(offset, _)| u16s(tiff, offset, 3));
            }
            0x202A if matches!(kind, 1 | 7) && count >= 6 => {
                points_block = located(tiff, kind, count, value_at)
                    .and_then(|(offset, size)| tiff.data.get(offset..offset + size));
            }
            _ => {}
        }
        false
    });
    // Manual focus: the camera writes the image centre, not a focus location.
    if focus_mode == Some(0) {
        return Vec::new();
    }
    let Some([width, height, x, y]) = location.and_then(|values| <[u16; 4]>::try_from(values).ok())
    else {
        return Vec::new();
    };
    let (width, height, x, y) = (
        f64::from(width),
        f64::from(height),
        f64::from(x),
        f64::from(y),
    );
    if width <= 0.0 || height <= 0.0 || (x == 0.0 && y == 0.0) || x > width || y > height {
        return Vec::new();
    }
    let centre = (x / width, y / height);
    let frame_size = frame
        .and_then(|values| <[u16; 3]>::try_from(values).ok())
        .filter(|[w, h, flag]| *w > 0 && *h > 0 && *flag != 0)
        .map(|[w, h, _]| (f64::from(w) / width, f64::from(h) / height));

    let points = if source.model.starts_with("DSC-") {
        points_block
            .map(|block| sony_points(tiff, block))
            .unwrap_or_default()
    } else {
        Vec::new()
    };

    let mut areas = Vec::new();
    let selected = frame_size.or_else(|| {
        points
            .is_empty()
            .then_some((SONY_CELL_WIDTH, SONY_CELL_HEIGHT))
    });
    if let Some((w, h)) = selected {
        areas.push(clamped(centre.0, centre.1, w, h, AfState::Selected));
    }
    for (px, py) in points {
        areas.push(clamped(
            px,
            py,
            SONY_CELL_WIDTH,
            SONY_CELL_HEIGHT,
            AfState::InFocus,
        ));
    }
    areas
}

/// Centres of the focal-plane points in tag 0x202a, as fractions of the image:
/// byte 1 is the number of points, bytes 2..6 the width and height of the
/// area the locations are given in, then a (x, y) pair per point.
fn sony_points(tiff: &Tiff<'_>, block: &[u8]) -> Vec<(f64, f64)> {
    let word = |at: usize| -> Option<u16> {
        let bytes: [u8; 2] = block.get(at..at + 2)?.try_into().ok()?;
        Some(tiff.u16_from(bytes))
    };
    let count = usize::from(block.get(1).copied().unwrap_or(0));
    let (Some(area_w), Some(area_h)) = (word(2), word(4)) else {
        return Vec::new();
    };
    if count == 0 || count > 15 || area_w == 0 || area_h == 0 {
        return Vec::new();
    }
    (0..count)
        .filter_map(|index| {
            let x = f64::from(word(6 + index * 4)?);
            let y = f64::from(word(8 + index * 4)?);
            Some((x / f64::from(area_w), y / f64::from(area_h)))
        })
        .collect()
}

/// A rectangle centred on (cx, cy), cut to the image.
fn clamped(cx: f64, cy: f64, w: f64, h: f64, state: AfState) -> Raw {
    let left = (cx - w / 2.0).max(0.0);
    let top = (cy - h / 2.0).max(0.0);
    let right = (cx + w / 2.0).min(1.0);
    let bottom = (cy + h / 2.0).min(1.0);
    Raw {
        x: left,
        y: top,
        width: right - left,
        height: bottom - top,
        state,
    }
}

// ---------------------------------------------------------------- Canon

/// Canon `AFInfo2` (tag 0x26), `AFInfo3` (0x3c) or the older `AFInfo` (0x12).
/// (from julyx10/lap@c306fc9c, `from_tags`: Canon branch)
fn canon_areas(source: &Source<'_>) -> Vec<Raw> {
    let tiff = &source.tiff;
    let ifd = source.maker_ifd;
    let is_eos = source.model.contains("EOS");
    // Canon centres are relative to the sensor centre. Compact cameras have
    // downward-positive Y, EOS cameras upward-positive Y.
    let compact =
        short_values(tiff, ifd, 0x0001).and_then(|settings| settings.get(26).copied()) == Some(250);
    let y_direction = if compact { 1.0 } else { -1.0 };
    // The original EOS 5D records AFImage dimensions in a different reference
    // frame; use Canon's image dimensions for that model only.
    let original_5d = source.model.trim().eq_ignore_ascii_case("Canon EOS 5D");

    // AFInfo2 (0x26) and AFInfo3 (0x3c, some newer compacts) share one layout.
    let layout = [0x0026, 0x003C]
        .into_iter()
        .find_map(|tag| {
            short_values(tiff, ifd, tag)
                .and_then(|values| canon_af_info2(&values, is_eos, original_5d))
        })
        .or_else(|| {
            short_values(tiff, ifd, 0x0012).and_then(|values| canon_af_info(&values, original_5d))
        });
    let Some(layout) = layout else {
        return Vec::new();
    };
    let (w, h) = (layout.image_width, layout.image_height);
    let mut areas = Vec::new();
    for index in 0..layout.xs.len().min(layout.ys.len()).min(MAX_AREAS) {
        let focused = layout.in_focus.contains(&index);
        if !focused && !layout.selected.contains(&index) {
            continue;
        }
        let rw = layout.widths.get(index).copied().or(layout.width);
        let rh = layout.heights.get(index).copied().or(layout.height);
        let (Some(rw), Some(rh)) = (rw, rh) else {
            continue;
        };
        let (x, y) = (layout.xs[index], layout.ys[index]);
        areas.push(Raw {
            x: 0.5 + (x - rw / 2.0) / w,
            y: 0.5 + (y * y_direction - rh / 2.0) / h,
            width: rw / w,
            height: rh / h,
            state: if focused {
                AfState::InFocus
            } else {
                AfState::Selected
            },
        });
    }
    areas
}

struct CanonLayout {
    image_width: f64,
    image_height: f64,
    /// Common area size when the record has no per-point sizes.
    width: Option<f64>,
    height: Option<f64>,
    widths: Vec<f64>,
    heights: Vec<f64>,
    xs: Vec<f64>,
    ys: Vec<f64>,
    in_focus: Vec<usize>,
    selected: Vec<usize>,
}

fn signed(values: &[u16]) -> Vec<f64> {
    values.iter().map(|&v| f64::from(v as i16)).collect()
}

/// Indices of the set bits of 16-bit words, lowest word first.
fn set_bits(words: &[u16]) -> Vec<usize> {
    words
        .iter()
        .enumerate()
        .flat_map(|(word, &bits)| {
            (0..16)
                .filter(move |bit| bits >> bit & 1 == 1)
                .map(move |bit| word * 16 + bit)
        })
        .collect()
}

fn canon_af_info2(values: &[u16], is_eos: bool, original_5d: bool) -> Option<CanonLayout> {
    let count = usize::from(*values.get(2)?);
    if count == 0 || count > 1024 {
        return None;
    }
    let (canon_w, canon_h) = (values.get(4).copied()?, values.get(5).copied()?);
    let (af_w, af_h) = (values.get(6).copied()?, values.get(7).copied()?);
    let (w, h) = if original_5d {
        (canon_w, canon_h)
    } else {
        (af_w, af_h)
    };
    if w == 0 || h == 0 {
        return None;
    }
    let block = |index: usize| values.get(8 + index * count..8 + (index + 1) * count);
    let bit_words = count.div_ceil(16);
    let bits_at = 8 + 4 * count;
    let in_focus = values.get(bits_at..bits_at + bit_words)?;
    // AFPointsSelected is only defined for EOS bodies.
    let selected = if is_eos {
        values
            .get(bits_at + bit_words..bits_at + 2 * bit_words)
            .unwrap_or(&[])
    } else {
        &[]
    };
    Some(CanonLayout {
        image_width: f64::from(w),
        image_height: f64::from(h),
        width: None,
        height: None,
        widths: signed(block(0)?),
        heights: signed(block(1)?),
        xs: signed(block(2)?),
        ys: signed(block(3)?),
        in_focus: set_bits(in_focus),
        selected: set_bits(selected),
    })
}

fn canon_af_info(values: &[u16], original_5d: bool) -> Option<CanonLayout> {
    let count = usize::from(*values.first()?);
    if count == 0 || count > 1024 {
        return None;
    }
    let (canon_w, canon_h) = (values.get(2).copied()?, values.get(3).copied()?);
    let (af_w, af_h) = (values.get(4).copied()?, values.get(5).copied()?);
    let (w, h) = if original_5d {
        (canon_w, canon_h)
    } else {
        (af_w, af_h)
    };
    if w == 0 || h == 0 {
        return None;
    }
    let xs = values.get(8..8 + count)?;
    let ys = values.get(8 + count..8 + 2 * count)?;
    let bits_at = 8 + 2 * count;
    let in_focus = values.get(bits_at..bits_at + count.div_ceil(16))?;
    Some(CanonLayout {
        image_width: f64::from(w),
        image_height: f64::from(h),
        width: Some(f64::from(values.get(6).copied()? as i16)),
        height: Some(f64::from(values.get(7).copied()? as i16)),
        widths: Vec::new(),
        heights: Vec::new(),
        xs: signed(xs),
        ys: signed(ys),
        in_focus: set_bits(in_focus),
        selected: Vec::new(),
    })
}

// ---------------------------------------------------------------- Nikon

/// Nikon `AFInfo2` (tag 0xB7 of the type-3 maker note): version 0300 (Expeed 6:
/// D6, D780, Z5, Z6, Z7, Z50, Zfc and their successors) and 0400 to 0402
/// (Expeed 7: Z8, Z9, Z6iii, Zf, Z50ii, Z5ii) when the camera recorded the AF
/// area position. A selected area without a recorded result stays `Selected`.
/// (from julyx10/lap@c306fc9c, `nikon_maker_note` and the Nikon branch of `from_tags`)
fn nikon_areas(source: &Source<'_>) -> Vec<Raw> {
    // Type-3 notes hold their own TIFF header at byte 10; every offset inside is
    // relative to it. Never scan arbitrary bytes for signatures.
    if !source.maker_bytes.starts_with(b"Nikon\0\x02") {
        return Vec::new();
    }
    let Some(tiff) = source.maker_bytes.get(10..).and_then(Tiff::open) else {
        return Vec::new();
    };
    let Some(ifd) = tiff.u32(4).and_then(|offset| usize::try_from(offset).ok()) else {
        return Vec::new();
    };
    let Some(info) = byte_values(&tiff, ifd, 0x00B7) else {
        return Vec::new();
    };
    let number = |at: usize| -> Option<f64> {
        let bytes: [u8; 2] = info.get(at..at + 2)?.try_into().ok()?;
        Some(f64::from(tiff.u16_from(bytes)))
    };
    // AFInfo2Version 0300 and 0301, 0400 to 0402. Byte 7 says the area position
    // is filled in.
    let (width_at, has_result) = match info.get(..4) {
        Some(b"0300" | b"0301") => (0x2A, false),
        Some(b"0400" | b"0401" | b"0402") => (0x3E, true),
        _ => return Vec::new(),
    };
    if info.get(7) != Some(&1) {
        return Vec::new();
    }
    let (Some(w), Some(h), Some(x), Some(y), Some(rw), Some(rh)) = (
        number(width_at),
        number(width_at + 2),
        number(width_at + 4),
        number(width_at + 6),
        number(width_at + 8),
        number(width_at + 10),
    ) else {
        return Vec::new();
    };
    if w == 0.0 || h == 0.0 {
        return Vec::new();
    }
    let state = if has_result {
        match info.get(0x4A) {
            Some(0) => AfState::OutOfFocus,
            Some(1) => AfState::InFocus,
            _ => return Vec::new(),
        }
    } else {
        AfState::Selected
    };
    vec![Raw {
        x: (x - rw / 2.0) / w,
        y: (y - rh / 2.0) / h,
        width: rw / w,
        height: rh / h,
        state,
    }]
}

#[cfg(test)]
mod tests {
    use super::*;

    type Entry = (u16, u16, u32, Vec<u8>);

    fn bytes16(le: bool, values: &[u16]) -> Vec<u8> {
        values
            .iter()
            .flat_map(|v| if le { v.to_le_bytes() } else { v.to_be_bytes() })
            .collect()
    }

    fn bytes32(le: bool, value: u32) -> [u8; 4] {
        if le {
            value.to_le_bytes()
        } else {
            value.to_be_bytes()
        }
    }

    fn shorts(le: bool, tag: u16, values: &[u16]) -> Entry {
        (tag, 3, values.len() as u32, bytes16(le, values))
    }

    fn ascii(tag: u16, text: &str) -> Entry {
        let mut data = text.as_bytes().to_vec();
        data.push(0);
        (tag, 2, data.len() as u32, data)
    }

    fn undefined(tag: u16, data: Vec<u8>) -> Entry {
        (tag, 7, data.len() as u32, data)
    }

    /// An IFD placed at `at`; values over four bytes follow the directory.
    fn ifd(le: bool, entries: &[Entry], at: usize) -> Vec<u8> {
        let mut out = bytes16(le, &[entries.len() as u16]);
        let mut tail = Vec::new();
        let data_start = at + 2 + entries.len() * 12 + 4;
        for (tag, kind, count, data) in entries {
            out.extend(bytes16(le, &[*tag, *kind]));
            out.extend(bytes32(le, *count));
            if data.len() <= 4 {
                out.extend(data);
                out.extend(std::iter::repeat_n(0u8, 4 - data.len()));
            } else {
                out.extend(bytes32(le, (data_start + tail.len()) as u32));
                tail.extend(data);
                if tail.len() % 2 == 1 {
                    tail.push(0);
                }
            }
        }
        out.extend([0u8; 4]);
        out.extend(tail);
        out
    }

    enum Maker {
        /// Sony: the 12-byte header, then the IFD with TIFF-absolute offsets.
        Sony(Vec<Entry>),
        /// Canon: the IFD directly, TIFF-absolute offsets.
        Canon(Vec<Entry>),
        /// Nikon type 3: its own TIFF header, offsets relative to it.
        Nikon(Vec<Entry>),
    }

    /// A raw-shaped TIFF: IFD0 with make, model and orientation, the Exif IFD
    /// with the maker note.
    fn raw_tiff(le: bool, make: &str, model: &str, orientation: u16, maker: Maker) -> Vec<u8> {
        let ifd0 = |exif_at: usize| {
            ifd(
                le,
                &[
                    ascii(0x010F, make),
                    ascii(0x0110, model),
                    shorts(le, 0x0112, &[orientation]),
                    (0x8769, 4, 1, bytes32(le, exif_at as u32).to_vec()),
                ],
                8,
            )
        };
        let exif_at = 8 + ifd0(0).len();
        // The maker note is the Exif IFD's only value, right after its directory.
        let maker_at = exif_at + 2 + 12 + 4;
        let note = match &maker {
            Maker::Sony(entries) => {
                let mut note = b"SONY DSC \0\0\0".to_vec();
                note.extend(ifd(le, entries, maker_at + 12));
                note
            }
            Maker::Canon(entries) => ifd(le, entries, maker_at),
            Maker::Nikon(entries) => {
                let mut note = b"Nikon\0\x02\x10\0\0".to_vec();
                note.extend(if le { b"II*\0" } else { b"MM\0*" });
                note.extend(bytes32(le, 8));
                note.extend(ifd(le, entries, 8));
                note
            }
        };
        let mut data = (if le { b"II*\0" } else { b"MM\0*" }).to_vec();
        data.extend(bytes32(le, 8));
        data.extend(ifd0(exif_at));
        data.extend(ifd(le, &[undefined(0x927C, note)], exif_at));
        data
    }

    fn assert_area(area: &AfArea, expected: (f64, f64, f64, f64), state: AfState) {
        let got = (area.x, area.y, area.width, area.height);
        for (a, b) in [
            (got.0, expected.0),
            (got.1, expected.1),
            (got.2, expected.2),
            (got.3, expected.3),
        ] {
            assert!((a - b).abs() < 1e-9, "{got:?} != {expected:?}");
        }
        assert_eq!(area.state, state);
    }

    fn sony_note(location: [u16; 4], frame: Option<[u16; 3]>, points: &[(u16, u16)]) -> Vec<Entry> {
        let mut entries = vec![shorts(true, 0x2027, &location)];
        if let Some(frame) = frame {
            // The real files store this as 6 undefined bytes.
            entries.push(undefined(0x2037, bytes16(true, &frame)));
        }
        if !points.is_empty() {
            let mut block = vec![0u8; 66];
            block[1] = points.len() as u8;
            block[2..4].copy_from_slice(&640u16.to_le_bytes());
            block[4..6].copy_from_slice(&428u16.to_le_bytes());
            for (index, (x, y)) in points.iter().enumerate() {
                block[6 + index * 4..8 + index * 4].copy_from_slice(&x.to_le_bytes());
                block[8 + index * 4..10 + index * 4].copy_from_slice(&y.to_le_bytes());
            }
            entries.push(undefined(0x202A, block));
        }
        entries.sort_by_key(|entry| entry.0);
        entries
    }

    #[test]
    fn sony_a7c_ii_focus_frame_matches_exiftool_values() {
        // ILCE-7CM2 raws: exiftool 13.55 FocusLocation "7008 4672 3504 2336" and
        // FocusFrameSize "745 594 257" (centre frame); "7008 4672 6077 2141", "153 156 257".
        let raw = |location, frame, orientation| {
            read_af_areas(&raw_tiff(
                true,
                "SONY",
                "ILCE-7CM2",
                orientation,
                Maker::Sony(sony_note(location, Some(frame), &[])),
            ))
        };
        let centre = raw([7008, 4672, 3504, 2336], [745, 594, 257], 1);
        assert_eq!(centre.len(), 1);
        assert_area(
            &centre[0],
            (
                0.5 - 745.0 / 7008.0 / 2.0,
                0.5 - 594.0 / 4672.0 / 2.0,
                745.0 / 7008.0,
                594.0 / 4672.0,
            ),
            AfState::Selected,
        );
        let small = raw([7008, 4672, 6077, 2141], [153, 156, 257], 1);
        assert_area(
            &small[0],
            (
                (6077.0 - 76.5) / 7008.0,
                (2141.0 - 78.0) / 4672.0,
                153.0 / 7008.0,
                156.0 / 4672.0,
            ),
            AfState::Selected,
        );
        // Orientation 8 (portrait, rotated): the frame follows the rotation.
        let rotated = raw([7008, 4672, 6077, 2141], [153, 156, 257], 8);
        assert_area(
            &rotated[0],
            (
                (2141.0 - 78.0) / 4672.0,
                1.0 - (6077.0 + 76.5) / 7008.0,
                156.0 / 4672.0,
                153.0 / 7008.0,
            ),
            AfState::Selected,
        );
    }

    #[test]
    fn sony_a7c_ii_ignores_focal_plane_points_that_do_not_line_up() {
        // Frame at 6077,2141 but locations in the 640x428 area at y 200-240: the
        // 7CM2 writes these off the frame, so only the frame is drawn.
        let points = [(555, 220), (573, 220), (573, 240)];
        let areas = read_af_areas(&raw_tiff(
            true,
            "SONY",
            "ILCE-7CM2",
            1,
            Maker::Sony(sony_note(
                [7008, 4672, 6077, 2141],
                Some([153, 156, 257]),
                &points,
            )),
        ));
        assert_eq!(areas.len(), 1);
        assert_eq!(areas[0].state, AfState::Selected);
    }

    #[test]
    fn sony_rx100_vii_draws_focal_plane_points() {
        // DSC-RX100M7: FocusLocation "5472 3648 3112 1831", no FocusFrameSize,
        // FocalPlaneAFPointArea "640 428" and four locations.
        let points = [(364, 215), (386, 239), (364, 239), (343, 239)];
        let areas = read_af_areas(&raw_tiff(
            true,
            "SONY",
            "DSC-RX100M7",
            1,
            Maker::Sony(sony_note([5472, 3648, 3112, 1831], None, &points)),
        ));
        assert_eq!(areas.len(), 4);
        for (area, (x, y)) in areas.iter().zip(points) {
            let (cx, cy) = (f64::from(x) / 640.0, f64::from(y) / 428.0);
            assert_area(
                area,
                (
                    cx - SONY_CELL_WIDTH / 2.0,
                    cy - SONY_CELL_HEIGHT / 2.0,
                    SONY_CELL_WIDTH,
                    SONY_CELL_HEIGHT,
                ),
                AfState::InFocus,
            );
        }
    }

    #[test]
    fn sony_without_frame_or_points_marks_the_focus_location() {
        let areas = read_af_areas(&raw_tiff(
            true,
            "SONY",
            "DSC-RX100M7",
            1,
            Maker::Sony(sony_note([5472, 3648, 3300, 1634], None, &[])),
        ));
        assert_eq!(areas.len(), 1);
        assert_eq!(areas[0].state, AfState::Selected);
        assert!((areas[0].x + areas[0].width / 2.0 - 3300.0 / 5472.0).abs() < 1e-9);
    }

    #[test]
    fn sony_manual_focus_and_missing_locations_draw_nothing() {
        let mut entries = sony_note([7008, 4672, 3504, 2336], Some([745, 594, 257]), &[]);
        entries.push((0x201B, 1, 1, vec![0]));
        entries.sort_by_key(|entry| entry.0);
        assert!(
            read_af_areas(&raw_tiff(
                true,
                "SONY",
                "ILCE-7CM2",
                1,
                Maker::Sony(entries)
            ))
            .is_empty()
        );
        let none = sony_note([0, 0, 0, 0], None, &[]);
        assert!(
            read_af_areas(&raw_tiff(true, "SONY", "ILCE-7CM2", 1, Maker::Sony(none))).is_empty()
        );
    }

    fn canon_af_info2(
        count: usize,
        af_size: (u16, u16),
        canon_size: (u16, u16),
        rows: [&[i16]; 4],
        in_focus: u16,
        selected: u16,
    ) -> Vec<u16> {
        let mut values = vec![
            0u16,
            13,
            count as u16,
            1,
            canon_size.0,
            canon_size.1,
            af_size.0,
            af_size.1,
        ];
        for row in rows {
            let mut row: Vec<u16> = row.iter().map(|&v| v as u16).collect();
            row.resize(count, 0);
            values.extend(row);
        }
        values.extend([in_focus, 0, selected, 0]);
        values
    }

    #[test]
    fn canon_eos_m_reports_the_selected_point() {
        // EOS M IMG_4624.CR2: 31 points, AFImage 5184x3456, point 0 at (634, -504),
        // 516x688, AFPointsInFocus and AFPointsSelected both "0"; CameraType EOS High-end.
        let values = canon_af_info2(
            31,
            (5184, 3456),
            (5184, 3456),
            [&[516], &[688], &[634], &[-504]],
            0,
            1,
        );
        let areas = read_af_areas(&raw_tiff(
            true,
            "Canon",
            "Canon EOS M",
            1,
            Maker::Canon(vec![shorts(true, 0x0026, &values)]),
        ));
        assert_eq!(areas.len(), 1);
        // EOS Y is upward-positive: y = 0.5 + (504 - 344) / 3456.
        assert_area(
            &areas[0],
            (
                0.5 + (634.0 - 258.0) / 5184.0,
                0.5 + (504.0 - 344.0) / 3456.0,
                516.0 / 5184.0,
                688.0 / 3456.0,
            ),
            AfState::Selected,
        );
        // The point is both selected and in focus when its bit is also set there.
        let focused = canon_af_info2(
            31,
            (5184, 3456),
            (5184, 3456),
            [&[516], &[688], &[634], &[-504]],
            1,
            1,
        );
        let areas = read_af_areas(&raw_tiff(
            true,
            "Canon",
            "Canon EOS M",
            1,
            Maker::Canon(vec![shorts(true, 0x0026, &focused)]),
        ));
        assert_eq!(areas[0].state, AfState::InFocus);
    }

    #[test]
    fn canon_compact_flips_the_y_axis_and_has_no_selected_points() {
        // PowerShot G9 X IMG_3301.CR2: 35 points, AFImage 5472x3648, one 547x412
        // area at the centre, CameraType Compact (250), AFPointsInFocus "0".
        let mut settings = vec![0u16; 27];
        settings[26] = 250;
        let values = canon_af_info2(
            35,
            (5472, 3648),
            (2304, 1536),
            [&[547], &[412], &[100], &[200]],
            1,
            1,
        );
        let areas = read_af_areas(&raw_tiff(
            true,
            "Canon",
            "Canon PowerShot G9 X",
            1,
            Maker::Canon(vec![
                shorts(true, 0x0001, &settings),
                shorts(true, 0x0026, &values),
            ]),
        ));
        // Compact Y is downward-positive; the selected word is ignored off EOS.
        assert_eq!(areas.len(), 1);
        assert_area(
            &areas[0],
            (
                0.5 + (100.0 - 273.5) / 5472.0,
                0.5 + (200.0 - 206.0) / 3648.0,
                547.0 / 5472.0,
                412.0 / 3648.0,
            ),
            AfState::InFocus,
        );
    }

    #[test]
    fn canon_original_5d_uses_the_older_record_and_canon_image_size() {
        // EOS 5D IMG_1428.CR2 (AFInfo 0x12): 15 points, CanonImage 4368x2912,
        // AFImage 4992x3328, area 119x119, point 8 (0,0) in focus.
        let mut values = vec![15u16, 15, 4368, 2912, 4992, 3328, 119, 119];
        let xs: [i16; 15] = [
            -1043, -499, 0, 499, 1043, 499, 0, -499, 0, -199, 0, 199, 199, 0, -199,
        ];
        let ys: [i16; 15] = [
            0, 249, 445, 249, 0, -249, -445, -249, 0, 249, 249, 249, -249, -249, -249,
        ];
        values.extend(xs.iter().map(|&v| v as u16));
        values.extend(ys.iter().map(|&v| v as u16));
        values.extend([1u16 << 8]);
        let areas = read_af_areas(&raw_tiff(
            true,
            "Canon",
            "Canon EOS 5D",
            1,
            Maker::Canon(vec![shorts(true, 0x0012, &values)]),
        ));
        assert_eq!(areas.len(), 1);
        assert_area(
            &areas[0],
            (
                0.5 - 59.5 / 4368.0,
                0.5 - 59.5 / 2912.0,
                119.0 / 4368.0,
                119.0 / 2912.0,
            ),
            AfState::InFocus,
        );
        // Any later 5D uses the AF image size instead.
        let areas = read_af_areas(&raw_tiff(
            true,
            "Canon",
            "Canon EOS 5D Mark II",
            1,
            Maker::Canon(vec![shorts(true, 0x0012, &values)]),
        ));
        assert!((areas[0].width - 119.0 / 4992.0).abs() < 1e-9);
    }

    fn nikon_info(
        version: &[u8; 4],
        coordinates: u8,
        at: usize,
        numbers: [u16; 6],
        result: Option<u8>,
        le: bool,
    ) -> Vec<u8> {
        let mut info = vec![0u8; 0x50];
        info[..4].copy_from_slice(version);
        info[7] = coordinates;
        for (index, value) in numbers.iter().enumerate() {
            info[at + index * 2..at + index * 2 + 2].copy_from_slice(&bytes16(le, &[*value]));
        }
        if let Some(result) = result {
            info[0x4A] = result;
        }
        info
    }

    #[test]
    fn nikon_z7_and_zf_match_exiftool_values() {
        // Z 7 (0300, big-endian maker note): AFImage 8256x5504, centre (4908, 2752), 292x324.
        let z7 = nikon_info(
            b"0300",
            1,
            0x2A,
            [8256, 5504, 4908, 2752, 292, 324],
            None,
            false,
        );
        let areas = read_af_areas(&raw_tiff(
            false,
            "NIKON CORPORATION",
            "NIKON Z 7",
            1,
            Maker::Nikon(vec![undefined(0x00B7, z7)]),
        ));
        assert_eq!(areas.len(), 1);
        assert_area(
            &areas[0],
            (
                (4908.0 - 146.0) / 8256.0,
                (2752.0 - 162.0) / 5504.0,
                292.0 / 8256.0,
                324.0 / 5504.0,
            ),
            AfState::Selected,
        );
        // Z f (0401): AFImage 6048x4032, centre (3023, 2016), 1859x1452, FocusResult "Focus".
        let zf = nikon_info(
            b"0401",
            1,
            0x3E,
            [6048, 4032, 3023, 2016, 1859, 1452],
            Some(1),
            true,
        );
        let areas = read_af_areas(&raw_tiff(
            true,
            "NIKON CORPORATION",
            "NIKON Z f",
            1,
            Maker::Nikon(vec![undefined(0x00B7, zf.clone())]),
        ));
        assert_eq!(areas.len(), 1);
        assert_eq!(areas[0].state, AfState::InFocus);
        // Not recorded, or an unknown result: nothing is drawn.
        let mut unavailable = zf.clone();
        unavailable[7] = 0;
        let mut unknown = zf;
        unknown[0x4A] = 2;
        for info in [unavailable, unknown] {
            let areas = read_af_areas(&raw_tiff(
                true,
                "NIKON CORPORATION",
                "NIKON Z f",
                1,
                Maker::Nikon(vec![undefined(0x00B7, info)]),
            ));
            assert!(areas.is_empty());
        }
    }

    #[test]
    fn orientation_table_keeps_the_area_geometry() {
        let expected = [
            (0.1, 0.2, 0.3, 0.4),
            (0.6, 0.2, 0.3, 0.4),
            (0.6, 0.4, 0.3, 0.4),
            (0.1, 0.4, 0.3, 0.4),
            (0.2, 0.1, 0.4, 0.3),
            (0.4, 0.1, 0.4, 0.3),
            (0.4, 0.6, 0.4, 0.3),
            (0.2, 0.6, 0.4, 0.3),
        ];
        for (index, expected) in expected.into_iter().enumerate() {
            let area = region(0.1, 0.2, 0.3, 0.4, AfState::Selected, index as u8 + 1).unwrap();
            assert_area(&area, expected, AfState::Selected);
        }
        assert!(region(f64::NAN, 0.0, 0.1, 0.1, AfState::Selected, 1).is_none());
        assert!(region(0.9, 0.0, 0.2, 0.1, AfState::Selected, 1).is_none());
    }

    #[test]
    fn truncated_or_foreign_files_give_no_areas() {
        assert!(read_af_areas(&[]).is_empty());
        assert!(read_af_areas(b"not an image").is_empty());
        let tiff = raw_tiff(
            true,
            "Canon",
            "Canon EOS M",
            1,
            Maker::Canon(vec![shorts(
                true,
                0x0026,
                &canon_af_info2(
                    31,
                    (5184, 3456),
                    (5184, 3456),
                    [&[516], &[688], &[634], &[-504]],
                    0,
                    1,
                ),
            )]),
        );
        for length in 0..tiff.len() {
            let _ = read_af_areas(&tiff[..length]);
        }
        let other = raw_tiff(true, "FUJIFILM", "X-T5", 1, Maker::Canon(vec![]));
        assert!(read_af_areas(&other).is_empty());
    }

    #[test]
    fn reads_the_exif_segment_of_a_jpeg() {
        let tiff = raw_tiff(
            true,
            "SONY",
            "DSC-RX100M7",
            1,
            Maker::Sony(sony_note([5472, 3648, 3300, 1634], None, &[])),
        );
        let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE1];
        jpeg.extend(((tiff.len() + 8) as u16).to_be_bytes());
        jpeg.extend(b"Exif\0\0");
        jpeg.extend(&tiff);
        jpeg.extend([0xFF, 0xD9]);
        assert_eq!(read_af_areas(&jpeg), read_af_areas(&tiff));
        assert_eq!(read_af_areas(&jpeg).len(), 1);
    }

    /// Checks every raw in `RAPIDROOM_AF_CORPUS` against exiftool: the areas are
    /// recomputed from exiftool's decoded tags. Skipped when the variable is unset.
    #[test]
    fn matches_exiftool_on_corpus_files_when_present() {
        let Ok(dir) = std::env::var("RAPIDROOM_AF_CORPUS") else {
            return;
        };
        let mut checked = 0usize;
        let mut with_areas = 0usize;
        let mut entries: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .collect();
        entries.sort();
        for path in entries {
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_string();
            let lower = name.to_ascii_lowercase();
            if !["arw", "cr2", "cr3", "nef", "jpg"]
                .iter()
                .any(|ext| lower.ends_with(ext))
            {
                continue;
            }
            let output = std::process::Command::new("exiftool")
                .args([
                    "-j",
                    "-G1",
                    "-a",
                    "-Make",
                    "-Model",
                    "-Orientation#",
                    "-FocusLocation#",
                    "-FocusFrameSize#",
                    "-FocusMode#",
                ])
                .args([
                    "-FocalPlaneAFPointArea#",
                    "-FocalPlaneAFPointsUsed#",
                    "-AFImageWidth#",
                    "-AFImageHeight#",
                ])
                .args([
                    "-CanonImageWidth#",
                    "-CanonImageHeight#",
                    "-AFAreaWidth#",
                    "-AFAreaHeight#",
                    "-AFAreaWidths#",
                    "-AFAreaHeights#",
                ])
                .args([
                    "-AFAreaXPositions#",
                    "-AFAreaYPositions#",
                    "-AFPointsInFocus",
                    "-AFPointsSelected",
                    "-CameraType#",
                ])
                .args([
                    "-AFCoordinatesAvailable#",
                    "-AFAreaXPosition#",
                    "-AFAreaYPosition#",
                    "-FocusResult#",
                    "-AFInfo2Version",
                ])
                .args([
                    "-FocalPlaneAFPointLocation1#",
                    "-FocalPlaneAFPointLocation2#",
                    "-FocalPlaneAFPointLocation3#",
                    "-FocalPlaneAFPointLocation4#",
                    "-FocalPlaneAFPointLocation5#",
                ])
                .args([
                    "-FocalPlaneAFPointLocation6#",
                    "-FocalPlaneAFPointLocation7#",
                    "-FocalPlaneAFPointLocation8#",
                    "-FocalPlaneAFPointLocation9#",
                    "-FocalPlaneAFPointLocation10#",
                ])
                .args([
                    "-FocalPlaneAFPointLocation11#",
                    "-FocalPlaneAFPointLocation12#",
                    "-FocalPlaneAFPointLocation13#",
                    "-FocalPlaneAFPointLocation14#",
                    "-FocalPlaneAFPointLocation15#",
                ])
                .arg(&path)
                .output()
                .unwrap();
            assert!(output.status.success(), "{name}");
            let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
            let tags = &json[0];
            let expected = reference_areas(tags);
            let bytes = std::fs::read(&path).unwrap();
            let got = read_af_areas(&bytes);
            assert_eq!(got.len(), expected.len(), "{name}: {got:?} vs {expected:?}");
            for (got, want) in got.iter().zip(&expected) {
                assert_area(got, (want.x, want.y, want.width, want.height), want.state);
            }
            checked += 1;
            with_areas += usize::from(!expected.is_empty());
        }
        assert!(checked > 0, "no files in the corpus directory");
        eprintln!("checked {checked} files, {with_areas} with AF areas");
    }

    fn tag_text(tags: &serde_json::Value, name: &str) -> Option<String> {
        let object = tags.as_object()?;
        let (_, value) = object
            .iter()
            .find(|(key, _)| key.rsplit(':').next() == Some(name))?;
        Some(match value {
            serde_json::Value::String(text) => text.clone(),
            other => other.to_string(),
        })
    }

    fn tag_numbers(tags: &serde_json::Value, name: &str) -> Vec<f64> {
        tag_text(tags, name)
            .unwrap_or_default()
            .split(|c: char| c.is_whitespace() || c == ',')
            .filter_map(|part| part.parse().ok())
            .collect()
    }

    /// The areas exiftool's decoded tags imply, by the same rules as Lap's
    /// reader, written out independently of the byte parsers above.
    fn reference_areas(tags: &serde_json::Value) -> Vec<AfArea> {
        let make = tag_text(tags, "Make")
            .unwrap_or_default()
            .to_ascii_lowercase();
        let model = tag_text(tags, "Model").unwrap_or_default();
        let orientation = tag_numbers(tags, "Orientation")
            .first()
            .map_or(1, |&v| v as u8);
        let mut raw: Vec<Raw> = Vec::new();
        if make.starts_with("sony") {
            let location = tag_numbers(tags, "FocusLocation");
            let manual = tag_numbers(tags, "FocusMode").first() == Some(&0.0)
                && tag_text(tags, "FocusMode").is_some();
            if let [w, h, x, y] = location[..]
                && w > 0.0
                && h > 0.0
                && !(x == 0.0 && y == 0.0)
                && !manual
            {
                let frame = tag_numbers(tags, "FocusFrameSize");
                let frame = match frame[..] {
                    [fw, fh, flag] if fw > 0.0 && fh > 0.0 && flag != 0.0 => Some((fw / w, fh / h)),
                    _ => None,
                };
                let area = tag_numbers(tags, "FocalPlaneAFPointArea");
                let mut points = Vec::new();
                if model.starts_with("DSC-")
                    && let [aw, ah] = area[..]
                {
                    for index in 1..=15 {
                        if let [px, py] =
                            tag_numbers(tags, &format!("FocalPlaneAFPointLocation{index}"))[..]
                        {
                            points.push((px / aw, py / ah));
                        }
                    }
                }
                let selected = frame.or_else(|| {
                    points
                        .is_empty()
                        .then_some((SONY_CELL_WIDTH, SONY_CELL_HEIGHT))
                });
                if let Some((fw, fh)) = selected {
                    raw.push(clamped(x / w, y / h, fw, fh, AfState::Selected));
                }
                for (px, py) in points {
                    raw.push(clamped(
                        px,
                        py,
                        SONY_CELL_WIDTH,
                        SONY_CELL_HEIGHT,
                        AfState::InFocus,
                    ));
                }
            }
        } else if make.starts_with("canon") {
            let original_5d = model == "Canon EOS 5D";
            let (wn, hn) = if original_5d {
                ("CanonImageWidth", "CanonImageHeight")
            } else {
                ("AFImageWidth", "AFImageHeight")
            };
            let (w, h) = (
                tag_numbers(tags, wn).first().copied().unwrap_or(0.0),
                tag_numbers(tags, hn).first().copied().unwrap_or(0.0),
            );
            if w > 0.0 && h > 0.0 {
                let direction = if tag_text(tags, "CameraType").as_deref() == Some("Compact") {
                    1.0
                } else {
                    -1.0
                };
                let (xs, ys) = (
                    tag_numbers(tags, "AFAreaXPositions"),
                    tag_numbers(tags, "AFAreaYPositions"),
                );
                let (ws, hs) = (
                    tag_numbers(tags, "AFAreaWidths"),
                    tag_numbers(tags, "AFAreaHeights"),
                );
                let indices = |name: &str| -> Vec<usize> {
                    tag_numbers(tags, name)
                        .into_iter()
                        .map(|v| v as usize)
                        .collect()
                };
                let (focused, selected) = (indices("AFPointsInFocus"), indices("AFPointsSelected"));
                for index in 0..xs.len().min(ys.len()) {
                    if !focused.contains(&index) && !selected.contains(&index) {
                        continue;
                    }
                    let rw = ws
                        .get(index)
                        .copied()
                        .or_else(|| tag_numbers(tags, "AFAreaWidth").first().copied());
                    let rh = hs
                        .get(index)
                        .copied()
                        .or_else(|| tag_numbers(tags, "AFAreaHeight").first().copied());
                    if let (Some(rw), Some(rh)) = (rw, rh) {
                        raw.push(Raw {
                            x: 0.5 + (xs[index] - rw / 2.0) / w,
                            y: 0.5 + (ys[index] * direction - rh / 2.0) / h,
                            width: rw / w,
                            height: rh / h,
                            state: if focused.contains(&index) {
                                AfState::InFocus
                            } else {
                                AfState::Selected
                            },
                        });
                    }
                }
            }
        } else if make.starts_with("nikon")
            && tag_text(tags, "AFCoordinatesAvailable").as_deref() == Some("1")
        {
            let number = |name: &str| tag_numbers(tags, name).first().copied();
            if let (Some(w), Some(h), Some(x), Some(y), Some(rw), Some(rh)) = (
                number("AFImageWidth"),
                number("AFImageHeight"),
                number("AFAreaXPosition"),
                number("AFAreaYPosition"),
                number("AFAreaWidth"),
                number("AFAreaHeight"),
            ) {
                let state = match number("FocusResult") {
                    Some(1.0) => Some(AfState::InFocus),
                    Some(0.0) => Some(AfState::OutOfFocus),
                    Some(_) => None,
                    None => Some(AfState::Selected),
                };
                if let Some(state) = state {
                    raw.push(Raw {
                        x: (x - rw / 2.0) / w,
                        y: (y - rh / 2.0) / h,
                        width: rw / w,
                        height: rh / h,
                        state,
                    });
                }
            }
        }
        raw.into_iter()
            .filter_map(|a| region(a.x, a.y, a.width, a.height, a.state, orientation))
            .collect()
    }
}
