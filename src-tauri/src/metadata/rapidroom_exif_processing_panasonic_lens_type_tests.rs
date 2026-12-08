use super::*;

/// A TIFF with an EXIF IFD whose Panasonic MakerNote holds LensType (0x0051) out of line,
/// padded with NULs and junk the way the G3's embedded JPEG stores it (CyberTimon/RapidRAW#2340).
fn tiff_with_lens_type(little_endian: bool, lens_type: &[u8]) -> Vec<u8> {
    let u16b = |v: u16| {
        if little_endian {
            v.to_le_bytes()
        } else {
            v.to_be_bytes()
        }
    };
    let u32b = |v: u32| {
        if little_endian {
            v.to_le_bytes()
        } else {
            v.to_be_bytes()
        }
    };
    let entry = |tag: u16, kind: u16, count: u32, value: u32| {
        [&u16b(tag)[..], &u16b(kind), &u32b(count), &u32b(value)].concat()
    };
    let mut note = b"Panasonic\0\0\0".to_vec();
    note.extend(u16b(1));
    let note_offset = 8 + 18 + 18;
    let lens_offset = note_offset + note.len() as u32 + 12 + 4;
    note.extend(entry(0x0051, 2, lens_type.len() as u32, lens_offset));
    note.extend(u32b(0));

    let mut tiff = if little_endian {
        b"II*\0".to_vec()
    } else {
        b"MM\0*".to_vec()
    };
    tiff.extend(u32b(8));
    tiff.extend(u16b(1));
    tiff.extend(entry(0x8769, 4, 1, 8 + 18));
    tiff.extend(u32b(0));
    tiff.extend(u16b(1));
    tiff.extend(entry(0x927c, 7, note.len() as u32, note_offset));
    tiff.extend(u32b(0));
    assert_eq!(tiff.len() as u32, note_offset);
    tiff.extend(note);
    assert_eq!(tiff.len() as u32, lens_offset);
    tiff.extend(lens_type);
    tiff
}

#[test]
fn panasonic_lens_type_is_read_like_exiftool_in_both_byte_orders() {
    for little_endian in [true, false] {
        let tiff = tiff_with_lens_type(little_endian, b"LUMIX G 25/F1.7\0\0 \0\0\0\0\0");
        let exif = exif::Reader::new().read_raw(tiff).unwrap();
        assert_eq!(
            panasonic_lens_type(&exif).as_deref(),
            Some("LUMIX G 25mm F1.7")
        );
    }
    let zoom = tiff_with_lens_type(true, b"LUMIX G VARIO 14-42/F3.5-5.6 II\0");
    let exif = exif::Reader::new().read_raw(zoom).unwrap();
    assert_eq!(
        panasonic_lens_type(&exif).as_deref(),
        Some("LUMIX G VARIO 14-42mm F3.5-5.6 II")
    );
}

#[test]
fn other_maker_notes_are_ignored() {
    let mut tiff = tiff_with_lens_type(true, b"LUMIX G 25/F1.7\0");
    let note = tiff.windows(9).position(|w| w == b"Panasonic").unwrap();
    tiff[note..note + 9].copy_from_slice(b"Olympus\0\0");
    let exif = exif::Reader::new().read_raw(tiff).unwrap();
    assert_eq!(panasonic_lens_type(&exif), None);
}
