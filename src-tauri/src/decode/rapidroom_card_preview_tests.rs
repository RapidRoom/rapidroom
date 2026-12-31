use super::*;
use image::{Rgb, RgbImage};
use std::fs;

/// Red on the left, blue on the right, so that a turn shows.
fn picture(width: u32, height: u32) -> RgbImage {
    RgbImage::from_fn(width, height, |x, _| {
        if x < width / 2 {
            Rgb([220, 20, 20])
        } else {
            Rgb([20, 20, 220])
        }
    })
}

fn jpeg(image: &RgbImage) -> Vec<u8> {
    let mut bytes = Vec::new();
    JpegEncoder::new_with_quality(&mut bytes, 90)
        .encode_image(image)
        .unwrap();
    bytes
}

fn segment(marker: u8, data: &[u8]) -> Vec<u8> {
    let len = (data.len() as u16 + 2).to_be_bytes();
    [&[0xFF, marker][..], &len, data].concat()
}

fn directory(entries: &[(u16, u16, u32, u32)], next: u32) -> Vec<u8> {
    let mut bytes = (entries.len() as u16).to_le_bytes().to_vec();
    for &(tag, kind, count, value) in entries {
        bytes.extend(tag.to_le_bytes());
        bytes.extend(kind.to_le_bytes());
        bytes.extend(count.to_le_bytes());
        bytes.extend(value.to_le_bytes());
    }
    bytes.extend(next.to_le_bytes());
    bytes
}

const TIFF: [u8; 8] = *b"II*\0\x08\0\0\0";
/// To be shown after a turn to the right: red ends up on top.
const TURNED: (u16, u16, u32, u32) = (0x0112, 3, 1, 6);

fn exif_segment(thumbnail: &[u8]) -> Vec<u8> {
    let first = directory(&[TURNED], 26);
    let len = thumbnail.len() as u32;
    let second = directory(&[(0x0201, 4, 1, 26 + 30), (0x0202, 4, 1, len)], 0);
    let data = [b"Exif\0\0", &TIFF[..], &first, &second, thumbnail].concat();
    segment(0xE1, &data)
}

/// A camera JPEG: EXIF picture with bars, and pictures of the given types after the photo.
fn camera_jpeg(photo: &RgbImage, thumbnail: &[u8], appended: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let photo = jpeg(photo);
    let exif = exif_segment(thumbnail);
    let count = appended.len() as u32 + 1;
    let start = 2 + exif.len() + 2 + 2 + 4;
    let photo_len = start + 26 + 16 * count as usize + photo.len() - 2;
    let mut entries = [0x2003_0000, photo_len as u32, 0, 0]
        .map(u32::to_le_bytes)
        .concat();
    let mut offset = photo_len - start;
    for (kind, bytes) in appended {
        entries.extend(
            [*kind, bytes.len() as u32, offset as u32, 0]
                .map(u32::to_le_bytes)
                .concat(),
        );
        offset += bytes.len();
    }
    let index = directory(&[(0xB002, 7, 16 * count, 26)], 0);
    let mpf = segment(0xE2, &[b"MPF\0", &TIFF[..], &index, &entries].concat());
    let mut file = [&photo[..2], &exif, &mpf, &photo[2..]].concat();
    assert_eq!(file.len(), photo_len);
    for (_, bytes) in appended {
        file.extend(bytes);
    }
    file
}

fn write(dir: &tempfile::TempDir, name: &str, bytes: &[u8]) -> PathBuf {
    let path = dir.path().join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, bytes).unwrap();
    path
}

fn is_red(pixel: &Rgb<u8>) -> bool {
    pixel[0] > 150 && pixel[2] < 100
}

fn shown(path: &Path) -> RgbImage {
    let bytes = preview_jpeg(path).expect("a picture");
    image::load_from_memory(&bytes).unwrap().to_rgb8()
}

fn bytes_read(path: &Path, read: impl Fn(&FileRanges) -> Option<DynamicImage>) -> u64 {
    let file = FileRanges::open(path).unwrap();
    read(&file).expect("a picture");
    file.reads().iter().map(|(_, len)| len).sum()
}

#[test]
fn a_camera_jpeg_shows_its_large_thumbnail_upright() {
    let dir = tempfile::tempdir().unwrap();
    let thumbnail = jpeg(&picture(160, 120));
    let gain_map = jpeg(&RgbImage::from_pixel(400, 300, Rgb([128; 3])));
    let file = camera_jpeg(
        &picture(1200, 800),
        &thumbnail,
        &[(0, gain_map), (0x1_0002, jpeg(&picture(480, 320)))],
    );
    let image = shown(&write(&dir, "DSC00001.JPG", &file));
    assert_eq!(image.dimensions(), (240, 360));
    assert!(is_red(image.get_pixel(120, 20)));
    assert!(!is_red(image.get_pixel(120, 340)));
}

#[test]
fn an_exif_picture_loses_its_bars() {
    let dir = tempfile::tempdir().unwrap();
    // A 3:2 photo in a 4:3 picture.
    let mut barred = RgbImage::new(160, 120);
    image::imageops::replace(&mut barred, &picture(160, 107), 0, 6);
    let file = camera_jpeg(&picture(1200, 800), &jpeg(&barred), &[]);
    let image = shown(&write(&dir, "DSC00001.JPG", &file));
    assert_eq!(image.dimensions(), (107, 160));

    // Without any stored picture it is the photo itself.
    let plain = shown(&write(&dir, "plain.jpg", &jpeg(&picture(900, 600))));
    assert_eq!(plain.dimensions(), (360, 240));
}

#[test]
fn a_raw_that_is_not_a_tiff_is_searched_and_not_read_whole() {
    let dir = tempfile::tempdir().unwrap();
    let mut file = b"\0\0\0\x18ftypcrx ".to_vec();
    file.resize(20_000, 1);
    file.extend(b"CMT1");
    file.extend(TIFF);
    file.extend(directory(&[TURNED], 0));
    // Numbers of an OM-1 that look like the start of a JPEG.
    for _ in 0..20 {
        file.extend(b"\xFF\xD8\xFF\x58\x01\xD0\xFF\x06\x00\xC0\xFF\x3A");
    }
    file.extend(jpeg(&picture(160, 120)));
    file.resize(90_000, 1);
    file.extend(jpeg(&picture(1620, 1080)));
    file.resize(20 << 20, 1);
    let path = write(&dir, "IMG_0001.CR3", &file);

    let image = shown(&path);
    assert_eq!(image.dimensions(), (240, 360));
    assert!(is_red(image.get_pixel(120, 20)));
    assert!(bytes_read(&path, raw_preview) <= 2 << 20);
}

#[test]
fn a_clip_shows_the_picture_the_camera_made_of_it() {
    let dir = tempfile::tempdir().unwrap();
    let sony = write(&dir, "M4ROOT/CLIP/C0001.MP4", b"clip");
    write(
        &dir,
        "M4ROOT/THMBNL/C0001T01.JPG",
        &jpeg(&picture(320, 180)),
    );
    assert_eq!(shown(&sony).dimensions(), (320, 180));
    let canon = write(&dir, "DCIM/100CANON/MVI_0002.MP4", b"clip");
    write(
        &dir,
        "DCIM/100CANON/MVI_0002.THM",
        &jpeg(&picture(160, 120)),
    );
    assert_eq!(shown(&canon).dimensions(), (160, 120));
}

#[test]
fn damaged_and_other_files_have_no_picture() {
    // Loads FFmpeg the way the tests of its read errors need it.
    let _video = crate::video::libav::tests::lock();
    let dir = tempfile::tempdir().unwrap();
    let photo = camera_jpeg(&picture(1200, 800), b"", &[]);
    for (name, bytes) in [
        ("empty.ARW", &b""[..]),
        ("noise.ARW", &[7; 5000]),
        ("cut.JPG", &photo[..200]),
        ("directory.ARW", b"II*\0\xff\xff\xff\x7f"),
        ("photo.HIF", b"\0\0\0\x18ftypheix"),
        ("broken.MP4", b"not a clip"),
    ] {
        assert!(preview_jpeg(&write(&dir, name, bytes)).is_none(), "{name}");
    }
}

/// Real files: `RAPIDROOM_CORPUS=<folder> cargo test --lib card_preview -- --ignored`.
#[test]
#[ignore = "needs the raw files of the regression check"]
fn real_raws_show_a_picture_after_two_megabytes() {
    let folder = std::env::var("RAPIDROOM_CORPUS").expect("RAPIDROOM_CORPUS");
    for entry in fs::read_dir(folder).unwrap().flatten() {
        let path = entry.path();
        if !is_raw_file(&path) {
            continue;
        }
        let read = bytes_read(&path, raw_preview);
        let (width, height) = shown(&path).dimensions();
        println!("{} {read} bytes, {width}x{height}", path.display());
        assert_eq!(width.max(height), LONGEST, "{}", path.display());
    }
}
