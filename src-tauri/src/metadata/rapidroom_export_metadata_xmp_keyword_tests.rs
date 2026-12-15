use super::*;
use image::{DynamicImage, ImageFormat, RgbImage};
use std::fs;

fn tags(values: &[&str]) -> Vec<String> {
    values.iter().map(|s| s.to_string()).collect()
}

fn encode(format: &str) -> Vec<u8> {
    let image = DynamicImage::ImageRgb8(RgbImage::from_pixel(16, 8, image::Rgb([200, 80, 40])));
    if format == "webp" {
        return webp::Encoder::from_image(&image)
            .unwrap()
            .encode(90.0)
            .to_vec();
    }
    let image_format = if format == "png" {
        ImageFormat::Png
    } else {
        ImageFormat::Jpeg
    };
    let mut cursor = Cursor::new(Vec::new());
    image.write_to(&mut cursor, image_format).unwrap();
    cursor.into_inner()
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn render_jxl_pixels(bytes: &[u8]) -> (u32, u32, Vec<f32>) {
    let image = jxl_oxide::JxlImage::builder()
        .read(Cursor::new(bytes))
        .unwrap();
    let render = image.render_frame(0).unwrap();
    let mut stream = render.stream();
    let width = stream.width();
    let height = stream.height();
    let mut pixels = vec![0.0; (width * height * stream.channels()) as usize];
    assert_eq!(stream.write_to_buffer(&mut pixels), pixels.len());
    (width, height, pixels)
}

fn export_with_keywords(format: &str) -> Vec<u8> {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.png");
    fs::write(&source, encode("png")).unwrap();
    let mut bytes = encode(format);
    let keywords = tags(&["Beach", "Tom & Jerry"]);
    write_image_with_metadata(
        &mut bytes,
        source.to_str().unwrap(),
        format,
        ExportMetadataPrivacy::gps_only(false),
        &ExportXmp::from_metadata(&ImageMetadata {
            meta: crate::metadata::sidecar::Meta {
                ..crate::metadata::sidecar::Meta::from_tags(keywords)
            },
            ..ImageMetadata::default()
        }),
        None,
        true,
    )
    .unwrap();
    bytes
}

#[test]
fn keywords_drop_color_labels_and_user_prefix() {
    let keywords = ExportXmp::from_metadata(&ImageMetadata {
        meta: crate::metadata::sidecar::Meta {
            ..crate::metadata::sidecar::Meta::from_tags(tags(&[
                "color:red",
                "user:Beach",
                "Beach",
                "sunset",
                "user: ",
            ]))
        },
        ..ImageMetadata::default()
    })
    .keywords;
    assert_eq!(keywords, tags(&["Beach", "sunset"]));
}

#[test]
fn packet_escapes_xml() {
    let xmp = ExportXmp::from_metadata(&ImageMetadata {
        meta: crate::metadata::sidecar::Meta {
            ..crate::metadata::sidecar::Meta::from_tags(tags(&["Tom & Jerry", "<b>"]))
        },
        ..ImageMetadata::default()
    });
    let packet = build_export_xmp(&xmp, None).unwrap();
    assert!(packet.contains("<rdf:li>Tom &amp; Jerry</rdf:li>"));
    assert!(packet.contains("<rdf:li>&lt;b&gt;</rdf:li>"));
}

#[test]
fn jpeg_export_carries_keywords_after_jfif_and_exif() {
    let bytes = export_with_keywords("jpg");
    let xmp_pos = find(&bytes, b"http://ns.adobe.com/xap/1.0/\0").unwrap();
    if let Some(exif_pos) = find(&bytes, b"Exif\0\0") {
        assert!(exif_pos < xmp_pos);
    }
    assert!(find(&bytes, b"<rdf:li>Tom &amp; Jerry</rdf:li>").is_some());
    image::load_from_memory_with_format(&bytes, ImageFormat::Jpeg).unwrap();
}

#[test]
fn jxl_export_preserves_source_exif_in_container() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.jpg");
    let mut source_bytes = encode("jpg");
    let mut source_metadata = Metadata::new();
    source_metadata.set_tag(ExifTag::Make("Sony".to_string()));
    source_metadata.set_tag(ExifTag::ExifImageWidth(vec![16]));
    source_metadata.set_tag(ExifTag::ExifImageHeight(vec![8]));
    source_metadata.set_tag(ExifTag::GPSLatitudeRef("N".to_string()));
    source_metadata
        .write_to_vec(&mut source_bytes, FileExtension::JPEG)
        .unwrap();
    fs::write(&source, source_bytes).unwrap();

    let jxl_bytes = jxl_encoder::LosslessConfig::new()
        .encode(&[200, 80, 40], 1, 1, jxl_encoder::PixelLayout::Rgb8)
        .unwrap();
    let xmp = ExportXmp::from_metadata(&ImageMetadata::default());

    let mut output = jxl_bytes.clone();
    write_image_with_metadata(
        &mut output,
        source.to_str().unwrap(),
        "jxl",
        ExportMetadataPrivacy::gps_only(false),
        &xmp,
        None,
        true,
    )
    .unwrap();

    let output_metadata = Metadata::new_from_vec(&output, FileExtension::JXL).unwrap();
    assert!(matches!(
        output_metadata
            .get_tag(&ExifTag::Make(String::new()))
            .next(),
        Some(ExifTag::Make(make)) if make == "Sony"
    ));
    assert!(matches!(
        output_metadata
            .get_tag(&ExifTag::ExifImageWidth(Vec::new()))
            .next(),
        Some(ExifTag::ExifImageWidth(width)) if width == &vec![1u32]
    ));
    assert!(matches!(
        output_metadata
            .get_tag(&ExifTag::ExifImageHeight(Vec::new()))
            .next(),
        Some(ExifTag::ExifImageHeight(height)) if height == &vec![1u32]
    ));
    assert!(
        output_metadata
            .get_tag(&ExifTag::GPSLatitudeRef(String::new()))
            .next()
            .is_some()
    );

    let jxlc_type = find(&output, b"jxlc").unwrap();
    let codestream_start = jxlc_type + b"jxlc".len();
    assert_eq!(
        &output[codestream_start..codestream_start + jxl_bytes.len()],
        jxl_bytes.as_slice()
    );
    assert_eq!(render_jxl_pixels(&output), render_jxl_pixels(&jxl_bytes));

    let mut without_gps = jxl_bytes;
    write_image_with_metadata(
        &mut without_gps,
        source.to_str().unwrap(),
        "jxl",
        ExportMetadataPrivacy::gps_only(true),
        &xmp,
        None,
        true,
    )
    .unwrap();
    let stripped_metadata = Metadata::new_from_vec(&without_gps, FileExtension::JXL).unwrap();
    assert!(
        stripped_metadata
            .get_tag(&ExifTag::GPSLatitudeRef(String::new()))
            .next()
            .is_none()
    );
    let decoded = jxl_oxide::JxlImage::builder()
        .read(Cursor::new(output.as_slice()))
        .unwrap();
    assert_eq!(decoded.num_loaded_keyframes(), 1);
    decoded.render_frame(0).unwrap();
}

#[test]
fn png_export_carries_keywords() {
    let bytes = export_with_keywords("png");
    let xmp_pos = find(&bytes, b"iTXtXML:com.adobe.xmp").unwrap();
    assert!(xmp_pos < find_png_chunk(&bytes, b"IDAT").unwrap());
    assert!(find(&bytes, b"<rdf:li>Beach</rdf:li>").is_some());
    // The png decoder verifies chunk CRCs.
    image::load_from_memory_with_format(&bytes, ImageFormat::Png).unwrap();
}

#[test]
fn webp_export_carries_keywords_with_vp8x_flag() {
    let mut simple = encode("webp");
    assert_eq!(&simple[12..16], b"VP8 ");
    assert!(convert_webp_to_extended(&mut simple));
    let xmp = ExportXmp::from_metadata(&ImageMetadata {
        meta: crate::metadata::sidecar::Meta {
            ..crate::metadata::sidecar::Meta::from_tags(tags(&["Beach"]))
        },
        ..ImageMetadata::default()
    });
    embed_xmp(
        &mut simple,
        "unused-source.webp",
        FileExtension::WEBP,
        ExportMetadataPrivacy::gps_only(true),
        &xmp,
    );
    assert_eq!(&simple[12..16], b"VP8X");
    assert_eq!(&simple[24..30], &[15, 0, 0, 7, 0, 0]);

    let bytes = export_with_keywords("webp");
    assert_eq!(&bytes[12..16], b"VP8X");
    assert_ne!(bytes[20] & 0x04, 0);
    let riff_size = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
    assert_eq!(riff_size + 8, bytes.len());
    assert!(find(&bytes, b"XMP ").is_some());
    image::load_from_memory_with_format(&bytes, ImageFormat::WebP).unwrap();
}

#[test]
fn exports_write_hierarchical_keywords_as_lightroom_does() {
    let metadata = ImageMetadata {
        meta: crate::metadata::sidecar::Meta {
            ..crate::metadata::sidecar::Meta::from_tags(vec![
                "user:Places|Europe|Paris".into(),
                "user:beach".into(),
            ])
        },
        ..Default::default()
    };
    let packet = build_export_xmp(&ExportXmp::from_metadata(&metadata), None).unwrap();
    let parsed = crate::metadata::xmp_dom::metadata(&packet);
    // Catalog exports put the leaf first and include stand-alone paths in both bags.
    assert_eq!(parsed.tags, ["Paris", "Europe", "Places", "beach"]);
    assert_eq!(parsed.hierarchy, ["Places|Europe|Paris", "beach"]);
}
