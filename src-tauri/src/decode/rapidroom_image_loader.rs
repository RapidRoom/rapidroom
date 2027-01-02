//! RapidRoom's image-loading additions. Upstream's `image_loader.rs` calls
//! these from its decision points, so upstream syncs only meet those calls.

use crate::adjustments::rapidroom_lateral_ca::LateralCa;
use crate::app::settings::AppSettings;
use crate::app::state::{AppState, LoadedImage, PreviewTarget};
use crate::decode::baseline_exposure::is_nikon_adobe_rgb;
use crate::decode::formats::{has_non_raw_image_signature, is_raw_file};
use crate::decode::image_loader::{
    UNCALIBRATED, adobe_rgb_to_srgb, exif_orientation, get_or_decode_pristine,
    get_or_decode_pristine_in, is_exif_adobe_rgb, load_and_prepare_inner,
};
use crate::render::cache_utils::{
    DecodeFingerprint, DecodeFlights, DecodedImageCache, DecodedImageCacheHit, Flight, FlightGuard,
    SharedDecode, clear_preview_slot,
};
use crate::render::geometry::apply_orientation;
use anyhow::Result;
use image::{DynamicImage, GenericImageView, ImageReader};
use moxcms::ColorProfile;
use rawler::Orientation;
use serde_json::Value;
use std::borrow::Cow;
use std::collections::HashMap;
use std::io::Cursor;
use std::panic;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Instant;
use tauri::{Emitter, Manager};

/// A file with a RAW extension that holds a standard image decodes as that image.
pub fn decode_as_raw(bytes: &[u8], path_for_ext_check: &str) -> bool {
    let mut decode_as_raw = is_raw_file(path_for_ext_check);
    if decode_as_raw && has_non_raw_image_signature(bytes) {
        log::info!(
            "'{}' has a RAW extension but contains a standard image, decoding it as such",
            path_for_ext_check
        );
        decode_as_raw = false;
    }
    decode_as_raw
}

/// Decode a render source without persisting EXIF or migrating any legacy cache.
/// Comparison rendering calls this so merely looking at a photo cannot edit it.
pub fn load_and_prepare_read_only(
    bytes: &[u8],
    path: &str,
    adjustments: &Value,
    use_fast_raw_dev: bool,
    settings: &AppSettings,
    cancel_token: Option<(Arc<AtomicUsize>, usize)>,
) -> Result<(DynamicImage, f32)> {
    load_and_prepare_inner(
        bytes,
        path,
        adjustments,
        use_fast_raw_dev,
        settings,
        cancel_token,
        false,
    )
}

/// A raw file's bytes, whole in memory (or mapped), or read range by range.
pub(crate) trait RawBytes {
    fn len(&self) -> u64;
    /// `offset..offset + len`, or `None` past the end or on a read error.
    fn range(&self, offset: u64, len: u64) -> Option<Cow<'_, [u8]>>;
    /// True once a read inside the file failed (a dropped share, a file cut
    /// short after opening). Results read so far may be incomplete.
    fn read_failed(&self) -> bool {
        false
    }
}

impl RawBytes for [u8] {
    fn len(&self) -> u64 {
        <[u8]>::len(self) as u64
    }

    fn range(&self, offset: u64, len: u64) -> Option<Cow<'_, [u8]>> {
        let start = usize::try_from(offset).ok()?;
        let end = usize::try_from(offset.checked_add(len)?).ok()?;
        self.get(start..end).map(Cow::Borrowed)
    }
}

/// Reads a file in chunks as the preview lookup asks for them. A network
/// share sends only those chunks, and a share that drops or a file cut short
/// gives a read error instead of the SIGBUS a memory map would raise.
pub(crate) struct FileRanges {
    file: std::fs::File,
    len: u64,
    chunks: std::cell::RefCell<HashMap<u64, std::rc::Rc<[u8]>>>,
    /// The longest large prefix fetched so far.
    head: std::cell::RefCell<Vec<u8>>,
    failed: std::cell::Cell<bool>,
    /// Every read that reached the file, as `(offset, length)`.
    #[cfg(test)]
    reads: std::cell::RefCell<Vec<(u64, u64)>>,
    #[cfg(test)]
    fails_from: Option<u64>,
}

const FILE_RANGE_CHUNK: u64 = 256 << 10;

/// Tests stand in for a share that drops: reads of a listed file by the listed
/// reader fail when they reach past the offset.
#[cfg(test)]
pub(crate) static FAILING_READS: std::sync::Mutex<Vec<(std::path::PathBuf, Reader, u64)>> =
    std::sync::Mutex::new(Vec::new());

#[cfg(test)]
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Reader {
    Header,
    Fingerprint,
}

#[cfg(test)]
pub(crate) fn fails_from(path: &Path, reader: Reader) -> Option<u64> {
    let failing = FAILING_READS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    failing
        .iter()
        .find(|(listed, by, _)| listed == path && *by == reader)
        .map(|(_, _, offset)| *offset)
}

/// Whether `path` is read by range, never mapped.
fn read_by_range(path: &Path) -> bool {
    #[cfg(test)]
    if fails_from(path, Reader::Header).is_some() {
        return true;
    }
    crate::library::file_ops::on_network_share(path)
}

impl FileRanges {
    pub(crate) fn open(path: &Path) -> std::io::Result<Self> {
        let file = std::fs::File::open(path)?;
        let len = file.metadata()?.len();
        crate::library::file_ops::advise_random_access(&file);
        Ok(Self {
            file,
            len,
            chunks: Default::default(),
            head: Default::default(),
            failed: Default::default(),
            #[cfg(test)]
            reads: Default::default(),
            #[cfg(test)]
            fails_from: fails_from(path, Reader::Header),
        })
    }

    fn read_at(&self, offset: u64, len: u64) -> Option<Vec<u8>> {
        // A share that stopped answering times out on every read; ask only once.
        if self.failed.get() {
            return None;
        }
        let read = self.read_exact_at(offset, len);
        if read.is_none() {
            self.failed.set(true);
        }
        read
    }

    fn read_exact_at(&self, offset: u64, len: u64) -> Option<Vec<u8>> {
        #[cfg(test)]
        {
            self.reads.borrow_mut().push((offset, len));
            if self.fails_from.is_some_and(|from| offset + len > from) {
                return None;
            }
        }
        let mut buf = vec![0; usize::try_from(len).ok()?];
        #[cfg(unix)]
        std::os::unix::fs::FileExt::read_exact_at(&self.file, &mut buf, offset).ok()?;
        #[cfg(windows)]
        {
            let mut done = 0;
            while done < buf.len() {
                let n = std::os::windows::fs::FileExt::seek_read(
                    &self.file,
                    &mut buf[done..],
                    offset + done as u64,
                )
                .ok()?;
                if n == 0 {
                    return None;
                }
                done += n;
            }
        }
        Some(buf)
    }

    /// `0..len`, fetching only what an earlier prefix didn't: header readers
    /// retry on growing prefixes, up to the whole file (CR3).
    fn prefix(&self, len: u64) -> Option<Vec<u8>> {
        let mut head = self.head.borrow_mut();
        // Start with the chunks the smaller requests already fetched.
        while (head.len() as u64) < len && (head.len() as u64).is_multiple_of(FILE_RANGE_CHUNK) {
            let index = head.len() as u64 / FILE_RANGE_CHUNK;
            let Some(chunk) = self.chunks.borrow().get(&index).cloned() else {
                break;
            };
            head.extend_from_slice(&chunk);
        }
        let have = head.len() as u64;
        if have < len {
            head.extend_from_slice(&self.read_at(have, len - have)?);
        }
        head.get(..usize::try_from(len).ok()?).map(<[u8]>::to_vec)
    }

    #[cfg(test)]
    pub(crate) fn reads(&self) -> Vec<(u64, u64)> {
        self.reads.borrow().clone()
    }

    #[cfg(test)]
    pub(crate) fn chunks_read(&self) -> usize {
        self.chunks.borrow().len()
    }

    fn chunk(&self, index: u64) -> Option<std::rc::Rc<[u8]>> {
        if let Some(chunk) = self.chunks.borrow().get(&index) {
            return Some(chunk.clone());
        }
        let start = index * FILE_RANGE_CHUNK;
        let len = FILE_RANGE_CHUNK.min(self.len.checked_sub(start)?);
        let in_head = self
            .head
            .borrow()
            .get(usize::try_from(start).ok()?..usize::try_from(start + len).ok()?)
            .map(std::rc::Rc::<[u8]>::from);
        let chunk = match in_head {
            Some(chunk) => chunk,
            None => self.read_at(start, len)?.into(),
        };
        self.chunks.borrow_mut().insert(index, chunk.clone());
        Some(chunk)
    }
}

impl RawBytes for FileRanges {
    fn len(&self) -> u64 {
        self.len
    }

    fn read_failed(&self) -> bool {
        self.failed.get()
    }

    fn range(&self, offset: u64, len: u64) -> Option<Cow<'_, [u8]>> {
        let end = offset.checked_add(len)?;
        if end > self.len {
            return None;
        }
        if len > 2 * FILE_RANGE_CHUNK {
            let read = match offset {
                0 => self.prefix(len),
                _ => self.read_at(offset, len),
            };
            return read.map(Cow::Owned);
        }
        let mut out = Vec::with_capacity(len as usize);
        let mut at = offset;
        while at < end {
            let chunk = self.chunk(at / FILE_RANGE_CHUNK)?;
            let from = (at % FILE_RANGE_CHUNK) as usize;
            let to = chunk.len().min(from + (end - at) as usize);
            out.extend_from_slice(chunk.get(from..to)?);
            at += (to - from) as u64;
        }
        Some(Cow::Owned(out))
    }
}

/// A raw file for header readers: mapped on a local disk, read in chunks on a
/// network share. Readers see the same bytes either way.
pub(crate) enum RawFile {
    Whole(crate::library::file_ops::SourceBytes),
    Ranges(FileRanges),
}

impl RawFile {
    /// Like `read_file_mapped`: a local file that cannot be mapped (locked, empty)
    /// is an error.
    pub(crate) fn open(path: &Path) -> std::io::Result<Self> {
        if read_by_range(path) {
            FileRanges::open(path).map(Self::Ranges)
        } else {
            crate::library::file_ops::read_file_mapped(path)
                .map(Self::Whole)
                .map_err(|e| std::io::Error::other(e.to_string()))
        }
    }

    /// Like `open`, but a local file that cannot be mapped is read instead.
    pub(crate) fn open_or_read(path: &Path) -> std::io::Result<Self> {
        if read_by_range(path) {
            FileRanges::open(path).map(Self::Ranges)
        } else {
            crate::library::file_ops::read_source_bytes(path).map(Self::Whole)
        }
    }
}

/// `Read + Seek` over any byte source, for parsers that take a reader. Wrap it
/// in a `BufReader`; reads then fetch only the chunks the parser reaches.
pub(crate) struct RawReader<'a, B: ?Sized> {
    bytes: &'a B,
    pos: u64,
}

impl<'a, B: RawBytes + ?Sized> RawReader<'a, B> {
    pub(crate) fn new(bytes: &'a B) -> Self {
        Self { bytes, pos: 0 }
    }
}

impl<B: RawBytes + ?Sized> std::io::Read for RawReader<'_, B> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = (buf.len() as u64).min(self.bytes.len().saturating_sub(self.pos));
        if n == 0 {
            return Ok(0);
        }
        let bytes = self
            .bytes
            .range(self.pos, n)
            .ok_or_else(|| std::io::Error::other("file read failed"))?;
        buf[..bytes.len()].copy_from_slice(&bytes);
        self.pos += n;
        Ok(bytes.len())
    }
}

impl<B: RawBytes + ?Sized> std::io::Seek for RawReader<'_, B> {
    fn seek(&mut self, to: std::io::SeekFrom) -> std::io::Result<u64> {
        let (base, delta) = match to {
            std::io::SeekFrom::Start(at) => (at, 0),
            std::io::SeekFrom::End(delta) => (self.bytes.len(), delta),
            std::io::SeekFrom::Current(delta) => (self.pos, delta),
        };
        self.pos = base.checked_add_signed(delta).ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "seek before start")
        })?;
        Ok(self.pos)
    }
}

impl RawBytes for RawFile {
    fn len(&self) -> u64 {
        match self {
            Self::Whole(bytes) => RawBytes::len(&**bytes),
            Self::Ranges(file) => file.len(),
        }
    }

    fn range(&self, offset: u64, len: u64) -> Option<Cow<'_, [u8]>> {
        match self {
            Self::Whole(bytes) => bytes.range(offset, len),
            Self::Ranges(file) => file.range(offset, len),
        }
    }

    fn read_failed(&self) -> bool {
        matches!(self, Self::Ranges(file) if file.read_failed())
    }
}

struct TiffJpegPreviews {
    candidates: Vec<(u64, u64)>,
    orientation: Option<u16>,
    /// The camera wrote its previews in Adobe RGB. Read from the IFD entries
    /// alone: parsing the EXIF would read 64 KB or more over a network share.
    adobe_rgb: bool,
}

fn tiff_jpeg_previews<B: RawBytes + ?Sized>(buf: &B) -> Option<TiffJpegPreviews> {
    let le = match *buf.range(0, 4)? {
        [0x49, 0x49, 0x2A, 0x00] => true,
        [0x4D, 0x4D, 0x00, 0x2A] => false,
        _ => return None,
    };
    let rd16 = |o: usize| -> Option<u64> {
        let b: [u8; 2] = (*buf.range(o as u64, 2)?).try_into().ok()?;
        Some(if le {
            u16::from_le_bytes(b)
        } else {
            u16::from_be_bytes(b)
        } as u64)
    };
    let rd32 = |o: usize| -> Option<u64> {
        let b: [u8; 4] = (*buf.range(o as u64, 4)?).try_into().ok()?;
        Some(if le {
            u32::from_le_bytes(b)
        } else {
            u32::from_be_bytes(b)
        } as u64)
    };

    let mut candidates: Vec<(u64, u64)> = Vec::new();
    let root_ifd = rd32(4)?;
    let mut orientation = None;
    let (mut make, mut exif_ifd, mut is_dng) = (None, None, false);
    let mut queue: Vec<u64> = vec![root_ifd];
    let mut seen = HashMap::new();

    while let Some(ifd) = queue.pop() {
        if seen.insert(ifd, ()).is_some() || seen.len() > 64 {
            continue;
        }
        let Some(n) = rd16(ifd as usize) else {
            continue;
        };

        let mut compression: u64 = 0;
        let mut strip: Option<(u64, u64)> = None;
        let mut old_jpeg: Option<(u64, u64)> = None;

        for i in 0..n {
            let e = ifd as usize + 2 + (i as usize) * 12;
            let (Some(tag), Some(typ), Some(count)) = (rd16(e), rd16(e + 2), rd32(e + 4)) else {
                continue;
            };
            // A SHORT is left-aligned in the value field; reading it as LONG breaks big-endian files.
            let Some(val) = (if typ == 3 { rd16(e + 8) } else { rd32(e + 8) }) else {
                continue;
            };
            match tag {
                274 if ifd == root_ifd => orientation = Some(val as u16),
                271 if ifd == root_ifd && typ == 2 && count > 4 => {
                    make = buf.range(val, count.min(64));
                }
                34665 if ifd == root_ifd => exif_ifd = Some(val),
                50706 => is_dng = true,
                259 => compression = val,
                273 if count == 1 => strip = Some((val, strip.map_or(0, |s| s.1))),
                279 if count == 1 => strip = strip.map(|s| (s.0, val)).or(Some((0, val))),
                513 => old_jpeg = Some((val, old_jpeg.map_or(0, |s| s.1))),
                514 => old_jpeg = old_jpeg.map(|s| (s.0, val)).or(Some((0, val))),
                330 => {
                    if count == 1 {
                        queue.push(val);
                    } else {
                        for j in 0..count.min(8) {
                            if let Some(p) = rd32(val as usize + (j as usize) * 4) {
                                queue.push(p);
                            }
                        }
                    }
                }
                _ => {}
            }
        }

        if matches!(compression, 6 | 7)
            && let Some(s) = strip
        {
            candidates.push(s);
        }
        if let Some(oj) = old_jpeg {
            candidates.push(oj);
        }
        if let Some(next) = rd32(ifd as usize + 2 + (n as usize) * 12)
            && next != 0
        {
            queue.push(next);
        }
    }

    let uncalibrated = |ifd: u64| {
        let entries = rd16(ifd as usize).unwrap_or(0);
        (0..entries)
            .map(|i| ifd as usize + 2 + i as usize * 12)
            .find(|&entry| rd16(entry) == Some(0xA001))
            .and_then(|entry| rd16(entry + 8))
            == Some(u64::from(UNCALIBRATED))
    };
    let is_nikon = || make.is_some_and(|make| make.windows(5).any(|name| name == b"NIKON"));
    let adobe_rgb =
        !is_dng && (exif_ifd.is_some_and(uncalibrated) || is_nikon() && is_nikon_adobe_rgb(buf));

    Some(TiffJpegPreviews {
        candidates,
        orientation,
        adobe_rgb,
    })
}

fn preview_max_dim(img: &DynamicImage) -> u32 {
    img.width().max(img.height())
}

pub(super) fn preview_rank(max_dim: u32, min_dim: Option<u32>) -> (bool, i64) {
    match min_dim {
        Some(min) if max_dim >= min => (false, max_dim as i64),
        _ => (true, -(max_dim as i64)),
    }
}

/// Where a JPEG's headers end, just after its start-of-scan segment.
/// `None` when the marker walk is not clean; the caller then reads the whole stream.
pub(super) enum JpegHeaders {
    End(u64),
    /// Not a stream the image decoder accepts: no JPEG start marker, or no
    /// baseline or progressive frame before the scan (a lossless raw strip).
    Undecodable,
}

/// Walks the JPEG at `offset..offset + len` of `buf` one segment header at a time.
pub(super) fn jpeg_headers<B: RawBytes + ?Sized>(
    buf: &B,
    offset: u64,
    len: u64,
) -> Option<JpegHeaders> {
    let at = |pos: u64, n: u64| {
        (pos + n <= len)
            .then(|| buf.range(offset + pos, n))
            .flatten()
    };
    if *at(0, 2)? != [0xFF, 0xD8] {
        return Some(JpegHeaders::Undecodable);
    }
    let mut pos = 2;
    let mut frame = false;
    loop {
        let &[0xFF, marker] = &*at(pos, 2)? else {
            return None;
        };
        if matches!(marker, 0x00 | 0x01 | 0xD0..=0xD9 | 0xFF) {
            return None;
        }
        let segment = at(pos + 2, 2)?;
        let segment_len = u16::from_be_bytes([segment[0], segment[1]]) as u64;
        if segment_len < 2 {
            return None;
        }
        let end = pos + 2 + segment_len;
        match marker {
            0xC0..=0xC2 => frame = true,
            0xDA if frame => return Some(JpegHeaders::End(end.min(len))),
            0xDA => return Some(JpegHeaders::Undecodable),
            _ => {}
        }
        pos = end;
    }
}

/// `still_frame` for a JPEG or TIFF on a network share, read from its headers.
/// `None` for anything else; the caller then reads the whole file.
pub(super) fn shared_still_frame(path: &Path) -> Option<((u32, u32), u16)> {
    crate::library::file_ops::on_network_share(path)
        .then(|| still_frame_from_headers(&FileRanges::open(path).ok()?))
        .flatten()
}

fn still_frame_from_headers<B: RawBytes + ?Sized>(buf: &B) -> Option<((u32, u32), u16)> {
    let ((width, height), orientation) = match *buf.range(0, 4)? {
        [0xFF, 0xD8, ..] => {
            let Some(JpegHeaders::End(end)) = jpeg_headers(buf, 0, buf.len()) else {
                return None;
            };
            let bytes = buf.range(0, end)?;
            let size = ImageReader::with_format(Cursor::new(&*bytes), image::ImageFormat::Jpeg)
                .into_dimensions()
                .ok()?;
            let exif = exif::Reader::new()
                .read_from_container(&mut Cursor::new(&*bytes))
                .ok();
            (size, exif_orientation(exif.as_ref()))
        }
        [0x49, 0x49, 0x2A, 0x00] | [0x4D, 0x4D, 0x00, 0x2A] => {
            let reader = || std::io::BufReader::new(RawReader::new(buf));
            let mut image = ImageReader::with_format(reader(), image::ImageFormat::Tiff);
            image.no_limits();
            let orientation = tiff::decoder::Decoder::new(reader())
                .and_then(|mut decoder| decoder.find_tag(tiff::tags::Tag::Orientation))
                .ok()?
                .and_then(|value| value.into_u16().ok())
                .and_then(Orientation::from_u16);
            (image.into_dimensions().ok()?, orientation)
        }
        _ => return None,
    };
    if buf.read_failed() {
        return None;
    }
    let orientation = orientation.unwrap_or(Orientation::Normal);
    let size = if crate::decode::develop::swaps_axes(orientation) {
        (height, width)
    } else {
        (width, height)
    };
    Some((size, orientation.to_u16()))
}

/// Largest ICC profile read from a TIFF here, the same cap as for a chosen export profile.
const MAX_TIFF_ICC_BYTES: usize = 16 << 20;

/// The ICC profile of a TIFF that the `image` decoder leaves out without a word: it takes no
/// tag longer than a 32nd of the size of the pixel data. Grey and CMYK files stay without it:
/// their pixels become RGB, which a profile made for them or a mismatched one would not fit.
pub(crate) fn skipped_tiff_icc(bytes: &[u8]) -> Option<Vec<u8>> {
    tiff_icc(bytes, false)
}

/// With `any_color`, that of a grey or CMYK file too, for a caller that checks it against the pixels.
pub(crate) fn tiff_icc(bytes: &[u8], any_color: bool) -> Option<Vec<u8>> {
    if image::guess_format(bytes).ok()? != image::ImageFormat::Tiff {
        return None;
    }
    let read = || -> tiff::TiffResult<Option<Vec<u8>>> {
        let mut limits = tiff::decoder::Limits::default();
        limits.decoding_buffer_size = MAX_TIFF_ICC_BYTES;
        let mut decoder = tiff::decoder::Decoder::new(Cursor::new(bytes))?.with_limits(limits);
        use tiff::ColorType::{CMYK, CMYKA, Gray, GrayA};
        if !any_color
            && matches!(
                decoder.colortype()?,
                Gray(_) | GrayA(_) | CMYK(_) | CMYKA(_)
            )
        {
            return Ok(None);
        }
        let mut value = tiff::tags::ValueBuffer::empty(tiff::tags::Type::BYTE);
        let found = decoder
            .image_ifd()
            .find_tag_buf(tiff::tags::Tag::IccProfile, &mut value)?;
        Ok(found.map(|_| value.as_bytes().to_vec()))
    };
    match read() {
        Ok(Some(profile)) if ColorProfile::new_from_slice(&profile).is_ok() => Some(profile),
        Ok(None) => None,
        Ok(Some(_)) => {
            log::warn!("Ignoring the damaged colour profile of a TIFF");
            None
        }
        Err(error) => {
            log::warn!("Could not read the colour profile of a TIFF: {error}");
            None
        }
    }
}

/// `into_dimensions` copies the whole stream before it parses the headers.
/// For a raw file's full-size JPEG and raw strip that is most of the file,
/// which a network share sends in full, so hand it the headers only.
pub(super) fn jpeg_dimensions<B: RawBytes + ?Sized>(
    buf: &B,
    offset: u64,
    len: u64,
) -> Option<(u32, u32)> {
    let dimensions = |len: u64| {
        let bytes = buf.range(offset, len)?;
        ImageReader::with_format(Cursor::new(&*bytes), image::ImageFormat::Jpeg)
            .into_dimensions()
            .ok()
    };
    match jpeg_headers(buf, offset, len) {
        Some(JpegHeaders::Undecodable) => None,
        Some(JpegHeaders::End(end)) => dimensions(end).or_else(|| dimensions(len)),
        None => dimensions(len),
    }
}

pub(super) fn tiff_jpeg_preview<B: RawBytes + ?Sized>(
    buf: &B,
    candidates: &[(u64, u64)],
    min_dim: Option<u32>,
) -> Option<DynamicImage> {
    let mut sized: Vec<(u32, (u64, u64))> = candidates
        .iter()
        .filter_map(|&(off, len)| {
            off.checked_add(len).filter(|&end| end <= buf.len())?;
            let (w, h) = jpeg_dimensions(buf, off, len)?;
            Some((w.max(h), (off, len)))
        })
        .collect();
    sized.sort_by_key(|&(max_dim, _)| preview_rank(max_dim, min_dim));

    sized.into_iter().find_map(|(_, (off, len))| {
        image::load_from_memory_with_format(&buf.range(off, len)?, image::ImageFormat::Jpeg).ok()
    })
}

fn rawler_preview(bytes: &[u8], min_dim: Option<u32>) -> Option<(DynamicImage, Option<u16>)> {
    crate::decode::raw_processing::with_raw_source(bytes, |source| {
        let decoder = crate::decode::rapidroom_raw_size::get_decoder(source).ok()?;
        let params = rawler::decoders::RawDecodeParams::default();
        let metadata = decoder.raw_metadata(source, &params).ok();
        let orientation = metadata.as_ref().and_then(|m| m.exif.orientation);
        let preview = decoder.preview_image(source, &params).ok().flatten();
        let img = match (preview, min_dim) {
            (Some(p), Some(min)) if preview_max_dim(&p) >= min => p,
            (preview, _) => decoder
                .full_image(source, &params)
                .ok()
                .flatten()
                .into_iter()
                .chain(preview)
                .min_by_key(|img| preview_rank(preview_max_dim(img), min_dim))?,
        };
        let is_adobe_rgb = metadata.is_some_and(|m| m.exif.color_space == Some(UNCALIBRATED))
            || crate::decode::raw_processing::panasonic_preview_exif(decoder.as_ref(), source)
                .is_some_and(|exif| is_exif_adobe_rgb(&exif));
        let img = if is_adobe_rgb {
            adobe_rgb_to_srgb(img)
        } else {
            img
        };
        Some((img, orientation))
    })
}

pub(super) fn oriented(img: DynamicImage, orientation: Option<u16>) -> DynamicImage {
    match orientation {
        Some(o) if o > 1 => {
            apply_orientation(img, Orientation::from_u16(o).unwrap_or(Orientation::Normal))
        }
        _ => img,
    }
}

pub(super) fn tiff_embedded_preview<B: RawBytes + ?Sized>(
    buf: &B,
    min_dim: Option<u32>,
) -> Option<(DynamicImage, Option<u16>)> {
    let previews = tiff_jpeg_previews(buf)?;
    let mut preview = tiff_jpeg_preview(buf, &previews.candidates, min_dim)?;
    if previews.adobe_rgb {
        preview = adobe_rgb_to_srgb(preview);
    }
    Some((preview, previews.orientation))
}

pub(crate) fn embedded_preview(bytes: &[u8], min_dim: Option<u32>) -> Option<DynamicImage> {
    let (img, orientation) =
        tiff_embedded_preview(bytes, min_dim).or_else(|| rawler_preview(bytes, min_dim))?;
    Some(oriented(img, orientation))
}

/// Same preview as `embedded_preview`, read from the file range by range.
/// Only a file without TIFF JPEG previews is read whole, for rawler.
fn embedded_preview_from_file(
    file: &FileRanges,
    path: &Path,
    min_dim: Option<u32>,
) -> Option<DynamicImage> {
    let (img, orientation) = tiff_embedded_preview(file, min_dim).or_else(|| {
        let bytes = std::fs::read(path).ok()?;
        rawler_preview(&bytes, min_dim)
    })?;
    Some(oriented(img, orientation))
}

pub(crate) fn safe_embedded_preview_from_file(
    path: &Path,
    min_dim: Option<u32>,
) -> Option<DynamicImage> {
    let file = FileRanges::open(path).ok()?;
    match panic::catch_unwind(panic::AssertUnwindSafe(|| {
        embedded_preview_from_file(&file, path, min_dim)
    })) {
        Ok(preview) => preview,
        Err(_) => {
            log::warn!(
                "Embedded RAW preview extraction panicked for '{}'",
                path.display()
            );
            None
        }
    }
}

pub fn safe_embedded_preview(
    bytes: &[u8],
    path: &str,
    min_dim: Option<u32>,
) -> Option<DynamicImage> {
    match panic::catch_unwind(panic::AssertUnwindSafe(|| embedded_preview(bytes, min_dim))) {
        Ok(preview) => preview,
        Err(_) => {
            log::warn!("Embedded RAW preview extraction panicked for '{}'", path);
            None
        }
    }
}

/// Editor opens and the selected culling photo store a full-precision entry.
/// Other background work can reuse an existing entry or join an in-flight decode.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PristineCachePolicy {
    Store,
    StoreCulling,
    Reuse,
}

/// A background re-decode may replace the open photo only when it is still
/// the same file. Tethering reuses paths, so the size and the fingerprint
/// both have to agree with the provisional buffer. It also has to carry the
/// lateral-CA alignment the open photo has meanwhile been re-decoded for (#672).
fn exact_redecode_can_replace(
    current_dimensions: (u32, u32),
    decoded_dimensions: (u32, u32),
    fingerprint_before: &Option<DecodeFingerprint>,
    fingerprint_after: &Option<DecodeFingerprint>,
    alignment: (Option<LateralCa>, Option<LateralCa>),
) -> bool {
    current_dimensions == decoded_dimensions
        && fingerprint_before == fingerprint_after
        && alignment.0 == alignment.1
}

/// A follower of a path-keyed decode flight reuses the leader's buffer when
/// it decoded the same file with the same settings.
pub(crate) fn follower_hit(
    decoded_cache: &Mutex<DecodedImageCache>,
    flight: &Flight,
    fingerprint: &Option<DecodeFingerprint>,
    policy: PristineCachePolicy,
    path: &str,
) -> Option<DecodedImageCacheHit> {
    let Some(Ok(shared)) = flight.outcome() else {
        return None;
    };
    let mut cache = decoded_cache.lock().unwrap();
    shared_decode_for_fingerprint(&shared, fingerprint, policy, &mut cache, path)
}

/// The flight leader stores its decode (editor opens only) and shares it with followers.
pub(crate) fn publish_decode(
    decoded_cache: &Mutex<DecodedImageCache>,
    flight: &FlightGuard<'_>,
    path_str: String,
    fingerprint: Option<DecodeFingerprint>,
    image: DynamicImage,
    exif: HashMap<String, String>,
    policy: PristineCachePolicy,
) -> DecodedImageCacheHit {
    let image = Arc::new(image);
    // A flip during demosaic used to throw this buffer away. The caller
    // still refuses to install it once the generation has moved, and the
    // next visit can reuse it. Only the selected culling photo can add a
    // cache entry; other background jobs keep that buffer to themselves.
    if policy != PristineCachePolicy::Reuse
        && let Some(fp) = fingerprint.clone()
    {
        match policy {
            PristineCachePolicy::Store => {
                decoded_cache.lock().unwrap().insert(
                    path_str.clone(),
                    fp,
                    Arc::clone(&image),
                    exif.clone(),
                );
            }
            PristineCachePolicy::StoreCulling => {
                decoded_cache.lock().unwrap().insert_culling_if_retained(
                    path_str.clone(),
                    fp,
                    Arc::clone(&image),
                    exif.clone(),
                );
            }
            PristineCachePolicy::Reuse => {}
        }
    }
    flight.publish(Ok(Arc::new(SharedDecode {
        image: Arc::clone(&image),
        exif: exif.clone(),
        fingerprint: fingerprint.clone(),
    })));
    (image, exif, true)
}

/// A path-keyed flight can finish a decode of the previous file or the
/// previous raw settings. The follower uses that buffer only when the
/// fingerprint matches, and both missing counts as a match.
fn shared_decode_for_fingerprint(
    shared: &SharedDecode,
    fingerprint: &Option<DecodeFingerprint>,
    policy: PristineCachePolicy,
    cache: &mut crate::render::cache_utils::DecodedImageCache,
    path: &str,
) -> Option<crate::render::cache_utils::DecodedImageCacheHit> {
    if shared.fingerprint != *fingerprint {
        return None;
    }
    if let Some(fp) = fingerprint
        && cache.peek_exact(path, fp).is_none()
    {
        match policy {
            PristineCachePolicy::Store => {
                cache.insert(
                    path.to_string(),
                    fp.clone(),
                    Arc::clone(&shared.image),
                    shared.exif.clone(),
                );
            }
            PristineCachePolicy::StoreCulling => {
                cache.insert_culling_if_retained(
                    path.to_string(),
                    fp.clone(),
                    Arc::clone(&shared.image),
                    shared.exif.clone(),
                );
            }
            PristineCachePolicy::Reuse => {}
        }
    }
    Some((Arc::clone(&shared.image), shared.exif.clone(), true))
}

pub(crate) fn lookup_pristine(
    decoded_cache: &Mutex<DecodedImageCache>,
    path: &str,
    fingerprint: &DecodeFingerprint,
    policy: PristineCachePolicy,
) -> Option<crate::render::cache_utils::DecodedImageCacheHit> {
    let mut cache = decoded_cache.lock().unwrap();
    match policy {
        // The editor is opening this photo, so it becomes the newest entry.
        PristineCachePolicy::Store => cache.get_exact(path, fingerprint),
        // Culling and background hits must not move the entry to the end of the window.
        PristineCachePolicy::StoreCulling | PristineCachePolicy::Reuse => {
            cache.peek_exact(path, fingerprint)
        }
    }
}

/// Editor opens reuse a cached decode, or wait for the decode permit and decode.
/// Also returns the fingerprint taken before that wait, for the exact re-decode.
pub(crate) async fn load_pristine(
    app_handle: &tauri::AppHandle,
    state: &AppState,
    source_path: &Path,
    source_path_str: &str,
    settings: &AppSettings,
    my_generation: usize,
    cancel_token: Option<(Arc<AtomicUsize>, usize)>,
) -> Result<(DecodedImageCacheHit, Option<DecodeFingerprint>), String> {
    // Kept for the background re-decode. A fingerprint taken after the permit
    // wait can already describe a tethered replacement of this path.
    let lookup_fingerprint = DecodeFingerprint::for_file(source_path, settings);
    let cached = lookup_fingerprint.as_ref().and_then(|fingerprint| {
        state
            .decoded_image_cache
            .lock()
            .unwrap()
            .get(source_path_str, fingerprint)
    });

    let hit = if let Some(hit) = cached {
        hit
    } else {
        // Serialise full-resolution decodes and skip superseded waiters.
        let decode_permit = state
            .decode_permit
            .clone()
            .acquire_owned()
            .await
            .map_err(|e| e.to_string())?;
        if state.load_image_generation.load(Ordering::SeqCst) != my_generation {
            return Err("Load cancelled".to_string());
        }

        let app_handle = app_handle.clone();
        let source_path = source_path.to_path_buf();
        let settings = settings.clone();
        tokio::task::spawn_blocking(move || {
            let _decode_permit = decode_permit;
            let state = app_handle.state::<AppState>();
            get_or_decode_pristine(
                &state,
                &source_path,
                &settings,
                cancel_token,
                PristineCachePolicy::Store,
            )
        })
        .await
        .map_err(|e| e.to_string())??
    };
    Ok((hit, lookup_fingerprint))
}

pub(crate) fn spawn_exact_redecode(
    app_handle: tauri::AppHandle,
    source_path: PathBuf,
    virtual_path: String,
    my_generation: usize,
    settings: AppSettings,
    fingerprint_before: Option<DecodeFingerprint>,
) {
    tauri::async_runtime::spawn(async move {
        let state = app_handle.state::<AppState>();
        if state.load_image_generation.load(Ordering::SeqCst) != my_generation {
            return;
        }
        // Take the decode slot only after the generation check, and drop it
        // before doing any further work if this photo is no longer current.
        // A cold open of the next photo must not wait out this re-decode.
        let Ok(decode_permit) = state.decode_permit.clone().acquire_owned().await else {
            return;
        };
        if state.load_image_generation.load(Ordering::SeqCst) != my_generation {
            return;
        }

        let started = Instant::now();
        let app_for_decode = app_handle.clone();
        let path_for_decode = source_path.clone();
        let settings_for_decode = settings.clone();
        let generation = state.load_image_generation.clone();
        let decoded = tauri::async_runtime::spawn_blocking(move || {
            let _decode_permit = decode_permit;
            let state = app_for_decode.state::<AppState>();
            get_or_decode_pristine(
                &state,
                &path_for_decode,
                &settings_for_decode,
                Some((generation, my_generation)),
                PristineCachePolicy::Store,
            )
        })
        .await;

        let Ok(Ok((image, _, exact))) = decoded else {
            return;
        };
        if !exact || state.load_image_generation.load(Ordering::SeqCst) != my_generation {
            return;
        }
        // Tethering reuses the path. A changed file must not replace the open photo.
        let fingerprint_after = DecodeFingerprint::for_file(&source_path, &settings);
        let decoded_dimensions = image.dimensions();

        let epoch = {
            let mut loaded = state
                .original_image
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if state.load_image_generation.load(Ordering::SeqCst) != my_generation {
                return;
            }
            let Some(current) = loaded.as_mut() else {
                return;
            };
            if current.path != virtual_path
                || !exact_redecode_can_replace(
                    current.image.dimensions(),
                    decoded_dimensions,
                    &fingerprint_before,
                    &fingerprint_after,
                    (
                        current.lateral_ca,
                        crate::adjustments::rapidroom_lateral_ca::applied(
                            &source_path.to_string_lossy(),
                            settings.decode_lateral_ca,
                        ),
                    ),
                )
            {
                return;
            }
            let epoch = state.decoded_source_epoch.fetch_add(1, Ordering::SeqCst) + 1;
            current.image = image;
            current.is_exact = true;
            current.source_epoch = epoch;
            epoch
        };

        for target in PreviewTarget::ALL {
            clear_preview_slot(&state, target);
        }
        *state
            .full_warped_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        crate::render::cache_utils::clear_preview_stage_caches(&state);
        state
            .mask_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        // patch_cache holds AI masks, patch pixels and effect maps. Those are
        // not derived from this buffer, and the frontend will not send them
        // again until the photo changes. Leave them in place.

        if state.load_image_generation.load(Ordering::SeqCst) != my_generation {
            return;
        }

        log::info!(
            "Exact re-decode for '{}' finished in {:?} (source epoch {epoch})",
            virtual_path,
            started.elapsed()
        );
        let _ = app_handle.emit(
            "decoded-source-ready",
            serde_json::json!({ "path": virtual_path, "loadGeneration": my_generation }),
        );
    });
}

/// Whether the photo that the Editor still holds has another file now, here or in Immich, so that it
/// has to be loaded again (#1431).
#[tauri::command]
pub async fn is_open_photo_outdated(
    path: String,
    app_handle: tauri::AppHandle,
) -> Result<bool, String> {
    let open = {
        let state = app_handle.state::<AppState>();
        let image = state
            .original_image
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        image.clone().filter(|image| image.path == path)
    };
    let Some(open) = open.filter(|image| image.file.is_some()) else {
        return Ok(false);
    };
    let source = crate::library::sidecars::parse_virtual_path(&path).0;
    let is_outdated = tauri::async_runtime::spawn_blocking(move || open.is_outdated())
        .await
        .map_err(|e| e.to_string())?;
    Ok(is_outdated || crate::integrations::immich::is_replaced(&source).await)
}

/// The open photo for a file that leaves the app (#1220). A photo that was opened before is shown
/// from the half-precision cache at first; a file shares the full decode that the editor has started
/// by then, or makes it. So the same edit gives the same file, whatever was opened in between.
pub(crate) fn exact_for_file(
    decoded_cache: &Mutex<DecodedImageCache>,
    decode_flights: &DecodeFlights,
    loaded: LoadedImage,
    settings: &AppSettings,
) -> Result<LoadedImage, String> {
    if loaded.is_exact {
        return Ok(loaded);
    }
    let started = Instant::now();
    let source = crate::library::sidecars::parse_virtual_path(&loaded.path).0;
    let (image, _, is_exact) = get_or_decode_pristine_in(
        decoded_cache,
        decode_flights,
        &source,
        settings,
        None,
        PristineCachePolicy::Reuse,
    )?;
    log::info!(
        "Full decode of '{}' for a file took {:?}",
        loaded.path,
        started.elapsed()
    );
    Ok(LoadedImage {
        image,
        is_exact,
        ..loaded
    })
}

/// #672: the open photo's lens TCA is part of its raw decode. When the
/// editor's recipe asks for a different alignment than the loaded pixels
/// carry (TCA or lens switched), decode again before rendering.
pub(crate) fn match_lateral_ca(
    app_handle: &tauri::AppHandle,
    state: &AppState,
    loaded: crate::app::state::LoadedImage,
    adjustments: &Value,
) -> Result<crate::app::state::LoadedImage, String> {
    use crate::adjustments::rapidroom_lateral_ca as lateral_ca;
    if !loaded.is_raw || loaded.source_time.is_some() || loaded.lens_source.is_some() {
        return Ok(loaded);
    }
    let settings = lateral_ca::settings_for(
        &crate::app::settings::load_settings(app_handle.clone()).unwrap_or_default(),
        &loaded.path,
        adjustments,
    );
    let source = crate::library::sidecars::parse_virtual_path(&loaded.path).0;
    let source_str = source.to_string_lossy().into_owned();
    if lateral_ca::applied(&source_str, settings.decode_lateral_ca) == loaded.lateral_ca {
        return Ok(loaded);
    }
    let started = Instant::now();
    let (image, _, is_exact) = get_or_decode_pristine(
        state,
        &source,
        &settings,
        Some((state.load_image_generation.clone(), loaded.generation)),
        PristineCachePolicy::Store,
    )?;
    let current = {
        let mut guard = state
            .original_image
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let Some(current) = guard
            .as_mut()
            .filter(|c| c.generation == loaded.generation && c.path == loaded.path)
        else {
            return Err("Load cancelled".to_string());
        };
        current.image = image;
        current.is_exact = is_exact;
        current.lateral_ca = lateral_ca::applied(&source_str, settings.decode_lateral_ca);
        current.source_epoch = state.decoded_source_epoch.fetch_add(1, Ordering::SeqCst) + 1;
        current.clone()
    };
    *state
        .full_warped_cache
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = None;
    crate::render::cache_utils::clear_preview_stage_caches(state);
    state
        .mask_cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    log::info!(
        "Lateral CA re-decode for '{}' took {:?}",
        loaded.path,
        started.elapsed()
    );
    Ok(current)
}

#[cfg(test)]
mod embedded_preview_tests {
    use super::*;
    use crate::decode::image_loader::{is_embedded_preview, load_base_image_from_bytes};

    fn jpeg(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbImage::from_pixel(w, h, image::Rgb([200, 100, 50]));
        let mut out = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut out)
            .encode_image(&img)
            .unwrap();
        out
    }

    fn png(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbImage::from_pixel(w, h, image::Rgb([50, 100, 200]));
        let mut out = std::io::Cursor::new(Vec::new());
        DynamicImage::ImageRgb8(img)
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    #[test]
    fn standard_images_with_raw_extensions_use_standard_decoder() {
        let settings = crate::app::settings::AppSettings::default();
        for (path, bytes, expected) in [
            ("photo.ARW", jpeg(80, 48), (80, 48)),
            ("photo.NEF", png(72, 40), (72, 40)),
        ] {
            let decoded = load_base_image_from_bytes(&bytes, path, false, &settings, None)
                .unwrap_or_else(|error| panic!("failed to decode {path}: {error}"));
            assert_eq!((decoded.width(), decoded.height()), expected);
        }
    }

    #[test]
    fn read_only_decode_does_not_heal_an_auto_recipe_or_migrate_legacy_exif() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("compare.NEF");
        let sidecar = dir.path().join("compare.NEF.rrdata");
        let legacy = dir.path().join("compare.NEF.rrexif");
        let bytes = jpeg(80, 48);
        let recipe = r#"{ "adjustments": { "lensCorrectionMode": "auto", "cameraLensCorrectionVersion": 1 }, "unknown": { "mustStay": true } }"#;
        let legacy_exif = r#"{ "Make": "Example Camera" }"#;
        std::fs::write(&source, &bytes).unwrap();
        std::fs::write(&sidecar, recipe).unwrap();
        std::fs::write(&legacy, legacy_exif).unwrap();
        let sidecar_mtime = std::fs::metadata(&sidecar).unwrap().modified().unwrap();
        let legacy_mtime = std::fs::metadata(&legacy).unwrap().modified().unwrap();

        let (decoded, _) = load_and_prepare_read_only(
            &bytes,
            source.to_str().unwrap(),
            &serde_json::json!({
                "lensCorrectionMode": "auto",
                "cameraLensCorrectionVersion": 1
            }),
            false,
            &crate::app::settings::AppSettings::default(),
            None,
        )
        .unwrap();

        assert_eq!(decoded.dimensions(), (80, 48));
        assert_eq!(std::fs::read_to_string(&sidecar).unwrap(), recipe);
        assert_eq!(
            std::fs::metadata(&sidecar).unwrap().modified().unwrap(),
            sidecar_mtime
        );
        assert_eq!(std::fs::read_to_string(&legacy).unwrap(), legacy_exif);
        assert_eq!(
            std::fs::metadata(&legacy).unwrap().modified().unwrap(),
            legacy_mtime
        );
    }

    #[test]
    fn reports_when_raw_decode_uses_embedded_preview() {
        let settings = crate::app::settings::AppSettings::default();
        let image = jpeg(64, 32);
        load_base_image_from_bytes(&image, "photo.NEF", false, &settings, None).unwrap();
        assert!(!is_embedded_preview("photo.NEF"));

        let fallback_fixture = tiff(true, 1, &jpeg(64, 32), &jpeg(320, 160));
        load_base_image_from_bytes(&fallback_fixture, "fallback.NEF", false, &settings, None)
            .expect("failed RAW decode should use the embedded preview");
        assert!(is_embedded_preview("fallback.NEF"));
    }

    fn tiff(le: bool, orientation: u16, ifd0_jpeg: &[u8], sub_jpeg: &[u8]) -> Vec<u8> {
        let w16 = |v: u16| if le { v.to_le_bytes() } else { v.to_be_bytes() };
        let w32 = |v: u32| if le { v.to_le_bytes() } else { v.to_be_bytes() };
        let entry = |tag: u16, typ: u16, val: u32| {
            let mut e = Vec::new();
            e.extend_from_slice(&w16(tag));
            e.extend_from_slice(&w16(typ));
            e.extend_from_slice(&w32(1));
            if typ == 3 {
                e.extend_from_slice(&w16(val as u16));
                e.extend_from_slice(&[0, 0]);
            } else {
                e.extend_from_slice(&w32(val));
            }
            e
        };
        let ifd0_off = 8u32;
        let ifd0_len = 2 + 4 * 12 + 4;
        let sub_off = ifd0_off + ifd0_len;
        let sub_len = 2 + 3 * 12 + 4;
        let jpeg0_off = sub_off + sub_len;
        let jpeg1_off = jpeg0_off + ifd0_jpeg.len() as u32;

        let mut f = if le {
            b"II*\0".to_vec()
        } else {
            b"MM\0*".to_vec()
        };
        f.extend_from_slice(&w32(ifd0_off));
        f.extend_from_slice(&w16(4));
        f.extend(entry(274, 3, orientation as u32));
        f.extend(entry(330, 4, sub_off));
        f.extend(entry(513, 4, jpeg0_off));
        f.extend(entry(514, 4, ifd0_jpeg.len() as u32));
        f.extend_from_slice(&w32(0));
        f.extend_from_slice(&w16(3));
        f.extend(entry(259, 3, 6));
        f.extend(entry(273, 4, jpeg1_off));
        f.extend(entry(279, 4, sub_jpeg.len() as u32));
        f.extend_from_slice(&w32(0));
        f.extend_from_slice(ifd0_jpeg);
        f.extend_from_slice(sub_jpeg);
        f
    }

    /// A TIFF with a red JPEG preview, an Exif colour space and maybe a DNGVersion tag.
    fn colour_tagged_tiff(le: bool, colour_space: u16, dng: bool) -> Vec<u8> {
        let w16 = |v: u16| if le { v.to_le_bytes() } else { v.to_be_bytes() };
        let w32 = |v: u32| if le { v.to_le_bytes() } else { v.to_be_bytes() };
        let mut red = Vec::new();
        DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            64,
            32,
            image::Rgb([200, 40, 40]),
        ))
        .write_to(&mut Cursor::new(&mut red), image::ImageFormat::Jpeg)
        .unwrap();
        let entries = 3 + u32::from(dng);
        let exif_off = 8 + 2 + entries * 12 + 4;
        let jpeg_off = exif_off + 2 + 12 + 4;
        let mut f = if le {
            b"II*\0".to_vec()
        } else {
            b"MM\0*".to_vec()
        };
        f.extend(w32(8));
        f.extend(w16(entries as u16));
        let mut long = |tag: u16, val: u32| {
            f.extend(w16(tag));
            f.extend(w16(4));
            f.extend(w32(1));
            f.extend(w32(val));
        };
        long(513, jpeg_off);
        long(514, red.len() as u32);
        long(34665, exif_off);
        if dng {
            long(50706, 0x0104_0000);
        }
        f.extend(w32(0));
        f.extend(w16(1));
        f.extend(w16(0xA001));
        f.extend(w16(3));
        f.extend(w32(1));
        f.extend(w16(colour_space));
        f.extend([0, 0]);
        f.extend(w32(0));
        f.extend(red);
        f
    }

    #[test]
    fn adobe_rgb_previews_are_converted_but_srgb_and_dng_previews_are_not() {
        for le in [true, false] {
            let red = |colour_space, dng| {
                let file = colour_tagged_tiff(le, colour_space, dng);
                let preview = embedded_preview(&file, None).unwrap().to_rgb8();
                assert_eq!(preview.dimensions(), (64, 32));
                preview.get_pixel(8, 8)[0]
            };
            let srgb = red(1, false);
            assert!(red(0xFFFF, false) > srgb + 10, "le={le}");
            assert_eq!(red(0xFFFF, true), srgb, "le={le}");
        }
    }

    fn dims(img: Option<DynamicImage>) -> Option<(u32, u32)> {
        img.map(|i| (i.width(), i.height()))
    }

    #[test]
    fn picks_smallest_preview_meeting_min_dim() {
        for le in [true, false] {
            let f = tiff(le, 1, &jpeg(64, 32), &jpeg(320, 160));
            assert_eq!(
                dims(embedded_preview(&f, Some(50))),
                Some((64, 32)),
                "le={le}"
            );
            assert_eq!(
                dims(embedded_preview(&f, Some(100))),
                Some((320, 160)),
                "le={le}"
            );
            assert_eq!(
                dims(embedded_preview(&f, Some(5000))),
                Some((320, 160)),
                "le={le}"
            );
            assert_eq!(
                dims(embedded_preview(&f, None)),
                Some((320, 160)),
                "le={le}"
            );
        }
    }

    /// File bytes whose tail is unreadable: touching it ends the test process.
    #[cfg(unix)]
    struct GuardedFile {
        ptr: *mut libc::c_void,
        len: usize,
        file_len: usize,
    }

    #[cfg(unix)]
    impl GuardedFile {
        fn new(file: &[u8], readable: usize) -> Self {
            let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as usize;
            let readable = readable.next_multiple_of(page);
            let len = file.len().next_multiple_of(page);
            assert!(readable < len, "nothing to guard");
            unsafe {
                let ptr = libc::mmap(
                    std::ptr::null_mut(),
                    len,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                    -1,
                    0,
                );
                assert_ne!(ptr, libc::MAP_FAILED);
                std::ptr::copy_nonoverlapping(file.as_ptr(), ptr.cast(), file.len());
                let guard = ptr.cast::<u8>().add(readable).cast();
                assert_eq!(libc::mprotect(guard, len - readable, libc::PROT_NONE), 0);
                Self {
                    ptr,
                    len,
                    file_len: file.len(),
                }
            }
        }

        fn bytes(&self) -> &[u8] {
            unsafe { std::slice::from_raw_parts(self.ptr.cast(), self.file_len) }
        }
    }

    #[cfg(unix)]
    impl Drop for GuardedFile {
        fn drop(&mut self) {
            unsafe { libc::munmap(self.ptr, self.len) };
        }
    }

    /// The Lightroom import asks every photo for its size and turn, so on a
    /// network share only the headers may be read.
    #[test]
    fn a_still_on_a_share_gives_its_frame_without_reading_the_pixels() {
        let dir = tempfile::tempdir().unwrap();
        let noise = image::RgbImage::from_fn(1500, 1000, |x, y| {
            let n = x
                .wrapping_mul(2654435761)
                .wrapping_add(y.wrapping_mul(40503))
                >> 7;
            image::Rgb([n as u8, (n >> 8) as u8, (n >> 16) as u8])
        });
        for orientation in 1..=8u8 {
            let mut jpeg = Vec::new();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 100)
                .encode_image(&noise)
                .unwrap();
            let mut app1 = vec![0xFF, 0xE1, 0, 34];
            app1.extend(b"Exif\0\0MM\0\x2A\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0");
            app1.extend([orientation, 0, 0, 0, 0, 0, 0]);
            jpeg.splice(2..2, app1);

            let mut tiff = Cursor::new(Vec::new());
            let mut encoder = tiff::encoder::TiffEncoder::new(&mut tiff).unwrap();
            let mut page = encoder
                .new_image::<tiff::encoder::colortype::RGB8>(1500, 1000)
                .unwrap();
            page.encoder()
                .write_tag(tiff::tags::Tag::Orientation, u16::from(orientation))
                .unwrap();
            page.write_data(noise.as_raw()).unwrap();

            for (name, bytes) in [("a.jpg", jpeg), ("a.tif", tiff.into_inner())] {
                let path = dir.path().join(name);
                std::fs::write(&path, &bytes).unwrap();
                let file = FileRanges::open(&path).unwrap();
                let frame = still_frame_from_headers(&file);
                let turned = orientation >= 5;
                let size = if turned { (1000, 1500) } else { (1500, 1000) };
                assert_eq!(frame, Some((size, u16::from(orientation))), "{name}");
                let whole =
                    crate::decode::image_loader::still_frame(&path, &AppSettings::default());
                assert_eq!(frame, whole, "{name}");
                assert!(bytes.len() as u64 > 6 * FILE_RANGE_CHUNK, "{name}");
                assert!(file.chunks_read() <= 2, "{name}: {}", file.chunks_read());
            }
        }
        // Not clean, or another format: the caller reads the whole file.
        assert_eq!(
            still_frame_from_headers(&b"\xFF\xD8\xFF\xE1\0\x02garbage"[..]),
            None
        );
        assert_eq!(still_frame_from_headers(&b"\x89PNG\r\n\x1A\n"[..]), None);
    }

    /// Raw files store a full-size JPEG and a lossless raw strip after the
    /// preview (A7C II: 2.6 MB and 37 MB). Picking the preview must read only
    /// their headers; copying them pulled the whole raw over a network share.
    #[test]
    #[cfg(unix)]
    fn picking_a_preview_reads_only_the_headers_of_other_candidates() {
        const LOSSLESS_STRIP_HEADER: [u8; 25] = [
            0xFF, 0xD8, 0xFF, 0xC3, 0x00, 0x0B, 0x08, 0x00, 0x10, 0x00, 0x10, 0x01, 0x01, 0x11,
            0x00, 0xFF, 0xDA, 0x00, 0x08, 0x01, 0x01, 0x00, 0x00, 0x3F, 0x00,
        ];
        let tail = vec![0x5A; 256 * 1024];
        for head in [jpeg(640, 320), LOSSLESS_STRIP_HEADER.to_vec()] {
            let candidate = [head.as_slice(), &tail].concat();
            let file = tiff(true, 1, &jpeg(320, 160), &candidate);
            let guarded = GuardedFile::new(&file, file.len() - tail.len());
            assert_eq!(
                dims(embedded_preview(guarded.bytes(), Some(100))),
                Some((320, 160))
            );
        }
    }

    fn pixels(img: Option<DynamicImage>) -> Option<(u32, u32, Vec<u8>)> {
        img.map(|i| (i.width(), i.height(), i.into_bytes()))
    }

    /// A file read in chunks gives exactly the preview the mapped bytes give,
    /// including a preview that crosses a chunk boundary.
    #[test]
    fn ranges_read_from_the_file_give_the_mapped_preview() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("photo.ARW");
        let small = jpeg(64, 32);
        let pad = FILE_RANGE_CHUNK as usize - 100 - 104 - small.len();
        let small = [small, vec![0; pad]].concat();
        for le in [true, false] {
            for orientation in [1, 6] {
                let bytes = tiff(le, orientation, &small, &jpeg(320, 160));
                std::fs::write(&path, &bytes).unwrap();
                let file = FileRanges::open(&path).unwrap();
                for min_dim in [Some(50), Some(100), None] {
                    let read = embedded_preview_from_file(&file, &path, min_dim);
                    assert!(read.is_some());
                    assert_eq!(
                        pixels(read),
                        pixels(embedded_preview(&bytes, min_dim)),
                        "le={le} orientation={orientation} min_dim={min_dim:?}"
                    );
                }
            }
        }
    }

    /// A share that drops or another client truncating the file makes the
    /// reads fail. A mapped file would kill the app with SIGBUS here.
    #[test]
    fn a_file_cut_short_after_opening_gives_no_preview() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("photo.ARW");
        std::fs::write(&path, tiff(true, 1, &jpeg(64, 32), &jpeg(320, 160))).unwrap();
        let file = FileRanges::open(&path).unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(16)
            .unwrap();
        assert!(embedded_preview_from_file(&file, &path, Some(100)).is_none());
    }

    #[test]
    fn applies_ifd0_orientation_in_both_endians() {
        for le in [true, false] {
            for (orientation, expected) in [
                (1, (320, 160)),
                (3, (320, 160)),
                (6, (160, 320)),
                (8, (160, 320)),
            ] {
                let f = tiff(le, orientation, &jpeg(64, 32), &jpeg(320, 160));
                assert_eq!(
                    dims(embedded_preview(&f, None)),
                    Some(expected),
                    "le={le} orientation={orientation}"
                );
            }
        }
    }

    #[test]
    fn skips_candidates_that_are_not_jpegs() {
        let f = tiff(true, 1, &jpeg(64, 32), &[0x42; 4000]);
        assert_eq!(dims(embedded_preview(&f, Some(100))), Some((64, 32)));
    }

    #[test]
    fn truncated_jpeg_still_decodes_leniently() {
        let large = jpeg(320, 160);
        let f = tiff(true, 1, &jpeg(64, 32), &large[..large.len() / 3]);
        assert_eq!(dims(embedded_preview(&f, Some(100))), Some((320, 160)));
    }

    #[test]
    fn malformed_tiffs_do_not_panic() {
        let good = tiff(true, 6, &jpeg(64, 32), &jpeg(320, 160));
        let mut self_loop = good.clone();
        let next_ptr = 8 + 2 + 4 * 12;
        self_loop[next_ptr..next_ptr + 4].copy_from_slice(&8u32.to_le_bytes());
        self_loop[8 + 2 + 12 + 8..8 + 2 + 12 + 12].copy_from_slice(&8u32.to_le_bytes());
        let mut huge_count = good.clone();
        huge_count[8..10].copy_from_slice(&u16::MAX.to_le_bytes());
        let mut bad_ifd = good.clone();
        bad_ifd[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        let mut bad_strip = good.clone();
        bad_strip[8 + 2 + 2 * 12 + 8..8 + 2 + 2 * 12 + 12]
            .copy_from_slice(&(u32::MAX - 4).to_le_bytes());

        let cases: Vec<(&str, Vec<u8>)> = vec![
            ("empty", vec![]),
            ("magic only", b"II*\0".to_vec()),
            ("ifd past eof", bad_ifd),
            ("ifd loops", self_loop),
            ("entry count past eof", huge_count),
            ("jpeg offset past eof", bad_strip),
            ("truncated", good[..good.len() / 2].to_vec()),
            ("not a raw", b"this is not an image at all".to_vec()),
            ("plain jpeg", jpeg(64, 32)),
        ];
        for (name, case) in cases {
            let result = panic::catch_unwind(|| embedded_preview(&case, Some(100)));
            assert!(result.is_ok(), "{name} panicked");
        }
    }

    #[test]
    fn exact_redecode_requires_matching_dimensions_and_fingerprint() {
        assert!(exact_redecode_can_replace(
            (8, 8),
            (8, 8),
            &None,
            &None,
            (None, None)
        ));
        assert!(!exact_redecode_can_replace(
            (8, 8),
            (7, 8),
            &None,
            &None,
            (None, None)
        ));

        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("same-name.ARW");
        let second = dir.path().join("other-name.ARW");
        std::fs::write(&first, [1u8, 2, 3, 4]).unwrap();
        std::fs::write(&second, [1u8, 2, 3, 4, 5]).unwrap();
        let settings = AppSettings::default();
        let before = DecodeFingerprint::for_file(&first, &settings);
        let after = DecodeFingerprint::for_file(&second, &settings);
        assert!(before.is_some());
        assert_ne!(before, after);
        assert!(exact_redecode_can_replace(
            (4, 4),
            (4, 4),
            &before,
            &before,
            (None, None)
        ));
        assert!(!exact_redecode_can_replace(
            (4, 4),
            (4, 4),
            &before,
            &after,
            (None, None)
        ));
        assert!(!exact_redecode_can_replace(
            (4, 4),
            (5, 4),
            &before,
            &before,
            (None, None)
        ));
        assert!(!exact_redecode_can_replace(
            (4, 4),
            (4, 4),
            &before,
            &None,
            (None, None)
        ));

        // #672: a load-time re-decode must not overwrite a newer lateral-CA re-decode.
        let ca = Some(LateralCa::from_lensfun(
            &[1.0003, 0.9998, 0.0, 0.0, 0.0, 0.0],
            1.0,
            1.0,
        ));
        assert!(exact_redecode_can_replace(
            (4, 4),
            (4, 4),
            &before,
            &before,
            (ca, ca)
        ));
        assert!(!exact_redecode_can_replace(
            (4, 4),
            (4, 4),
            &before,
            &before,
            (ca, None)
        ));
        assert!(!exact_redecode_can_replace(
            (4, 4),
            (4, 4),
            &before,
            &before,
            (None, ca)
        ));
    }

    #[test]
    fn a_flight_follower_with_a_different_fingerprint_does_not_keep_the_buffer() {
        let dir = tempfile::tempdir().unwrap();
        let leader_file = dir.path().join("leader.bin");
        let follower_file = dir.path().join("follower.bin");
        std::fs::write(&leader_file, [1u8, 2, 3]).unwrap();
        std::fs::write(&follower_file, [1u8, 2, 3, 4]).unwrap();
        let settings = AppSettings::default();
        let leader_fp = DecodeFingerprint::for_file(&leader_file, &settings);
        let follower_fp = DecodeFingerprint::for_file(&follower_file, &settings);
        assert_ne!(leader_fp, follower_fp);

        let image = std::sync::Arc::new(image::DynamicImage::ImageRgb8(image::RgbImage::new(1, 1)));
        let shared = SharedDecode {
            image: std::sync::Arc::clone(&image),
            exif: std::collections::HashMap::new(),
            fingerprint: leader_fp.clone(),
        };
        let mut cache = crate::render::cache_utils::DecodedImageCache::new(5);
        assert!(
            super::shared_decode_for_fingerprint(
                &shared,
                &follower_fp,
                super::PristineCachePolicy::Store,
                &mut cache,
                "photo.ARW",
            )
            .is_none()
        );
        for fp in [leader_fp.as_ref().unwrap(), follower_fp.as_ref().unwrap()] {
            assert!(cache.peek_exact("photo.ARW", fp).is_none());
        }

        let same = super::shared_decode_for_fingerprint(
            &shared,
            &leader_fp,
            super::PristineCachePolicy::Store,
            &mut cache,
            "photo.ARW",
        )
        .expect("matching fingerprint");
        assert!(std::sync::Arc::ptr_eq(&same.0, &image));
        assert!(std::sync::Arc::ptr_eq(
            &cache
                .peek_exact("photo.ARW", leader_fp.as_ref().unwrap())
                .unwrap()
                .0,
            &image
        ));

        let mut empty = crate::render::cache_utils::DecodedImageCache::new(5);
        let missing = SharedDecode {
            fingerprint: None,
            ..shared
        };
        let hit = super::shared_decode_for_fingerprint(
            &missing,
            &None,
            super::PristineCachePolicy::Store,
            &mut empty,
            "photo.ARW",
        )
        .expect("two missing fingerprints match");
        assert!(std::sync::Arc::ptr_eq(&hit.0, &image));
        assert!(
            empty
                .peek_exact("photo.ARW", leader_fp.as_ref().unwrap())
                .is_none()
        );
    }
}

#[cfg(test)]
#[path = "rapidroom_tiff_profile_tests.rs"]
mod tiff_profile_tests;

#[cfg(test)]
#[path = "rapidroom_exact_for_file_tests.rs"]
mod exact_for_file_tests;
