//! Checks the picture sizes in a raw before rawler uses them (#1278).
//!
//! rawler asks for the memory of the whole picture with the numbers in the file, also when only
//! the header is read. When the system refuses that memory the process ends, which no caller can
//! catch. So a damaged size has to be found before.

use rawler::decoders::{Decoder, FormatHint, RawDecodeParams, WellKnownIFD};
use rawler::decompressors::ljpeg::LjpegDecompressor;
use rawler::formats::bmff::Bmff;
use rawler::formats::ciff::{CiffIFD, CiffTag};
use rawler::formats::tiff::reader::TiffReader;
use rawler::formats::tiff::{GenericTiffReader, IFD};
use rawler::rawsource::RawSource;
use rawler::{RawlerError, Result};

/// A picture of up to this many samples passes at any file size, so that a raw that was cut off
/// still gives its header and its preview.
const ALWAYS: u64 = 1 << 29;
/// Plain and lossless samples take at least one bit.
const PER_BYTE: u64 = 8;
/// Deflate, JPEG XL and lossy JPEG store an even area in next to nothing.
const PER_BYTE_COMPRESSED: u64 = 8 * 1024;
const MAX_CHANNELS: u64 = 1024;

const IMAGE_WIDTH: u16 = 0x100;
const IMAGE_LENGTH: u16 = 0x101;
const BITS_PER_SAMPLE: u16 = 0x102;
const COMPRESSION: u16 = 0x103;
const STRIP_OFFSETS: u16 = 0x111;
const SAMPLES_PER_PIXEL: u16 = 0x115;
const TILE_WIDTH: u16 = 0x142;
const TILE_LENGTH: u16 = 0x143;
/// Where old Canon files keep the offset of the raw data, in the maker note.
const CANON_OLD_OFFSET: u16 = 0x81;
const CANON_RGGB_TABLE: u16 = 33424;

/// `rawler::get_decoder`, but an error for a raw whose picture can't be as large as it says.
/// Everything that decodes a raw has to start here.
pub fn get_decoder(source: &RawSource) -> Result<Box<dyn Decoder>> {
    let decoder = rawler::get_decoder(source)?;
    check_sizes(source, decoder.as_ref())?;
    Ok(decoder)
}

/// `None` also when rawler gives up on a damaged raw with a panic.
pub fn caught<T>(read: impl FnOnce() -> Option<T>) -> Option<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(read))
        .ok()
        .flatten()
}

fn check_sizes(source: &RawSource, decoder: &dyn Decoder) -> Result<()> {
    let bytes = source.buf();
    let file_len = bytes.len() as u64;
    let check = |width, height| check_size(file_len, width, height, 1, false);
    let ifd = |kind| {
        decoder
            .ifd(source, &RawDecodeParams::default(), kind)
            .ok()
            .flatten()
    };
    let le_u32 = |at: usize| {
        let value = bytes.get(at..at.checked_add(4)?)?;
        Some(u32::from_le_bytes(value.try_into().ok()?))
    };
    let hint = decoder.format_hint();
    match hint {
        FormatHint::CR3 => {
            let traks = Bmff::new(&mut source.reader()).map(|bmff| bmff.filebox.moov.traks);
            for trak in traks.unwrap_or_default() {
                let craw = trak.mdia.minf.stbl.stsd.craw;
                if let Some(size) = craw.and_then(|craw| craw.cmp1) {
                    check(size.f_width.into(), size.f_height.into())?;
                }
            }
            return Ok(());
        }
        FormatHint::CRW => {
            let heap = CiffIFD::new_file(source).ok();
            let info = heap
                .as_ref()
                .and_then(|heap| heap.find_entry(CiffTag::SensorInfo));
            if let Some((width, height)) =
                info.and_then(|info| info.try_u32(1).zip(info.try_u32(2)))
            {
                check(width.into(), height.into())?;
            }
            return Ok(());
        }
        FormatHint::ARI => {
            if let Some((width, height)) = le_u32(0x14).zip(le_u32(0x18)) {
                check(width.into(), height.into())?;
            }
            return Ok(());
        }
        FormatHint::MRW => {
            let (width, height) = minolta_size(bytes).unwrap_or_default();
            return check(width, height);
        }
        // The blocks of a RAF are a list of their own, which only its decoder reads.
        FormatHint::RAF => {
            let lists = [ifd(WellKnownIFD::Root), ifd(WellKnownIFD::Raw)];
            for ifd in lists.into_iter().flatten() {
                check_ifd(file_len, &ifd, hint)?;
            }
            return Ok(());
        }
        // Phase One has its own list of tags, straight after the TIFF header.
        FormatHint::IIQ => {
            let (width, height) = phase_one_size(le_u32).unwrap_or_default();
            check(width.into(), height.into())?;
        }
        _ => {}
    }

    let Ok(tiff) = GenericTiffReader::new(&mut source.reader(), 0, 0, None, &[CANON_RGGB_TABLE])
    else {
        return Ok(());
    };
    for ifd in tiff.chains() {
        check_ifd(file_len, ifd, hint)?;
    }
    if hint == FormatHint::CR2 {
        let old = ifd(WellKnownIFD::Makernote).and_then(|note| number(&note, CANON_OLD_OFFSET, 0));
        let strips = tiff
            .find_ifds_with_tag(STRIP_OFFSETS)
            .into_iter()
            .filter_map(|ifd| number(ifd, STRIP_OFFSETS, 0));
        // Canon's raw data has its size in its own header.
        for offset in strips.chain(old) {
            let data = usize::try_from(offset).ok().and_then(|at| bytes.get(at..));
            if let Some(Ok(raw)) = data.map(LjpegDecompressor::new) {
                check(raw.width() as u64, raw.height() as u64)?;
            }
        }
    }
    Ok(())
}

fn number(ifd: &IFD, tag: u16, index: usize) -> Option<u64> {
    let value = &ifd.entries().get(&tag)?.value;
    Some(value.get_usize(index).ok()?? as u64)
}

fn check_ifd(file_len: u64, ifd: &IFD, hint: FormatHint) -> Result<()> {
    let pair = |width, height| number(ifd, width, 0).zip(number(ifd, height, 0));
    let mut sizes = vec![pair(IMAGE_WIDTH, IMAGE_LENGTH)];
    match hint {
        // The older RAF block holds height and width in one tag.
        FormatHint::RAF => sizes.extend([
            pair(0xf001, 0xf002),
            number(ifd, IMAGE_WIDTH, 1).zip(number(ifd, IMAGE_WIDTH, 0)),
        ]),
        FormatHint::RW2 => sizes.push(pair(0x2, 0x3)),
        FormatHint::KDC => sizes.push(pair(0xfd00, 0xfd01)),
        _ => {}
    }
    let channels = number(ifd, SAMPLES_PER_PIXEL, 0).unwrap_or(1);
    let bits = number(ifd, BITS_PER_SAMPLE, 0).unwrap_or(16);
    let compressed = match number(ifd, COMPRESSION, 0) {
        // Lossless JPEG or, for 8 bits, the usual one.
        Some(7) => bits <= 8,
        Some(6 | 8 | 32946 | 34892 | 52546) => true,
        _ => false,
    };
    // Tiles are stored whole, also when they reach over the edge.
    let whole_tiles = |size: u64, tile: Option<u64>| match tile {
        Some(tile) if tile > 0 => size.div_ceil(tile).saturating_mul(tile),
        _ => size,
    };
    for (width, height) in sizes.into_iter().flatten() {
        check_size(
            file_len,
            whole_tiles(width, number(ifd, TILE_WIDTH, 0)),
            whole_tiles(height, number(ifd, TILE_LENGTH, 0)),
            channels,
            compressed,
        )?;
    }
    for child in ifd.sub_ifds().values().flatten().chain(&ifd.chain) {
        check_ifd(file_len, child, hint)?;
    }
    Ok(())
}

fn check_size(
    file_len: u64,
    width: u64,
    height: u64,
    channels: u64,
    compressed: bool,
) -> Result<()> {
    let per_byte = if compressed {
        PER_BYTE_COMPRESSED
    } else {
        PER_BYTE
    };
    let limit = file_len.saturating_mul(per_byte).max(ALWAYS);
    let pixels = width.saturating_mul(height);
    let is_possible = channels <= MAX_CHANNELS && pixels.saturating_mul(channels) <= limit;
    // Three channels of 16 bits come out of some files that only name one.
    let memory = pixels.saturating_mul((channels * 4).max(6));
    if is_possible && can_reserve(memory) {
        return Ok(());
    }
    Err(RawlerError::decoder_failed(format!(
        "the file is damaged: it says {width}x{height} pixels with {channels} channels"
    )))
}

/// Whether the system gives this much memory. It is given back at once.
fn can_reserve(len: u64) -> bool {
    usize::try_from(len).is_ok_and(|len| Vec::<u8>::new().try_reserve_exact(len).is_ok())
}

/// Width and height of the PRD block of a Minolta raw.
fn minolta_size(bytes: &[u8]) -> Option<(u64, u64)> {
    let be = |at: usize, len: usize| {
        let value = bytes.get(at..at.checked_add(len)?)?;
        Some(value.iter().fold(0, |n, byte| n << 8 | u64::from(*byte)))
    };
    let end = be(4, 4)?.saturating_add(8);
    let mut at = 8;
    let mut size = None;
    while (at as u64).saturating_add(20) < end {
        if be(at, 4)? == 0x505244 {
            size = Some((be(at + 18, 2)?, be(at + 16, 2)?));
        }
        at = at.checked_add(usize::try_from(be(at + 4, 4)?).ok()?)? + 8;
    }
    size
}

fn phase_one_size(le_u32: impl Fn(usize) -> Option<u32>) -> Option<(u32, u32)> {
    let at = |offset: u32, more: usize| (offset as usize).checked_add(more);
    let list = at(le_u32(16)?, 8)?;
    let (mut width, mut height) = (0, 0);
    for index in 0..le_u32(list)? as usize {
        let entry = list.checked_add(8 + index.checked_mul(16)?)?;
        match le_u32(entry)? {
            0x108 => width = le_u32(entry + 12)?,
            0x109 => height = le_u32(entry + 12)?,
            _ => {}
        }
    }
    Some((width, height))
}

#[cfg(test)]
#[path = "rapidroom_raw_size_tests.rs"]
mod tests;
