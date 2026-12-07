
use super::*;
use crate::decode::rapidroom_image_loader::{FileRanges, RawFile};

/// A JPEG whose APP1 holds a one-tag EXIF block (Make = SONY), followed
/// by 2 MB that the EXIF reader has no reason to touch.
fn jpeg_with_make() -> Vec<u8> {
    let tiff = b"II*\0\x08\0\0\0\x01\0\x0f\x01\x02\0\x05\0\0\0\x1a\0\0\0\0\0\0\0SONY\0";
    let mut image = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(16, 16)
        .write_to(&mut image, image::ImageFormat::Jpeg)
        .unwrap();
    let image = image.into_inner();
    let mut out = image[..2].to_vec();
    out.extend_from_slice(&[0xFF, 0xE1]);
    out.extend_from_slice(&((2 + 6 + tiff.len()) as u16).to_be_bytes());
    out.extend_from_slice(b"Exif\0\0");
    out.extend_from_slice(tiff);
    out.extend_from_slice(&image[2..]);
    out.resize(out.len() + (2 << 20), 0);
    out
}

fn make(exif: &Option<exif::Exif>) -> Option<String> {
    let field = exif
        .as_ref()?
        .get_field(exif::Tag::Make, exif::In::PRIMARY)?;
    Some(field.display_value().to_string())
}

/// Non-TIFF files (JPEG, HEIF, ORF, RW2, RAF, CR3) go to the container
/// reader. On a share it reads through a buffered reader over the chunks,
/// so only the first chunk is fetched, and a file cut short gives nothing.
#[test]
fn container_exif_reads_only_the_chunks_it_reaches() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("photo.jpg");
    let bytes = jpeg_with_make();
    std::fs::write(&path, &bytes).unwrap();

    let mapped = read_exif_in(&bytes[..]);
    assert_eq!(make(&mapped).as_deref(), Some("\"SONY\""));
    let ranges = FileRanges::open(&path).unwrap();
    assert_eq!(make(&read_exif_in(&ranges)), make(&mapped));
    assert_eq!(ranges.chunks_read(), 1);

    let file = RawFile::Ranges(FileRanges::open(&path).unwrap());
    std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .unwrap()
        .set_len(10)
        .unwrap();
    assert!(read_exif_in(&file).is_none());
}
