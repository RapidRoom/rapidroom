//! Sony maker-note focus distance, matching exiftool's `FocusDistance2`.
//!
//! The metres are shown in the metadata panel. They are not written to
//! `SubjectDistance`, which lens correction already reads.

/// Exiftool `Decipher` for tags 0x2010 and 0x94xx: byte `b` becomes `(b³ mod 249)`,
/// and bytes 249–255 stay put. Built the same way as `Sony.pm`'s translation table.
use crate::decode::rapidroom_image_loader::RawBytes;

const DECIPHER: [u8; 256] = decipher_table();

const fn decipher_table() -> [u8; 256] {
    let mut table = [0u8; 256];
    let mut unchanged = 249u16;
    while unchanged < 256 {
        table[unchanged as usize] = unchanged as u8;
        unchanged += 1;
    }
    let mut plain = 0u32;
    while plain < 249 {
        let enciphered = (plain * plain * plain) % 249;
        table[enciphered as usize] = plain as u8;
        plain += 1;
    }
    table
}

/// Printed focus distance for a Sony raw, or nothing when exiftool would omit it.
pub(crate) fn focus_distance<B: RawBytes + ?Sized>(file_bytes: &B) -> Option<String> {
    let tiff = Tiff::open(file_bytes)?;
    let ifd0 = tiff
        .u32(4)
        .and_then(|offset| usize::try_from(offset).ok())?;
    let make = ascii_tag(&tiff, ifd0, 0x010F)?;
    if !make.eq_ignore_ascii_case("SONY") {
        return None;
    }
    let model = ascii_tag(&tiff, ifd0, 0x0110).unwrap_or_default();
    // Tag9402's FocusPosition2 byte. SLT, Hasselblad HV and ILCA use another
    // block; DSC and Stellar do not keep the distance at this offset.
    if model.starts_with("SLT-")
        || model.starts_with("HV")
        || model.starts_with("ILCA-")
        || model.starts_with("DSC-")
        || model.starts_with("Stellar")
    {
        return None;
    }

    let exif_ifd = long_tag(&tiff, ifd0, 0x8769)?;
    let focal = short_tag(&tiff, exif_ifd, 0xA405)?;
    if focal == 0 {
        return None;
    }
    let maker = tag_bytes(&tiff, exif_ifd, 0x927C)?;
    let maker_ifd = if maker_note_has_header(file_bytes, maker.0) {
        maker.0.checked_add(12)?
    } else {
        maker.0
    };

    let mut passes = 1u8;
    let mut focus_byte = None;
    for_entries(&tiff, maker_ifd, |tag, kind, count, value_at| {
        if tag == 0x9400
            && let Some((offset, _)) = located(&tiff, kind, count, value_at)
            && let Some(first) = byte_at(file_bytes, offset)
            && matches!(first, 0x5E | 0xE7 | 0x04)
        {
            // Exiftool sets DoubleCipher when Tag9400's first byte is already
            // one of these enciphered markers, then deciphers the block twice.
            passes = 2;
        }
        if tag == 0x9402
            && count > 0x2D
            && let Some((offset, size)) = located(&tiff, kind, count, value_at)
            && size > 0x2D
            && let Some(first) = byte_at(file_bytes, offset)
            && first != 0x05
            && first != 0xFF
            && let Some(byte) = byte_at(file_bytes, offset + 0x2D)
        {
            focus_byte = Some(byte);
        }
        false
    })?;

    let mut position = focus_byte?;
    for _ in 0..passes {
        position = DECIPHER[usize::from(position)];
    }
    if position == 0 {
        return None;
    }
    if position == 255 {
        return Some("inf".to_string());
    }

    let metres = (f64::exp2(f64::from(position) / 16.0 - 5.0) + 1.0) * f64::from(focal) / 1000.0;
    Some(format!("{} m", format_sig4(metres)))
}

/// Four significant digits, trimmed like printf `%.4g`: no trailing zeros, a
/// decimal point only when a fraction remains, and scientific form when the
/// exponent is below -4 or at least 4. Ties round to even. Infinity is not
/// formatted here; the caller returns the exiftool string `inf`.
fn format_sig4(value: f64) -> String {
    let abs = value.abs();
    if abs == 0.0 {
        return "0".to_string();
    }
    // Enough extra digits that a value just above a 4-digit midpoint is not
    // collapsed into a tie before we round. Checked against printf `%.4g`.
    let rendered = format!("{abs:.32e}");
    let Some((mantissa, exponent)) = rendered.split_once('e') else {
        return "0".to_string();
    };
    let Ok(mut exp) = exponent.parse::<i32>() else {
        return "0".to_string();
    };
    let mut digits = [0u8; 40];
    let mut count = 0usize;
    for byte in mantissa.bytes() {
        if byte != b'.' && count < digits.len() {
            digits[count] = byte;
            count += 1;
        }
    }
    if count < 5 {
        return "0".to_string();
    }
    let tie_digit_is_odd = (digits[3] - b'0') % 2 == 1;
    let further_digits = digits[5..count].iter().any(|byte| *byte != b'0');
    let round_up = digits[4] > b'5' || (digits[4] == b'5' && (further_digits || tie_digit_is_odd));
    if round_up {
        let mut index = 4usize;
        loop {
            if index == 0 {
                digits[0] = b'1';
                digits[1] = b'0';
                digits[2] = b'0';
                digits[3] = b'0';
                exp += 1;
                break;
            }
            index -= 1;
            if digits[index] < b'9' {
                digits[index] += 1;
                break;
            }
            digits[index] = b'0';
        }
    }
    let body = if !(-4..4).contains(&exp) {
        scientific(&digits[..4], exp)
    } else {
        fixed(&digits[..4], exp)
    };
    if value.is_sign_negative() {
        format!("-{body}")
    } else {
        body
    }
}

fn fixed(digits: &[u8], exp: i32) -> String {
    if exp >= 0 {
        let int_len = (exp as usize) + 1;
        let mut out = String::from_utf8_lossy(&digits[..int_len]).into_owned();
        let end = digits[int_len..]
            .iter()
            .rposition(|byte| *byte != b'0')
            .map(|index| index + 1)
            .unwrap_or(0);
        if end > 0 {
            out.push('.');
            out.push_str(&String::from_utf8_lossy(&digits[int_len..int_len + end]));
        }
        out
    } else {
        let zeros = (-exp - 1) as usize;
        let end = digits
            .iter()
            .rposition(|byte| *byte != b'0')
            .map(|index| index + 1)
            .unwrap_or(0);
        let mut out = String::from("0.");
        out.extend(std::iter::repeat_n('0', zeros));
        out.push_str(&String::from_utf8_lossy(&digits[..end]));
        out
    }
}

fn scientific(digits: &[u8], exp: i32) -> String {
    let end = digits
        .iter()
        .rposition(|byte| *byte != b'0')
        .map(|index| index + 1)
        .unwrap_or(1);
    let mut out = String::new();
    out.push(digits[0] as char);
    if end > 1 {
        out.push('.');
        out.push_str(&String::from_utf8_lossy(&digits[1..end]));
    }
    out.push('e');
    out.push(if exp >= 0 { '+' } else { '-' });
    out.push_str(&format!("{:02}", exp.abs()));
    out
}

fn byte_at<B: RawBytes + ?Sized>(bytes: &B, at: usize) -> Option<u8> {
    bytes.range(at as u64, 1)?.first().copied()
}

pub(super) fn maker_note_has_header<B: RawBytes + ?Sized>(bytes: &B, offset: usize) -> bool {
    let Some(head) = bytes.range(offset as u64, 12) else {
        return false;
    };
    head.starts_with(b"SONY DSC \0")
        || head.starts_with(b"SONY CAM \0")
        || head.starts_with(b"SONY MOBILE\0")
        || head.starts_with(b"\0\0SONY PIC\0")
        || head.starts_with(b"VHAB     \0")
}

pub(super) struct Tiff<'a, B: ?Sized = [u8]> {
    pub(super) data: &'a B,
    little: bool,
}

impl<'a, B: RawBytes + ?Sized> Tiff<'a, B> {
    pub(super) fn open(data: &'a B) -> Option<Self> {
        let little = match &*data.range(0, 2)? {
            b"II" => true,
            b"MM" => false,
            _ => return None,
        };
        let tiff = Self { data, little };
        if tiff.u16(2)? != 42 {
            return None;
        }
        Some(tiff)
    }

    pub(super) fn u16(&self, at: usize) -> Option<u16> {
        let bytes: [u8; 2] = (*self.data.range(at as u64, 2)?).try_into().ok()?;
        Some(if self.little {
            u16::from_le_bytes(bytes)
        } else {
            u16::from_be_bytes(bytes)
        })
    }

    pub(super) fn u16_from(&self, bytes: [u8; 2]) -> u16 {
        if self.little {
            u16::from_le_bytes(bytes)
        } else {
            u16::from_be_bytes(bytes)
        }
    }

    pub(super) fn u32(&self, at: usize) -> Option<u32> {
        let bytes: [u8; 4] = (*self.data.range(at as u64, 4)?).try_into().ok()?;
        Some(if self.little {
            u32::from_le_bytes(bytes)
        } else {
            u32::from_be_bytes(bytes)
        })
    }
}

pub(super) fn for_entries<B: RawBytes + ?Sized>(
    tiff: &Tiff<'_, B>,
    ifd: usize,
    mut visit: impl FnMut(u16, u16, u32, usize) -> bool,
) -> Option<()> {
    let count = usize::from(tiff.u16(ifd)?);
    if count > 512 {
        return None;
    }
    let entries_end = ifd.checked_add(2)?.checked_add(count.checked_mul(12)?)?;
    if entries_end as u64 > tiff.data.len() {
        return None;
    }
    for index in 0..count {
        let at = ifd + 2 + index * 12;
        if visit(tiff.u16(at)?, tiff.u16(at + 2)?, tiff.u32(at + 4)?, at + 8) {
            break;
        }
    }
    Some(())
}

pub(super) fn located<B: RawBytes + ?Sized>(
    tiff: &Tiff<'_, B>,
    kind: u16,
    count: u32,
    value_at: usize,
) -> Option<(usize, usize)> {
    let unit = match kind {
        1 | 2 | 6 | 7 => 1,
        3 | 8 => 2,
        4 | 9 => 4,
        5 | 10 => 8,
        _ => return None,
    };
    let size = usize::try_from(count).ok()?.checked_mul(unit)?;
    if size <= 4 {
        return Some((value_at, size));
    }
    let offset = usize::try_from(tiff.u32(value_at)?).ok()?;
    if offset.checked_add(size)? as u64 > tiff.data.len() {
        return None;
    }
    Some((offset, size))
}

pub(super) fn ascii_tag<B: RawBytes + ?Sized>(
    tiff: &Tiff<'_, B>,
    ifd: usize,
    wanted: u16,
) -> Option<String> {
    let mut found = None;
    for_entries(tiff, ifd, |tag, kind, count, value_at| {
        if tag != wanted || kind != 2 {
            return false;
        }
        let Some((offset, size)) = located(tiff, kind, count, value_at) else {
            return false;
        };
        let size = size.min(64);
        let Some(bytes) = tiff.data.range(offset as u64, size as u64) else {
            return false;
        };
        let end = bytes
            .iter()
            .position(|byte| *byte == 0)
            .unwrap_or(bytes.len());
        found = Some(String::from_utf8_lossy(&bytes[..end]).trim().to_string());
        true
    })?;
    found.filter(|text| !text.is_empty())
}

pub(super) fn long_tag<B: RawBytes + ?Sized>(
    tiff: &Tiff<'_, B>,
    ifd: usize,
    wanted: u16,
) -> Option<usize> {
    let mut found = None;
    for_entries(tiff, ifd, |tag, kind, count, value_at| {
        if tag == wanted && kind == 4 && count >= 1 {
            found = tiff
                .u32(value_at)
                .and_then(|offset| usize::try_from(offset).ok());
            return true;
        }
        false
    })?;
    found
}

pub(super) fn short_tag<B: RawBytes + ?Sized>(
    tiff: &Tiff<'_, B>,
    ifd: usize,
    wanted: u16,
) -> Option<u16> {
    let mut found = None;
    for_entries(tiff, ifd, |tag, kind, count, value_at| {
        if tag == wanted && kind == 3 && count >= 1 {
            found = tiff.u16(value_at);
            return true;
        }
        false
    })?;
    found
}

pub(super) fn tag_bytes<B: RawBytes + ?Sized>(
    tiff: &Tiff<'_, B>,
    ifd: usize,
    wanted: u16,
) -> Option<(usize, usize)> {
    let mut found = None;
    for_entries(tiff, ifd, |tag, kind, count, value_at| {
        if tag == wanted {
            found = located(tiff, kind, count, value_at);
            return true;
        }
        false
    })?;
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Minimal ARW-shaped TIFF. The focus byte is the enciphered Tag9402
    /// offset 0x2d taken from a real ILCE file, not a value made up to fit the formula.
    fn sample(model: &str, focal: u16, focus_byte: u8) -> Vec<u8> {
        let make = b"SONY\0";
        let mut model_bytes = model.as_bytes().to_vec();
        model_bytes.push(0);
        let mut blob = vec![0x39u8; 0x2E];
        blob[0x2D] = focus_byte;

        let mut data = Vec::new();
        data.extend_from_slice(b"II*\0");
        data.extend_from_slice(&8u32.to_le_bytes());

        data.extend_from_slice(&3u16.to_le_bytes());
        let make_entry = data.len();
        data.extend_from_slice(&[0u8; 12]);
        let model_entry = data.len();
        data.extend_from_slice(&[0u8; 12]);
        let exif_entry = data.len();
        data.extend_from_slice(&[0u8; 12]);
        data.extend_from_slice(&0u32.to_le_bytes());

        let make_at = data.len();
        data.extend_from_slice(make);
        let model_at = data.len();
        data.extend_from_slice(&model_bytes);

        let exif_at = data.len();
        data.extend_from_slice(&2u16.to_le_bytes());
        let focal_entry = data.len();
        data.extend_from_slice(&[0u8; 12]);
        let maker_entry = data.len();
        data.extend_from_slice(&[0u8; 12]);
        data.extend_from_slice(&0u32.to_le_bytes());

        let maker_at = data.len();
        data.extend_from_slice(&1u16.to_le_bytes());
        let tag_entry = data.len();
        data.extend_from_slice(&[0u8; 12]);
        data.extend_from_slice(&0u32.to_le_bytes());
        let blob_at = data.len();
        data.extend_from_slice(&blob);

        let put = |data: &mut [u8], at: usize, tag: u16, kind: u16, count: u32, value: u32| {
            data[at..at + 2].copy_from_slice(&tag.to_le_bytes());
            data[at + 2..at + 4].copy_from_slice(&kind.to_le_bytes());
            data[at + 4..at + 8].copy_from_slice(&count.to_le_bytes());
            data[at + 8..at + 12].copy_from_slice(&value.to_le_bytes());
        };
        put(
            &mut data,
            make_entry,
            0x010F,
            2,
            make.len() as u32,
            make_at as u32,
        );
        put(
            &mut data,
            model_entry,
            0x0110,
            2,
            model_bytes.len() as u32,
            model_at as u32,
        );
        put(&mut data, exif_entry, 0x8769, 4, 1, exif_at as u32);
        put(&mut data, focal_entry, 0xA405, 3, 1, u32::from(focal));
        put(&mut data, maker_entry, 0x927C, 7, 18, maker_at as u32);
        put(
            &mut data,
            tag_entry,
            0x9402,
            7,
            blob.len() as u32,
            blob_at as u32,
        );
        data
    }

    /// Header readers on a network share read the file in chunks. They must
    /// see what the mapped bytes show, and a file cut short after opening
    /// (a dropped share, another client truncating it) must give nothing
    /// rather than the SIGBUS a mapping raises.
    #[test]
    fn chunked_header_reads_match_the_bytes_and_survive_truncation() {
        use crate::decode::rapidroom_image_loader::{FileRanges, RawFile};
        use crate::metadata::exif_processing::{
            read_exif_data_in, read_exif_in, read_raw_metadata_in, sony_correction_metadata_in,
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("photo.ARW");
        let bytes = sample("ILCE-7CM2", 24, 0x09);
        std::fs::write(&path, &bytes).unwrap();
        let file = RawFile::Ranges(FileRanges::open(&path).unwrap());
        let source = path.to_str().unwrap();

        assert_eq!(focus_distance(&file).as_deref(), Some("5.19 m"));
        assert_eq!(focus_distance(&file), focus_distance(&*bytes));
        assert_eq!(
            sony_correction_metadata_in(&file),
            sony_correction_metadata_in(&*bytes)
        );
        let exif = read_exif_data_in(source, &file);
        assert_eq!(
            exif.get("FocusDistance").map(String::as_str),
            Some("5.19 m")
        );
        assert_eq!(exif, read_exif_data_in(source, &*bytes));
        assert_eq!(
            read_exif_in(&file).map(|e| e.fields().count()),
            read_exif_in(&*bytes).map(|e| e.fields().count())
        );

        let file = RawFile::Ranges(FileRanges::open(&path).unwrap());
        truncate(&path, 16);
        assert_eq!(focus_distance(&file), None);
        assert!(sony_correction_metadata_in(&file).is_empty());
        assert!(read_exif_in(&file).is_none());
        assert!(read_raw_metadata_in(&file).is_none());
        assert!(read_exif_data_in(source, &file).is_empty());
    }

    fn truncate(path: &std::path::Path, len: u64) {
        std::fs::OpenOptions::new()
            .write(true)
            .open(path)
            .unwrap()
            .set_len(len)
            .unwrap();
    }

    /// The share dropped after the first chunk: the first chunk alone holds
    /// enough EXIF for a map, but caching that would keep it short for good.
    #[test]
    fn a_read_that_fails_part_way_gives_no_exif_rather_than_a_partial_map() {
        use crate::decode::rapidroom_image_loader::{FileRanges, RawBytes, RawFile};
        use crate::metadata::exif_processing::read_exif_data_in;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("photo.ARW");
        let mut bytes = sample("ILCE-7CM2", 24, 0x09);
        bytes.resize(600 << 10, 0);
        std::fs::write(&path, &bytes).unwrap();
        let source = path.to_str().unwrap();
        assert!(!read_exif_data_in(source, &bytes[..]).is_empty());

        // The first chunk is read, then the share drops: a later read fails.
        let file = RawFile::Ranges(FileRanges::open(&path).unwrap());
        assert!(file.range(0, 4).is_some());
        truncate(&path, 100 << 10);
        assert!(file.range(300 << 10, 4).is_none());
        assert!(file.read_failed());
        assert!(read_exif_data_in(source, &file).is_empty());
    }

    /// Rawler header lookups on a share parse a padded prefix. An answer that
    /// depends on bytes past the prefix needs the whole file; a file cut short
    /// then gives nothing, not a crash or a half-read answer.
    #[test]
    fn header_lookups_read_a_prefix_and_survive_truncation() {
        use crate::decode::rapidroom_image_loader::{FileRanges, RawFile};
        use crate::decode::raw_processing::read_raw_header_from;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("photo.ARW");
        let mut bytes = sample("ILCE-7CM2", 24, 0x09);
        bytes.resize(600 << 10, 7);
        std::fs::write(&path, &bytes).unwrap();
        let open = || RawFile::Ranges(FileRanges::open(&path).unwrap());
        let early = |b: &[u8]| b.get(..4).map(<[u8]>::to_vec);
        let late = |b: &[u8]| b.get(500 << 10).copied();

        assert_eq!(
            read_raw_header_from(&open(), early),
            Some(bytes[..4].to_vec())
        );
        assert_eq!(read_raw_header_from(&open(), late), Some(7));

        let file = open();
        truncate(&path, 300 << 10);
        assert_eq!(read_raw_header_from(&file, late), None);
    }

    #[test]
    fn matches_exiftool_focus_distance2_strings() {
        // Enciphered bytes and printed distances from exiftool 13.50 on ILCE-7CM2 and ILCE-7CR raws.
        let cases = [
            ("ILCE-7CM2", 24, 0x09u8, Some("5.19 m")),
            ("ILCE-7CM2", 36, 0x43, Some("26.1 m")),
            ("ILCE-7CM2", 24, 0x0D, Some("10.36 m")),
            ("ILCE-7CM2", 24, 0x80, Some("4.368 m")),
            ("ILCE-7CM2", 36, 0x9D, Some("10.53 m")),
            ("ILCE-7CR", 49, 0x89, Some("37.1 m")),
            ("ILCE-7CR", 74, 0x89, Some("56.03 m")),
            ("ILCE-7CM2", 24, 0xFF, Some("inf")),
            ("ILCE-7CM2", 24, 0x00, None),
        ];
        for (model, focal, byte, expected) in cases {
            assert_eq!(
                focus_distance(&*sample(model, focal, byte)).as_deref(),
                expected,
                "{model} focal {focal} byte {byte:#x}"
            );
        }
    }

    #[test]
    fn formats_borderline_distances_like_printf_percent_4g() {
        // printf "%.4g" of the focus formula, including values that sit just
        // above a 4-digit midpoint. A round-half-away or short decimal pass
        // prints the even neighbour instead.
        let cases = [
            (1u32, 24u32, "0.02478"),
            (16, 1, "0.001063"),
            (16, 74, "0.07863"),
            (32, 49, "0.05513"),
            (32, 85, "0.09563"),
            (224, 135, "69.25"),
            (240, 49, "50.23"),
            (254, 24, "45.1"),
        ];
        for (position, focal, expected) in cases {
            let metres =
                (f64::exp2(f64::from(position) / 16.0 - 5.0) + 1.0) * f64::from(focal) / 1000.0;
            assert_eq!(
                format_sig4(metres),
                expected,
                "position {position} focal {focal}"
            );
        }
        assert_eq!(format_sig4(10_000.0), "1e+04");
        assert_eq!(format_sig4(12_345.0), "1.234e+04");
        assert_eq!(format_sig4(0.0001), "0.0001");
        assert_eq!(format_sig4(0.00001), "1e-05");
    }

    #[test]
    fn skips_models_whose_focus_byte_is_not_at_this_offset() {
        assert_eq!(focus_distance(&*sample("DSC-RX100", 24, 0x09)), None);
        assert_eq!(focus_distance(&*sample("SLT-A99", 24, 0x09)), None);
        assert_eq!(focus_distance(&*sample("ILCA-77M2", 24, 0x09)), None);
        assert_eq!(focus_distance(&*sample("Stellar", 24, 0x09)), None);
    }

    #[test]
    fn matches_exiftool_on_corpus_files_when_present() {
        let Ok(dir) = std::env::var("RAPIDROOM_FOCUS_CORPUS") else {
            return;
        };
        let mut saw = 0usize;
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if !name.to_ascii_lowercase().ends_with(".arw") {
                continue;
            }
            let bytes = std::fs::read(&path).unwrap();
            let got = focus_distance(&*bytes);
            let output = std::process::Command::new("exiftool")
                .args(["-s3", "-FocusDistance2"])
                .arg(&path)
                .output()
                .unwrap();
            assert!(output.status.success(), "{name}");
            let printed = String::from_utf8_lossy(&output.stdout).trim().to_string();
            let expected = if printed.is_empty() {
                None
            } else {
                Some(printed)
            };
            assert_eq!(got, expected, "{name}");
            if saw == 0 {
                let map = crate::metadata::exif_processing::extract_metadata(&bytes).unwrap();
                assert_eq!(
                    map.get("FocusDistance").map(String::as_str),
                    expected.as_deref()
                );
                assert!(!map.contains_key("SubjectDistance"), "{name}");
            }
            saw += 1;
        }
        assert!(saw > 0, "corpus directory had no ARW files");
    }
}
