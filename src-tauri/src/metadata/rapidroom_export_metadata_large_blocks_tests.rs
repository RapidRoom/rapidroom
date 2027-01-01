use super::*;
use image::{DynamicImage, GenericImageView};
use tiff::encoder::{TiffEncoder, colortype::RGB8};
use tiff::tags::Tag;

const LAYERS: u16 = 0x935C;
const PROFILE: u16 = 0x8773;
const COMMENT: u16 = 0x9C9C;

fn photoshop_tiff(blocks: &[(u16, Vec<u8>)]) -> Photo {
    let mut bytes = Cursor::new(Vec::new());
    let mut encoder = TiffEncoder::new(&mut bytes).unwrap();
    let mut image = encoder.new_image::<RGB8>(16, 8).unwrap();
    let directory = image.encoder();
    directory.write_tag(Tag::Make, "Sony").unwrap();
    for (tag, block) in blocks {
        directory
            .write_tag(Tag::Unknown(*tag), block.as_slice())
            .unwrap();
    }
    image.write_data(&[128; 16 * 8 * 3]).unwrap();
    Photo::new("source.tif", &bytes.into_inner())
}

fn exported(photo: &Photo, format: &str) -> (Vec<u8>, Vec<u16>) {
    let settings = serde_json::from_value(serde_json::json!({
        "jpegQuality": 90, "keepMetadata": true, "stripGps": false,
        "resize": null, "filenameTemplate": null, "watermark": null,
    }))
    .unwrap();
    let output = photo.path.with_file_name(format!("export.{format}"));
    crate::export::encode::save_image_with_metadata(
        &DynamicImage::new_rgb8(16, 8),
        None,
        &output,
        photo.path.to_str().unwrap(),
        &export_of(&[], ""),
        &settings,
    )
    .unwrap();
    let exif = Metadata::new_from_path(&output).unwrap();
    let tags = exif.get_ifds().iter().flat_map(|ifd| ifd.get_tags());
    let tags = tags.map(|tag| tag.as_u16()).collect();
    (std::fs::read(&output).unwrap(), tags)
}

#[test]
fn photoshop_layers_and_profiles_stay_out_and_the_iptc_block_stays_in() {
    let _rules = Rules::private(&[]);
    let photo = photoshop_tiff(&[
        (LAYERS, b"LAYERS".repeat(500_000)),
        (PROFILE, b"SOURCE PROFILE".repeat(6_000)),
        (PHOTOSHOP_BLOCK, iptc("Beach").repeat(1_000)),
    ]);
    for format in ["jpg", "png", "webp", "tif", "jxl"] {
        let (bytes, tags) = exported(&photo, format);
        if format != "jxl" {
            let image = image::load_from_memory(&bytes).unwrap();
            assert_eq!(image.dimensions(), (16, 8), "{format}");
        }
        assert!(tags.contains(&0x010F), "{format}: camera");
        assert!(tags.contains(&PHOTOSHOP_BLOCK), "{format}: IPTC");
        assert!(!tags.contains(&LAYERS), "{format}: layers");
        for source in [&b"LAYERSLAYERS"[..], b"SOURCE PROFILE"] {
            assert!(!bytes.windows(source.len()).any(|part| part == source));
        }
    }
}

#[test]
fn a_jpeg_leaves_out_the_longest_value_when_all_together_are_too_long() {
    let _rules = Rules::private(&[]);
    let photo = photoshop_tiff(&[
        (PHOTOSHOP_BLOCK, vec![b'p'; 40_000]),
        (COMMENT, vec![b'c'; 30_000]),
    ]);
    let (bytes, tags) = exported(&photo, "jpg");
    image::load_from_memory(&bytes).unwrap();
    assert!(tags.contains(&0x010F) && tags.contains(&COMMENT));
    assert!(!tags.contains(&PHOTOSHOP_BLOCK));
    let (_, tags) = exported(&photo, "png");
    assert!(tags.contains(&COMMENT) && tags.contains(&PHOTOSHOP_BLOCK));
}

/// A TIFF with camera, lens, direction of view and copyright, besides `comment`.
fn detailed_tiff(comment: usize, copyright: usize) -> Photo {
    let mut metadata = Metadata::new();
    metadata.set_tag(ExifTag::Make("Sony".into()));
    metadata.set_tag(ExifTag::UnknownINT8U(
        vec![b'c'; comment],
        COMMENT,
        ExifTagGroup::GENERIC,
    ));
    metadata.set_tag(ExifTag::Copyright("m".repeat(copyright)));
    // Longer than what 48 KB have left after a comment of 49,000 bytes.
    metadata.set_tag(ExifTag::LensModel("E 24-200mm ".repeat(20)));
    metadata.set_tag(ExifTag::GPSImgDirection(vec![uR64 {
        nominator: 90,
        denominator: 1,
    }]));
    let image = DynamicImage::new_rgb8(16, 8);
    let samples = crate::metadata::tiff_metadata::TiffSamples::Eight;
    let bytes = crate::metadata::tiff_metadata::encode_tiff_with_metadata(
        &image,
        samples,
        Some(&metadata),
        None,
        None,
        None,
    )
    .unwrap();
    Photo::new("detailed.tif", &bytes)
}

#[test]
fn a_long_comment_pushes_out_no_camera_lens_place_or_copyright() {
    const DETAILS: [u16; 4] = [0x010F, 0xA434, 0x0011, 0x8298];
    let _rules = Rules::private(&[]);
    for (comment, copyright, left_out) in [
        (49_000, 20, &[][..]),
        (200_000, 20, &["jpg"]),
        (30_000, 40_000, &["jpg"]),
        (900_000, 20, &["jpg", "png"]),
    ] {
        let photo = detailed_tiff(comment, copyright);
        for format in ["jpg", "png", "webp", "tif", "jxl"] {
            let case = format!("{format}, comment {comment}, copyright {copyright}");
            let (bytes, tags) = exported(&photo, format);
            if format != "jxl" {
                image::load_from_memory(&bytes).unwrap();
            }
            for detail in DETAILS {
                assert!(tags.contains(&detail), "{case}: {detail:#06x}");
            }
            assert_eq!(
                tags.contains(&COMMENT),
                !left_out.contains(&format),
                "{case}"
            );
        }
    }
}

pub(super) fn resource(number: u16, name: &str, data: &[u8]) -> Vec<u8> {
    let mut resource = [&b"8BIM"[..], &number.to_be_bytes(), &[name.len() as u8]].concat();
    resource.extend(name.as_bytes());
    resource.resize(resource.len().next_multiple_of(2), 0);
    resource.extend((data.len() as u32).to_be_bytes());
    resource.extend(data);
    resource.resize(resource.len().next_multiple_of(2), 0);
    resource
}

#[test]
fn the_photoshop_block_stays_in_without_the_profile_of_the_source() {
    let _rules = Rules::private(&[]);
    let before = resource(1028, "", &iptc("Beach"));
    let after = resource(1005, "size", &[0, 72, 0, 1, 0]);
    let profile = resource(1039, "icc", b"SOURCE PROFILE!");
    let kept = [before.as_slice(), &after].concat();
    let photo = photoshop_tiff(&[(PHOTOSHOP_BLOCK, [before, profile.clone(), after].concat())]);
    for format in ["jpg", "png", "webp", "tif", "jxl"] {
        exported(&photo, format);
        let output = photo.path.with_file_name(format!("export.{format}"));
        let exif = Metadata::new_from_path(&output).unwrap();
        let block = exif.get_tag_by_hex(PHOTOSHOP_BLOCK, None).next().unwrap();
        assert_eq!(block.value_as_u8_vec(&exif.get_endian()), kept, "{format}");
    }
    let photo = photoshop_tiff(&[(PHOTOSHOP_BLOCK, profile)]);
    assert!(!exported(&photo, "tif").1.contains(&PHOTOSHOP_BLOCK));
}
