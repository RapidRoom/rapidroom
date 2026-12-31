//! The EXIF of a TIFF whose fields lie too far into the file to parse a prefix of it, such as
//! a layered Photoshop TIFF: only the directories and small fields are read. The EXIF parser
//! wants one buffer that holds every value, which for these files was the whole file, and it
//! copied the layers (often over a gigabyte) once more as the value of their field.

use crate::decode::rapidroom_image_loader::RawBytes;
use std::collections::HashSet;

/// A longer value keeps this much of its start and of its end. The metadata texts show 200
/// characters of each (`truncate_large_exif`), so they come out the same.
const KEPT_END: u64 = 32 << 10;
const MAX_HEADER: usize = 16 << 20;
/// An export leaves a value of over 1 MB out. Of a longer one than this, enough stays for that,
/// even when the export's parser halves it because it expects shorter numbers.
const KEPT_FOR_EXPORT: u64 = (2 << 20) + 8;
/// The parser gives up on a file with more directories than this.
const MAX_CHAINED_IFDS: usize = 8;

const EXIF_IFD: u16 = 0x8769;
const GPS_IFD: u16 = 0x8825;
const INTEROP_IFD: u16 = 0xa005;
/// Where the pixels and the thumbnail lie and how long they are, and Photoshop's layers. An
/// export takes none of them (`is_structural_tag`).
const EMPTY_FOR_EXPORT: [u16; 5] = [0x0111, 0x0117, 0x0201, 0x0202, 0x935c];
const TEXT: u16 = 2;
/// The export looks for private keywords in the whole of these.
const KEYWORD_FIELDS: [u16; 3] = [0x83bb, 0x8649, 0x9c9e];

#[derive(Clone, Copy, PartialEq)]
enum Purpose {
    /// The metadata panel and the filters.
    Texts,
    /// The export, which copies the values as they are. Its parser also reads the pixels.
    Export,
}

impl Purpose {
    /// How many bytes stay of the start and of the end of a value.
    fn kept(self, tag: u16, kind: u16, len: u64) -> (u64, u64) {
        match self {
            Purpose::Texts if len > 2 * KEPT_END => (KEPT_END, KEPT_END),
            Purpose::Export
                if len > KEPT_FOR_EXPORT && kind != TEXT && !KEYWORD_FIELDS.contains(&tag) =>
            {
                (KEPT_FOR_EXPORT, 0)
            }
            _ => (len, 0),
        }
    }
}

fn unit_len(kind: u16) -> u64 {
    match kind {
        1 | 2 | 6 | 7 => 1,
        3 | 8 => 2,
        4 | 9 | 11 => 4,
        5 | 10 | 12 => 8,
        _ => 0,
    }
}

struct Header<'a, B: ?Sized> {
    source: &'a B,
    purpose: Purpose,
    little: bool,
    out: Vec<u8>,
    seen: HashSet<u32>,
    /// Where the last byte the parser needs lies in the file.
    end: u64,
}

impl<B: RawBytes + ?Sized> Header<'_, B> {
    fn u16_at(&self, bytes: &[u8], at: usize) -> Option<u16> {
        let bytes = bytes.get(at..at + 2)?.try_into().ok()?;
        Some(if self.little {
            u16::from_le_bytes(bytes)
        } else {
            u16::from_be_bytes(bytes)
        })
    }

    fn u32_at(&self, bytes: &[u8], at: usize) -> Option<u32> {
        let bytes = bytes.get(at..at + 4)?.try_into().ok()?;
        Some(if self.little {
            u32::from_le_bytes(bytes)
        } else {
            u32::from_be_bytes(bytes)
        })
    }

    fn put_u32(&mut self, at: usize, value: u32) {
        let bytes = if self.little {
            value.to_le_bytes()
        } else {
            value.to_be_bytes()
        };
        self.out[at..at + 4].copy_from_slice(&bytes);
    }

    fn append(&mut self, offset: u64, len: u64) -> Option<()> {
        let bytes = self.source.range(offset, len)?;
        self.out.extend_from_slice(&bytes);
        (self.out.len() <= MAX_HEADER).then_some(())
    }

    /// Copies the directory at `offset` with its values and returns where the copy is and
    /// the offset of the next directory in the file.
    fn copy_ifd(&mut self, offset: u32, pointers: &[u16]) -> Option<(u32, u32)> {
        if !self.seen.insert(offset) {
            return None;
        }
        let count = self.u16_at(&self.source.range(offset.into(), 2)?, 0)?;
        let len = 2 + u64::from(count) * 12 + 4;
        let start = self.out.len();
        self.append(offset.into(), len)?;
        self.end = self.end.max(u64::from(offset) + len);

        for entry in (start + 2..).step_by(12).take(count.into()) {
            let tag = self.u16_at(&self.out, entry)?;
            let kind = self.u16_at(&self.out, entry + 2)?;
            let items = u64::from(self.u32_at(&self.out, entry + 4)?);
            let value = self.u32_at(&self.out, entry + 8)?;
            if pointers.contains(&tag) {
                if kind != 4 || items != 1 {
                    return None;
                }
                let inner: &[u16] = if tag == EXIF_IFD { &[INTEROP_IFD] } else { &[] };
                let (copy, next) = self.copy_ifd(value, inner)?;
                if next != 0 {
                    return None;
                }
                self.put_u32(entry + 8, copy);
                continue;
            }
            if self.purpose == Purpose::Export && EMPTY_FOR_EXPORT.contains(&tag) {
                self.put_u32(entry + 4, 0);
                continue;
            }
            let unit = unit_len(kind);
            let len = items * unit;
            if len <= 4 {
                continue;
            }
            let value = u64::from(value);
            let end = value + len;
            if end > self.source.len() {
                return None;
            }
            self.end = self.end.max(end);
            let copy = u32::try_from(self.out.len()).ok()?;
            let (first, last) = self.purpose.kept(tag, kind, len);
            self.append(value, first)?;
            if last > 0 {
                self.append(end - last, last)?;
            }
            self.put_u32(entry + 4, u32::try_from((first + last) / unit).ok()?);
            self.put_u32(entry + 8, copy);
        }

        let next_at = start + 2 + usize::from(count) * 12;
        let next = self.u32_at(&self.out, next_at)?;
        self.put_u32(next_at, 0);
        Some((u32::try_from(start).ok()?, next))
    }
}

/// A small TIFF with the same fields as `source`, and where in `source` the last of them
/// ends. `None` for a TIFF the EXIF parser rejects as a whole.
pub(super) fn copy_header<B: RawBytes + ?Sized>(source: &B) -> Option<(Vec<u8>, u64)> {
    copy_for(Purpose::Texts, source)
}

/// A small TIFF from which an export takes the same metadata as from `source`. `None` when that
/// takes the whole file.
pub(super) fn copy_for_export<B: RawBytes + ?Sized>(source: &B) -> Option<Vec<u8>> {
    copy_for(Purpose::Export, source).map(|(header, _)| header)
}

fn copy_for<B: RawBytes + ?Sized>(purpose: Purpose, source: &B) -> Option<(Vec<u8>, u64)> {
    let head = source.range(0, 8)?.into_owned();
    let mut header = Header {
        source,
        purpose,
        little: head.starts_with(b"II"),
        out: head,
        seen: HashSet::new(),
        end: 8,
    };
    let mut link = 4;
    let mut next = header.u32_at(&header.out, link)?;
    let mut chained = 0;
    while next != 0 {
        if chained == MAX_CHAINED_IFDS {
            return None;
        }
        chained += 1;
        let (copy, following) = header.copy_ifd(next, &[EXIF_IFD, GPS_IFD])?;
        header.put_u32(link, copy);
        let count = header.u16_at(&header.out, copy as usize)?;
        link = copy as usize + 2 + usize::from(count) * 12;
        next = following;
    }
    Some((header.out, header.end))
}
