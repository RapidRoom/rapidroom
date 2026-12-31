use super::*;
use crate::metadata::sidecar::ImageMetadata;
use image::{ImageBuffer, ImageDecoder};
use little_exif::{exif_tag::ExifTag, filetype::FileExtension, metadata::Metadata, rational::uR64};
use tiff::tags::Tag;

fn settings(dpi: Option<u16>) -> ExportSettings {
    serde_json::from_value(serde_json::json!({
        "jpegQuality":100, "keepMetadata":false, "stripGps":true,
        "resize":null, "filenameTemplate":null, "watermark":null, "dpi":dpi,
    }))
    .unwrap()
}

fn photo() -> DynamicImage {
    DynamicImage::ImageRgb16(ImageBuffer::from_fn(7, 3, |x, y| {
        image::Rgb([
            (x * 9231) as u16,
            (y * 28713) as u16,
            ((x + y) * 7271) as u16,
        ])
    }))
}

fn png_density(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut offset = 8;
    let mut density = None;
    while offset + 12 <= bytes.len() {
        let size = u32::from_be_bytes(bytes[offset..offset + 4].try_into().unwrap()) as usize;
        let kind = &bytes[offset + 4..offset + 8];
        if kind == b"pHYs" {
            assert!(density.is_none(), "Duplicate pHYs chunks");
            density = Some(bytes[offset + 8..offset + 8 + size].to_vec());
        }
        offset += size + 12;
    }
    density
}

#[test]
fn jpeg_png_density_preserves_pixels_and_icc() {
    let image = photo();
    for format in ["jpeg", "png"] {
        let plain = encode_image_to_bytes(&image, format, &settings(None), None, None).unwrap();
        for dpi in [1, 300, 65535] {
            let bytes =
                encode_image_to_bytes(&image, format, &settings(Some(dpi)), None, None).unwrap();
            assert_eq!(
                image::load_from_memory(&bytes).unwrap(),
                image::load_from_memory(&plain).unwrap()
            );
            let mut decoder = image::ImageReader::new(Cursor::new(&bytes))
                .with_guessed_format()
                .unwrap()
                .into_decoder()
                .unwrap();
            assert_eq!(decoder.icc_profile().unwrap().unwrap(), SRGB_ICC_PROFILE);
            if format == "jpeg" {
                let offset = bytes.windows(5).position(|part| part == b"JFIF\0").unwrap();
                assert_eq!(bytes[offset + 7], 1, "Density unit is inches");
                assert_eq!(
                    u16::from_be_bytes(bytes[offset + 8..offset + 10].try_into().unwrap()),
                    dpi
                );
                assert_eq!(
                    u16::from_be_bytes(bytes[offset + 10..offset + 12].try_into().unwrap()),
                    dpi
                );
            } else {
                let density = png_density(&bytes).unwrap();
                assert_eq!(density.len(), 9);
                let expected = (f64::from(dpi) / 0.0254).round() as u32;
                assert_eq!(
                    u32::from_be_bytes(density[..4].try_into().unwrap()),
                    expected
                );
                assert_eq!(
                    u32::from_be_bytes(density[4..8].try_into().unwrap()),
                    expected
                );
                assert_eq!(density[8], 1);
                assert!(png_density(&plain).is_none());
            }
        }
    }
}

#[test]
fn companion_mask_alpha_density_preserves_grayscale_pixels_and_omitted_bytes() {
    let image = GrayImage::from_raw(3, 2, vec![0, 17, 255, 63, 129, 200]).unwrap();
    let plain = encode_grayscale_to_png(&image).unwrap();
    assert_eq!(encode_mask_alpha_to_png(&image, None).unwrap(), plain);
    assert!(png_density(&plain).is_none());
    let bytes = encode_mask_alpha_to_png(&image, Some(600)).unwrap();
    assert_eq!(image::load_from_memory(&bytes).unwrap().to_luma8(), image);
    let density = png_density(&bytes).unwrap();
    assert_eq!(density.len(), 9);
    assert_eq!(u32::from_be_bytes(density[..4].try_into().unwrap()), 23622);
    assert_eq!(u32::from_be_bytes(density[4..8].try_into().unwrap()), 23622);
    assert_eq!(density[8], 1);
    assert!(encode_mask_alpha_to_png(&image, Some(0)).is_err());
}

#[test]
fn tiff_resolution_preserves_eight_and_sixteen_bit_pixels_and_icc() {
    let image = photo();
    for depth in [TiffBitDepth::Eight, TiffBitDepth::Sixteen] {
        let mut settings = settings(Some(300));
        settings.tiff_bit_depth = depth;
        let bytes = encode_image_to_bytes(&image, "tiff", &settings, None, None).unwrap();
        let mut decoder = tiff::decoder::Decoder::new(Cursor::new(&bytes)).unwrap();
        assert_eq!(decoder.dimensions().unwrap(), (7, 3));
        assert!(matches!(
            decoder.get_tag(Tag::XResolution).unwrap(),
            tiff::decoder::ifd::Value::Rational(300, 1)
        ));
        assert!(matches!(
            decoder.get_tag(Tag::YResolution).unwrap(),
            tiff::decoder::ifd::Value::Rational(300, 1)
        ));
        assert_eq!(decoder.get_tag_u32(Tag::ResolutionUnit).unwrap(), 2);
        assert_eq!(
            decoder.get_tag_u8_vec(Tag::IccProfile).unwrap(),
            SRGB_ICC_PROFILE
        );
        let decoded = image::load_from_memory(&bytes).unwrap();
        match depth {
            TiffBitDepth::Eight => assert_eq!(decoded.to_rgb8(), image.to_rgb8()),
            TiffBitDepth::Sixteen => assert_eq!(decoded.to_rgb16(), image.to_rgb16()),
        }
    }
}

#[test]
fn kept_exif_source_density_is_overridden_only_for_supported_formats() {
    let dir = tempfile::tempdir().unwrap();
    let source_path = dir.path().join("source.jpeg");
    let image = photo();
    let mut source = encode_image_to_bytes(&image, "jpeg", &settings(None), None, None).unwrap();
    let mut metadata = Metadata::new();
    metadata.set_tag(ExifTag::XResolution(vec![uR64 {
        nominator: 72,
        denominator: 1,
    }]));
    metadata.set_tag(ExifTag::YResolution(vec![uR64 {
        nominator: 72,
        denominator: 1,
    }]));
    metadata.set_tag(ExifTag::ResolutionUnit(vec![2]));
    metadata
        .write_to_vec(&mut source, FileExtension::JPEG)
        .unwrap();
    fs::write(&source_path, source).unwrap();
    for (format, file_type) in [
        ("jpeg", FileExtension::JPEG),
        (
            "png",
            FileExtension::PNG {
                as_zTXt_chunk: true,
            },
        ),
        ("jxl", FileExtension::JXL),
    ] {
        let mut bytes =
            encode_image_to_bytes(&image, format, &settings(Some(300)), None, None).unwrap();
        let plain_pixels = if format != "jxl" {
            Some(image::load_from_memory(&bytes).unwrap())
        } else {
            None
        };
        export_metadata::write_image_with_metadata(
            &mut bytes,
            source_path.to_str().unwrap(),
            format,
            ExportMetadataPrivacy::gps_only(true),
            &export_metadata::ExportXmp::from_metadata(&ImageMetadata::default()),
            Some(300),
            true,
        )
        .unwrap();
        let metadata = Metadata::new_from_vec(&bytes, file_type).unwrap();
        let expected = if format == "jxl" { 72 } else { 300 };
        assert!(
            matches!(metadata.get_tag(&ExifTag::ResolutionUnit(Vec::new())).next(), Some(ExifTag::ResolutionUnit(value)) if value == &vec![2])
        );
        if format == "jpeg" {
            let offset = bytes.windows(5).position(|part| part == b"JFIF\0").unwrap();
            assert_eq!(bytes[offset + 7], 1);
            assert_eq!(
                u16::from_be_bytes(bytes[offset + 8..offset + 10].try_into().unwrap()),
                300
            );
            assert_eq!(
                u16::from_be_bytes(bytes[offset + 10..offset + 12].try_into().unwrap()),
                300
            );
        }
        assert!(
            matches!(metadata.get_tag(&ExifTag::XResolution(Vec::new())).next(), Some(ExifTag::XResolution(value)) if value[0].nominator == expected && value[0].denominator == 1)
        );
        assert!(
            matches!(metadata.get_tag(&ExifTag::YResolution(Vec::new())).next(), Some(ExifTag::YResolution(value)) if value[0].nominator == expected && value[0].denominator == 1)
        );
        if let Some(pixels) = plain_pixels {
            assert_eq!(image::load_from_memory(&bytes).unwrap(), pixels);
        }
        if format == "png" {
            assert!(png_density(&bytes).is_some());
        }
    }
}

#[test]
fn file_export_keeps_explicit_xmp_and_requested_dpi_without_changing_pixels() {
    let _mode = crate::library::file_ops::card_mode_test_support::CardMode::off();
    let dir = tempfile::tempdir().unwrap();
    let source_path = dir.path().join("source.jpeg");
    let image = photo();
    fs::write(
        &source_path,
        encode_image_to_bytes(&image, "jpeg", &settings(Some(72)), None, None).unwrap(),
    )
    .unwrap();
    let xmp = export_metadata::ExportXmp::from_metadata(&ImageMetadata {
        meta: crate::metadata::sidecar::Meta {
            rating_is_explicit: true,
            ..crate::metadata::sidecar::Meta::from_tags(vec!["Literal &amp; token".to_string()])
        },
        ..Default::default()
    });
    for (format, file_type) in [
        ("jpeg", FileExtension::JPEG),
        (
            "png",
            FileExtension::PNG {
                as_zTXt_chunk: true,
            },
        ),
    ] {
        let mut settings = settings(Some(300));
        settings.keep_metadata = true;
        let expected = image::load_from_memory(
            &encode_image_to_bytes(&image, format, &settings, None, None).unwrap(),
        )
        .unwrap();
        let output = dir.path().join(format!("output.{format}"));
        save_image_with_metadata(
            &image,
            None,
            &output,
            source_path.to_str().unwrap(),
            &xmp,
            &settings,
        )
        .unwrap();
        let bytes = fs::read(&output).unwrap();
        assert_eq!(image::load_from_memory(&bytes).unwrap(), expected);
        let metadata = Metadata::new_from_vec(&bytes, file_type).unwrap();
        assert!(matches!(
            metadata.get_tag(&ExifTag::XResolution(Vec::new())).next(),
            Some(ExifTag::XResolution(value))
                if value[0].nominator == 300 && value[0].denominator == 1
        ));
        let mut decoder = image::ImageReader::open(&output)
            .unwrap()
            .with_guessed_format()
            .unwrap()
            .into_decoder()
            .unwrap();
        let packet = String::from_utf8(decoder.xmp_metadata().unwrap().unwrap()).unwrap();
        assert_eq!(crate::metadata::xmp_dom::metadata(&packet).rating, Some(0));
        assert_eq!(
            crate::metadata::xmp::extract_xmp_tags(&packet),
            vec!["Literal &amp; token"]
        );
    }
}

#[test]
fn omitted_dpi_and_unsupported_formats_keep_existing_behavior_and_invalid_dpi_is_rejected() {
    let mut json = serde_json::to_value(settings(None)).unwrap();
    json.as_object_mut().unwrap().remove("dpi");
    assert!(
        serde_json::from_value::<ExportSettings>(json.clone())
            .unwrap()
            .dpi
            .is_none()
    );
    for invalid in [
        serde_json::json!(0),
        serde_json::json!(-1),
        serde_json::json!(65536),
        serde_json::json!(300.5),
    ] {
        json["dpi"] = invalid;
        assert!(serde_json::from_value::<ExportSettings>(json.clone()).is_err());
    }
    let mut invalid = settings(None);
    invalid.dpi = Some(0);
    assert!(encode_image_to_bytes(&photo(), "png", &invalid, None, None).is_err());
    let image = DynamicImage::ImageRgb8(photo().to_rgb8());
    for format in ["jxl", "webp"] {
        assert_eq!(
            encode_image_to_bytes(&image, format, &settings(None), None, None).unwrap(),
            encode_image_to_bytes(&image, format, &settings(Some(300)), None, None).unwrap()
        );
    }
}

#[test]
fn avif_follows_the_quality_and_keeps_its_files_at_the_default() {
    let photo = DynamicImage::ImageRgb8(ImageBuffer::from_fn(64, 48, |x, y| {
        let grain = (x * 7919 + y * 104_729) % 61;
        image::Rgb([
            (x * 3 + grain) as u8,
            (y * 4 + grain) as u8,
            (grain * 4) as u8,
        ])
    }));
    let at = |quality: u8| {
        let mut settings = settings(None);
        settings.jpeg_quality = quality;
        encode_image_to_bytes(&photo, "avif", &settings, None, None).unwrap()
    };
    let mut before = Cursor::new(Vec::new());
    photo.write_to(&mut before, ImageFormat::Avif).unwrap();

    assert_eq!(at(90), before.into_inner());
    assert!(at(40).len() < at(90).len());
    assert!(at(90).len() < at(100).len());
    // The encoder panics below 1; `--quality 0` is the lowest there is.
    assert_eq!(at(0), at(1));
}
