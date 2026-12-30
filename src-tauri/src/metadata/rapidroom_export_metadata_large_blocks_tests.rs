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
