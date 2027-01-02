//! A denoised copy keeps the camera match of its original. The match is fitted to the sensor data
//! without its blown-out pixels, and in a copy those are smoothed and no longer recognised. They
//! then pull the fit away, and the copy gets other tones than its original.
use crate::decode::camera_match::{CameraMatch, ColorMatch, MAX_EXPOSURE};
use crate::decode::raw_processing::read_camera_match;
use rawler::decoders::FormatHint;
use rawler::formats::tiff::{IFD, Value};
use rawler::tags::DngTag;
use std::io::Cursor;

/// Count up when `camera_match::fit` changes: copies with an older note are fitted again.
const NOTE: &str = "RapidRoom\0camera match 1 ";

/// More than the fit's steps can add up to.
const MAX_MIX: f32 = 5.0;

/// The tag next to the camera's preview that holds the note.
pub const TAG: u16 = DngTag::DNGPrivateData as u16;

/// What the copy of this raw has to remember. Also that the camera's picture did not fit the raw:
/// it must not fit the copy either.
pub fn note_of(source: &[u8]) -> Option<Vec<u8>> {
    let look = serde_json::to_string(&read_camera_match(source)).ok()?;
    Some(format!("{NOTE}{look}").into_bytes())
}

/// The match a copy brings along, `Some(None)` when its original has none.
pub fn read(format: FormatHint, file_bytes: &[u8]) -> Option<Option<CameraMatch>> {
    if format != FormatHint::DNG {
        return None;
    }
    let root = IFD::new_root(&mut Cursor::new(file_bytes), 0).ok()?;
    root.find_ifds_with_tag(DngTag::DNGPrivateData)
        .into_iter()
        .filter_map(|ifd| match &ifd.get_entry(DngTag::DNGPrivateData)?.value {
            Value::Byte(note) | Value::Undefined(note) => std::str::from_utf8(note).ok(),
            _ => None,
        })
        .find_map(|note| serde_json::from_str(note.strip_prefix(NOTE)?).ok())
        .filter(|look: &Option<CameraMatch>| look.as_ref().is_none_or(can_be_fitted))
}

/// Whether `camera_match::fit` can give this. Numbers from a damaged file could turn the photo black.
fn can_be_fitted(look: &CameraMatch) -> bool {
    let color = |color: &ColorMatch| {
        color.exposure.abs() <= MAX_EXPOSURE
            && color
                .matrix
                .as_flattened()
                .iter()
                .all(|v| v.abs() <= MAX_MIX)
    };
    color(&look.basic)
        && color(&look.agx)
        && look.curve.is_sorted()
        && look.curve.iter().all(|v| (0.0..=1.0).contains(v))
}
