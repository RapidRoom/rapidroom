
use super::rating_samples::*;
use super::{XMP_UUID, parse_xmp_rating, read_image_rating, sony_correction_metadata, xmp_rating};
use std::io::Cursor;

fn rating(bytes: &[u8]) -> Option<u8> {
    read_image_rating(&mut Cursor::new(bytes))
}

#[test]
fn xmp_attribute_rating() {
    assert_eq!(
        xmp_rating(b"<rdf:Description xmp:Rating=\"4\"></rdf:Description>"),
        Some(4)
    );
    assert_eq!(xmp_rating(b"<rdf:Description xmp:Rating='2'/>"), Some(2));
    assert_eq!(
        xmp_rating(b"<rdf:Description xap:Rating = \" 1 \"/>"),
        Some(1)
    );
}

#[test]
fn xmp_element_rating() {
    assert_eq!(
        xmp_rating(b"<rdf:Description><xmp:Rating>3</xmp:Rating></rdf:Description>"),
        Some(3)
    );
}

#[test]
fn xmp_rating_mapping() {
    assert_eq!(parse_xmp_rating("-1"), None);
    assert_eq!(parse_xmp_rating("0"), Some(0));
    assert_eq!(parse_xmp_rating("5"), Some(5));
    assert_eq!(parse_xmp_rating("7"), None);
    assert_eq!(parse_xmp_rating("abc"), None);
    assert_eq!(parse_xmp_rating("99999999999"), None);
    assert_eq!(xmp_rating(b"<rdf:RDF></rdf:RDF> no rating present"), None);
}

#[test]
fn sony_arw_xmp_rating_both_byte_orders() {
    for little in [true, false] {
        assert_eq!(rating(&sony_arw(little, Some("3"), None)), Some(3));
        assert_eq!(rating(&sony_arw(little, None, Some(4))), Some(4));
        assert_eq!(rating(&sony_arw(little, Some("5"), Some(1))), Some(5));
        assert_eq!(rating(&sony_arw(little, Some("0"), None)), Some(0));
        assert_eq!(rating(&sony_arw(little, None, None)), None);
    }
}

#[test]
fn rejected_or_out_of_range_xmp_falls_back_to_exif() {
    assert_eq!(rating(&sony_arw(true, Some("-1"), Some(2))), Some(2));
    assert_eq!(rating(&sony_arw(true, Some("9"), None)), None);
    assert_eq!(rating(&sony_arw(true, None, Some(9))), None);
}

#[test]
fn exif_sub_ifd_rating() {
    // IFD0 points to an EXIF IFD at offset 26 that holds the Rating tag.
    let mut bytes = b"II*\0\x08\0\0\0".to_vec();
    bytes.extend(1u16.to_le_bytes());
    bytes.extend([0x69, 0x87, 4, 0, 1, 0, 0, 0, 26, 0, 0, 0]);
    bytes.extend(0u32.to_le_bytes());
    bytes.extend(1u16.to_le_bytes());
    bytes.extend([0x46, 0x47, 3, 0, 1, 0, 0, 0, 2, 0, 0, 0]);
    bytes.extend(0u32.to_le_bytes());
    assert_eq!(rating(&bytes), Some(2));
}

#[test]
fn sony_correction_parser_bounds_malformed_subifd_fanout() {
    let mut bytes = b"II*\0\x08\0\0\0".to_vec();
    bytes.extend(1u16.to_le_bytes());
    // IFD0 points at 32 otherwise-empty IFDs. The parser must dedupe and
    // bound this graph before queueing more offsets from untrusted input.
    bytes.extend([0x4a, 0x01, 4, 0, 32, 0, 0, 0, 26, 0, 0, 0]);
    bytes.extend(0u32.to_le_bytes());
    bytes.resize(26 + 32 * 4, 0);
    for index in 0..32 {
        let offset = 154 + index * 2;
        bytes[26 + index * 4..30 + index * 4].copy_from_slice(&(offset as u32).to_le_bytes());
    }
    bytes.resize(218, 0); // each referenced IFD has a zero entry count

    assert!(sony_correction_metadata(&bytes).is_empty());
}

#[test]
fn jpeg_ratings() {
    assert_eq!(rating(&jpeg(&[xmp_app1("4")])), Some(4));
    assert_eq!(rating(&jpeg(&[exif_app1(2)])), Some(2));
    assert_eq!(rating(&jpeg(&[exif_app1(2), xmp_app1("5")])), Some(5));
    assert_eq!(rating(&jpeg(&[(0xe0, b"JFIF\0".to_vec())])), None);
}

#[test]
fn fuji_raf_embedded_jpeg() {
    let jpeg = jpeg(&[exif_app1(1), xmp_app1("3")]);
    let mut bytes = b"FUJIFILMCCD-RAW 0201FF383501".to_vec();
    bytes.resize(84, 0);
    bytes.extend(100u32.to_be_bytes());
    bytes.extend((jpeg.len() as u32).to_be_bytes());
    bytes.resize(100, 0);
    bytes.extend(jpeg);
    assert_eq!(rating(&bytes), Some(3));
}

#[test]
fn canon_cr3_xmp_box() {
    let mut bytes = Vec::new();
    bytes.extend(16u32.to_be_bytes());
    bytes.extend(b"ftypcrx \0\0\0\x01");
    bytes.extend(12u32.to_be_bytes());
    bytes.extend(b"moov\0\0\0\0");
    let packet = xmp_packet("2");
    bytes.extend(((8 + 16 + packet.len()) as u32).to_be_bytes());
    bytes.extend(b"uuid");
    bytes.extend(XMP_UUID);
    bytes.extend(packet);
    assert_eq!(rating(&bytes), Some(2));
}

#[test]
fn malformed_data_returns_none() {
    let le = |v: u32| v.to_le_bytes();
    let cases: Vec<Vec<u8>> = vec![
        vec![],
        b"II*\0".to_vec(),
        vec![0x42; 4096],
        // IFD offset past the end of the file.
        [b"II*\0".as_slice(), &le(0xffff_fff0), &[0; 8]].concat(),
        // Wrong TIFF magic.
        [b"II\x2b\0".as_slice(), &le(8), &[0; 8]].concat(),
        // 65535 entries claimed, none present.
        [b"II*\0".as_slice(), &le(8), &[0xff, 0xff], &[0; 8]].concat(),
        // IFD0 whose next-IFD pointer is itself.
        [
            b"II*\0".as_slice(),
            &le(8),
            &[1, 0, 0x0f, 1, 2, 0, 1, 0, 0, 0, 0, 0, 0, 0],
            &le(8),
        ]
        .concat(),
        // XMP packet claiming 4 GiB, and one pointing past the end.
        tiff(true, &[(0x02bc, 7, u32::MAX, le(64).to_vec())]),
        tiff(true, &[(0x02bc, 7, 64, le(0xffff_0000).to_vec())]),
        // JPEG with a segment length below 2, and a truncated APP1.
        vec![
            0xff, 0xd8, 0xff, 0xe1, 0x00, 0x01, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        vec![
            0xff, 0xd8, 0xff, 0xe1, 0xff, 0xff, b'E', b'x', b'i', b'f', 0, 0, 0, 0, 0, 0,
        ],
        // ISO BMFF boxes with size 0, a zero 64-bit size, and an overflowing one.
        [&0u32.to_be_bytes()[..], b"ftypcrx \0\0\0\0"].concat(),
        [
            &1u32.to_be_bytes()[..],
            b"ftyp",
            &0u64.to_be_bytes(),
            b"crx ",
        ]
        .concat(),
        [
            &1u32.to_be_bytes()[..],
            b"ftyp",
            &u64::MAX.to_be_bytes(),
            b"crx ",
        ]
        .concat(),
        // RAF whose JPEG offset is past the end.
        [
            b"FUJIFILMCCD-RAW ".as_slice(),
            &[0; 68],
            &u32::MAX.to_be_bytes(),
            &[0; 8],
        ]
        .concat(),
    ];
    for (i, bytes) in cases.iter().enumerate() {
        assert_eq!(rating(bytes), None, "case {i}");
    }
}

#[test]
fn truncated_and_corrupted_files_do_not_panic() {
    let samples = [
        sony_arw(true, Some("3"), Some(3)),
        sony_arw(false, Some("3"), Some(3)),
        jpeg(&[exif_app1(2), xmp_app1("4")]),
    ];
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    for sample in &samples {
        for len in 0..sample.len() {
            let _ = rating(&sample[..len]);
        }
        for _ in 0..2000 {
            let mut bytes = sample.clone();
            for _ in 0..4 {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                let at = (seed as usize) % bytes.len();
                bytes[at] = (seed >> 32) as u8;
            }
            if let Some(r) = rating(&bytes) {
                assert!(r <= 5);
            }
        }
    }
}
