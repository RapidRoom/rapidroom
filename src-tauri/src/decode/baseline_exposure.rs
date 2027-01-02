use crate::adjustments::rapidroom_lens::{SonyCameraData, SonyTable, valid_distortion};
use crate::app::settings::AppSettings;
use crate::decode::rapidroom_image_loader::RawBytes;
use rawler::bits::Endian;
use rawler::decoders::{Decoder, FormatHint, RawDecodeParams, WellKnownIFD};
use rawler::formats::bmff::Bmff;
use rawler::formats::tiff::reader::TiffReader;
use rawler::formats::tiff::{IFD, Value, ifd::OffsetMode};
use rawler::rawsource::RawSource;
use rawler::tags::{DngTag, ExifTag};
use serde::{Deserialize, Serialize};
use std::io::Cursor;
use std::panic::{AssertUnwindSafe, catch_unwind};

const HIGHLIGHT_BIAS_MIN: f32 = -1.0;
const HIGHLIGHT_BIAS_MAX: f32 = 4.0;

const CANON_LIGHTING_OPT: u16 = 0x4018;
const FUJI_DEVELOPMENT_DYNAMIC_RANGE: u16 = 0x1403;
const FUJI_AUTO_DYNAMIC_RANGE: u16 = 0x140b;
const NIKON_COLOR_SPACE: u16 = 0x001e;
const NIKON_COLOR_SPACE_ADOBE_RGB: i32 = 2;
const NIKON_ACTIVE_D_LIGHTING: u16 = 0x0022;
const OLYMPUS_CAMERA_SETTINGS: u16 = 0x2020;
const OLYMPUS_GRADATION: u16 = 0x050f;
const PENTAX_DYNAMIC_RANGE_EXPANSION: u16 = 0x0069;

const RAF_JPEG_OFFSET_POSITION: usize = 84;
const RAF_JPEG_TIFF_HEADER: u32 = 12;
const FUJI_MAKERNOTE_HEADER: &[u8] = b"FUJIFILM";
const FUJI_MAKERNOTE_IFD_OFFSET: u32 = 12;

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct RawExposure {
    pub scene_referred: bool,
    pub dng_baseline: Option<f32>,
    pub highlight_preservation: f32,
    pub camera_baseline: Option<f32>,
}

impl RawExposure {
    pub fn camera_compensation(&self, compensate_highlights: bool) -> f32 {
        self.camera_baseline.unwrap_or(0.0)
            + if compensate_highlights {
                self.highlight_preservation
            } else {
                0.0
            }
    }

    pub fn compensation(&self, options: BaselineOptions) -> f32 {
        let baseline = options
            .baseline_exposure
            .map_or(0.0, |amount| match self.dng_baseline {
                Some(dng_baseline) => dng_baseline,
                None if self.scene_referred => amount,
                None => 0.0,
            });
        let highlight_preservation = if options.compensate_highlight_preservation {
            self.highlight_preservation
        } else {
            0.0
        };
        baseline + highlight_preservation
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BaselineOptions {
    pub baseline_exposure: Option<f32>,
    pub compensate_highlight_preservation: bool,
}

impl BaselineOptions {
    pub fn from_settings(settings: &AppSettings) -> Self {
        Self {
            baseline_exposure: settings
                .enable_baseline_exposure
                .then_some(settings.baseline_exposure),
            compensate_highlight_preservation: settings.compensate_highlight_preservation,
        }
    }
}

pub fn read(
    decoder: &dyn Decoder,
    file_bytes: &[u8],
    is_monochrome: bool,
    make: &str,
    model: &str,
) -> RawExposure {
    let highlight_preservation = catch_unwind(AssertUnwindSafe(|| {
        highlight_preservation(decoder.format_hint(), file_bytes)
    }))
    .unwrap_or(0.0);
    let dng_baseline = dng_baseline(decoder, file_bytes);
    RawExposure {
        scene_referred: !is_monochrome,
        dng_baseline,
        // An explicit DNG zero is a baseline, not permission to add a camera fallback.
        camera_baseline: dng_baseline
            .or_else(|| camera_baseline(make, model))
            .filter(|value| value.is_finite()),
        highlight_preservation: highlight_preservation
            .clamp(HIGHLIGHT_BIAS_MIN, HIGHLIGHT_BIAS_MAX),
    }
}

fn camera_baseline(make: &str, model: &str) -> Option<f32> {
    if make.trim().eq_ignore_ascii_case("SONY") && matches!(model.trim(), "ILCE-7CM2" | "ILCE-7RM5")
    {
        Some(0.35)
    } else {
        None
    }
}

fn dng_baseline(decoder: &dyn Decoder, file_bytes: &[u8]) -> Option<f32> {
    let tags = decoder
        .ifd(
            &RawSource::new_from_slice(file_bytes),
            &RawDecodeParams::default(),
            WellKnownIFD::Root,
        )
        .ok()??;
    [DngTag::BaselineExposure, DngTag::BaselineExposureOffset]
        .into_iter()
        .filter_map(|tag| tags.get_entry(tag)?.value.get_f32(0).ok().flatten())
        .reduce(|total, value| total + value)
}

fn highlight_preservation(format: FormatHint, file_bytes: &[u8]) -> f32 {
    match format {
        FormatHint::CR2 => tiff_makernote(file_bytes).map(|makernote| canon(&makernote)),
        FormatHint::CR3 => Bmff::new_buf(file_bytes)
            .ok()
            .and_then(|bmff| bmff.filebox.moov.cr3desc)
            .map(|desc| canon(desc.cmt3.tiff.root_ifd())),
        FormatHint::NEF | FormatHint::NRW => {
            tiff_makernote(file_bytes).map(|makernote| nikon(&makernote))
        }
        FormatHint::PEF => tiff_makernote(file_bytes).map(|makernote| pentax(&makernote)),
        FormatHint::ORF => olympus_camera_settings(file_bytes).map(|settings| olympus(&settings)),
        FormatHint::RAF => fuji_makernote(file_bytes).map(|makernote| fuji(&makernote)),
        FormatHint::DNG => own_highlight_preservation(file_bytes),
        _ => None,
    }
    .unwrap_or(0.0)
}

/// Our note in `DNGPrivateData` starts with this. Every line after it is a name with its values. A
/// line with another name is passed over, so a later version can add one.
const OWN_NOTE: &str = "RapidRoom\0";
const HIGHLIGHTS: &str = "highlight preservation ";
const SONY_DISTORTION: &str = "sony distortion ";
const MAX_PRIVATE_DATA: u64 = 64 << 10;

#[cfg(test)]
pub fn note_for_copy(exposure: RawExposure) -> Option<Vec<u8>> {
    own_note_with(highlights_line(exposure))
}

fn highlights_line(exposure: RawExposure) -> Option<String> {
    let value = exposure.highlight_preservation;
    (value != 0.0).then(|| format!("{HIGHLIGHTS}{value}"))
}

fn own_note_with(lines: impl IntoIterator<Item = String>) -> Option<Vec<u8>> {
    let lines: Vec<String> = lines.into_iter().collect();
    (!lines.is_empty()).then(|| format!("{OWN_NOTE}{}", lines.join("\n")).into_bytes())
}

/// What a DNG made from this raw has to remember of its maker notes, which it can't keep (#1186).
pub fn note_of(source: &[u8]) -> Option<Vec<u8>> {
    let highlights = crate::decode::raw_processing::read_as_shot(source)
        .and_then(|shot| highlights_line(shot.exposure));
    let distortion = sony_distortion_of(source).map(|table| {
        let samples = &table.samples[..usize::from(table.knots)];
        let samples: Vec<String> = samples.iter().map(i16::to_string).collect();
        format!("{SONY_DISTORTION}{}", samples.join(" "))
    });
    own_note_with(highlights.into_iter().chain(distortion))
}

/// The table that Auto lens correction uses for this raw (#1206).
fn sony_distortion_of(source: &[u8]) -> Option<SonyTable> {
    let root = IFD::new_root(&mut Cursor::new(source), 0).ok()?;
    if root.get_entry(DngTag::DNGVersion).is_some() {
        return sony_distortion_in_copy(source);
    }
    let make = root.get_entry(ExifTag::Make)?.value.as_string()?.clone();
    SonyCameraData::from_raw(&make, source)?.distortion
}

/// The table in the note of a denoised copy.
pub(crate) fn sony_distortion_in_copy(file: &(impl RawBytes + ?Sized)) -> Option<SonyTable> {
    let samples = own_note(file, SONY_DISTORTION)?
        .split(' ')
        .map(str::parse)
        .collect::<Result<Vec<i16>, _>>()
        .ok()?;
    SonyTable::from_knots(&samples).filter(valid_distortion)
}

fn own_note(file: &(impl RawBytes + ?Sized), name: &str) -> Option<String> {
    let note = private_data(file)?;
    let lines = std::str::from_utf8(&note).ok()?.strip_prefix(OWN_NOTE)?;
    let line = lines.lines().find_map(|line| line.strip_prefix(name))?;
    Some(line.to_string())
}

/// `DNGPrivateData` alone: another tag of a DNG can hold the whole original raw.
fn private_data(file: &(impl RawBytes + ?Sized)) -> Option<Vec<u8>> {
    let little = match &*file.range(0, 4)? {
        b"II\x2a\0" => true,
        b"MM\0\x2a" => false,
        _ => return None,
    };
    let number = |at: u64, size: u64| -> Option<u64> {
        let bytes = file.range(at, size)?;
        let add = |sum: u64, byte: &u8| sum << 8 | u64::from(*byte);
        Some(if little {
            bytes.iter().rev().fold(0, add)
        } else {
            bytes.iter().fold(0, add)
        })
    };
    let ifd = number(4, 4)?;
    let entry = (0..number(ifd, 2)?)
        .map(|index| ifd + 2 + index * 12)
        .find(|entry| number(*entry, 2) == Some(DngTag::DNGPrivateData as u64))?;
    let (kind, count) = (number(entry + 2, 2)?, number(entry + 4, 4)?);
    // Bytes, or bytes without a meaning. Four or fewer would stand in the entry itself.
    if !matches!(kind, 1 | 7) || !(5..=MAX_PRIVATE_DATA).contains(&count) {
        return None;
    }
    Some(file.range(number(entry + 8, 4)?, count)?.into_owned())
}

fn own_highlight_preservation(file_bytes: &[u8]) -> Option<f32> {
    let note = own_note(file_bytes, HIGHLIGHTS)?;
    note.parse().ok().filter(|value: &f32| value.is_finite())
}

fn exif_with_makernote(cursor: &mut Cursor<&[u8]>, tiff_offset: u32) -> Option<IFD> {
    IFD::new_root(cursor, tiff_offset)
        .ok()?
        .find_first_ifd_with_tag(ExifTag::MakerNotes)
        .cloned()
}

fn makernote_start(exif: &IFD) -> Option<u32> {
    Some(exif.base + exif.get_entry(ExifTag::MakerNotes)?.offset()? as u32)
}

fn tiff_makernote(file_bytes: &[u8]) -> Option<IFD> {
    let mut cursor = Cursor::new(file_bytes);
    exif_with_makernote(&mut cursor, 0)?
        .parse_makernote(&mut cursor, OffsetMode::Absolute, &[])
        .ok()?
}

fn fuji_makernote(file_bytes: &[u8]) -> Option<IFD> {
    let jpeg_offset = u32::from_be_bytes(
        file_bytes
            .get(RAF_JPEG_OFFSET_POSITION..RAF_JPEG_OFFSET_POSITION + 4)?
            .try_into()
            .ok()?,
    );
    let mut cursor = Cursor::new(file_bytes);
    let exif = exif_with_makernote(&mut cursor, jpeg_offset + RAF_JPEG_TIFF_HEADER)?;
    if !matches!(
        exif.get_entry(ExifTag::MakerNotes).map(|entry| &entry.value),
        Some(Value::Undefined(data)) if data.starts_with(FUJI_MAKERNOTE_HEADER)
    ) {
        return None;
    }
    IFD::new(
        &mut cursor,
        FUJI_MAKERNOTE_IFD_OFFSET,
        makernote_start(&exif)?,
        0,
        Endian::Little,
        &[],
    )
    .ok()
}

fn olympus_camera_settings(file_bytes: &[u8]) -> Option<IFD> {
    let mut cursor = Cursor::new(file_bytes);
    let exif = exif_with_makernote(&mut cursor, 0)?;
    let makernote = rawler::decoders::orf::parse_makernote(&mut cursor, &exif).ok()??;
    let settings_offset = makernote
        .get_entry_raw_with_len(OLYMPUS_CAMERA_SETTINGS, &mut cursor, 4)
        .ok()??
        .get_force_u32(0);
    IFD::new(
        &mut cursor,
        settings_offset,
        makernote_start(&exif)?,
        0,
        makernote.endian,
        &[],
    )
    .ok()
}

fn integers(ifd: &IFD, tag: u16) -> Vec<i32> {
    ifd.get_entry(tag)
        .map(|entry| {
            (0..entry.value.count())
                .map_while(|index| entry.value.get_i32(index).ok().flatten())
                .collect()
        })
        .unwrap_or_default()
}

fn first_integer(ifd: &IFD, tag: u16) -> Option<i32> {
    ifd.get_entry(tag)?.value.get_i32(0).ok().flatten()
}

fn canon(makernote: &IFD) -> f32 {
    let lighting_opt = integers(makernote, CANON_LIGHTING_OPT);
    let auto_lighting_optimizer = match lighting_opt.get(2) {
        Some(0) => 0.5,
        Some(1) => 0.33,
        Some(2) => 0.66,
        _ => 0.0,
    };
    let highlight_tone_priority = match lighting_opt.get(3) {
        Some(&state) if state > 0 => 1.0,
        _ => 0.0,
    };
    auto_lighting_optimizer + highlight_tone_priority
}

fn fuji(makernote: &IFD) -> f32 {
    match [FUJI_DEVELOPMENT_DYNAMIC_RANGE, FUJI_AUTO_DYNAMIC_RANGE]
        .into_iter()
        .find_map(|tag| first_integer(makernote, tag))
    {
        Some(200) => 1.0,
        Some(400) => 2.0,
        _ => 0.0,
    }
}

pub fn is_nikon_adobe_rgb<B>(file_bytes: &B) -> bool
where
    B: crate::decode::rapidroom_image_loader::RawBytes + ?Sized,
{
    crate::decode::raw_processing::read_from_prefix(file_bytes, |bytes, _| {
        tiff_makernote(bytes).map(|makernote| first_integer(&makernote, NIKON_COLOR_SPACE))
    })
    .flatten()
        == Some(NIKON_COLOR_SPACE_ADOBE_RGB)
}

fn nikon(makernote: &IFD) -> f32 {
    if first_integer(makernote, NIKON_COLOR_SPACE) == Some(4) {
        return 2.0;
    }
    match first_integer(makernote, NIKON_ACTIVE_D_LIGHTING) {
        Some(3) => 0.33,
        Some(5) => 0.66,
        Some(7) => 1.0,
        Some(8) => 1.1,
        Some(9) => 1.2,
        Some(10) => 1.3,
        Some(11) => 1.33,
        _ => 0.0,
    }
}

fn olympus(camera_settings: &IFD) -> f32 {
    match integers(camera_settings, OLYMPUS_GRADATION).as_slice() {
        [_, _, _, 1, ..] => 0.33,
        [-1, -1, 1, ..] => 0.66,
        _ => 0.0,
    }
}

fn pentax(makernote: &IFD) -> f32 {
    match makernote
        .get_entry(PENTAX_DYNAMIC_RANGE_EXPANSION)
        .map(|entry| &entry.value)
    {
        Some(Value::Undefined(data)) if data.first() == Some(&1) => 1.0,
        _ => 0.0,
    }
}
