
use super::*;

#[test]
fn detects_standard_image_signatures() {
    assert!(has_non_raw_image_signature(&[0xFF, 0xD8, 0xFF, 0xE0, 0x00]));
    assert!(has_non_raw_image_signature(&[
        0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A
    ]));
}

#[test]
fn ignores_raw_signatures() {
    // Little-endian TIFF header used by ARW, NEF, DNG, ...
    assert!(!has_non_raw_image_signature(&[0x49, 0x49, 0x2A, 0x00]));
    assert!(!has_non_raw_image_signature(b"FUJIFILMCCD-RAW"));
    assert!(!has_non_raw_image_signature(&[]));
}
