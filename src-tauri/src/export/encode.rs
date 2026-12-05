use crate::export::gain_map;
use crate::export::settings::{ExportSettings, HdrOutput, TiffBitDepth};
use crate::metadata::tiff_metadata::{TiffSamples, encode_tiff_with_metadata};
use crate::metadata::{exif_processing, export_metadata};
use crate::render::color_space::OutputColorSpace;
use crate::render::hdr::REFERENCE_WHITE_NITS;
use image::codecs::jpeg::{JpegEncoder, PixelDensity};
use image::codecs::png::PngEncoder;
use image::{DynamicImage, GenericImageView, GrayImage, ImageEncoder, ImageFormat};
use jxl_encoder::{
    CIExy, ColorEncoding, CustomPrimaries, ImageMetadata, LosslessConfig, LossyConfig, PixelLayout,
    Primaries, TransferFunction,
    api::{calibrated_jxl_quality, quality_to_distance},
};
use rayon::prelude::*;
use std::collections::HashMap;
#[cfg(not(target_os = "android"))]
use std::fs;
use std::io::Cursor;
use std::path::Path;

pub(crate) fn write_export_bytes(
    path: &Path,
    bytes: &[u8],
    overwrite: bool,
) -> std::io::Result<()> {
    crate::export::atomic_export::write(path, bytes, overwrite)
}

pub fn set_timestamps_from_exif(src: &Path, dst: &Path) {
    let capture_dt = exif_processing::get_creation_date_from_path(src);

    if capture_dt.timestamp() <= 0 {
        let now = filetime::FileTime::now();
        if let Err(e) = filetime::set_file_times(dst, now, now) {
            log::warn!("Could not set timestamps on '{}': {}", dst.display(), e);
        }
        return;
    }

    let ft = filetime::FileTime::from_unix_time(
        capture_dt.timestamp(),
        capture_dt.timestamp_subsec_nanos(),
    );
    if let Err(e) = filetime::set_file_times(dst, ft, ft) {
        log::warn!("Could not set timestamps on '{}': {}", dst.display(), e);
    }
}

pub fn save_image_with_metadata(
    image: &DynamicImage,
    hdr: Option<&DynamicImage>,
    output_path: &std::path::Path,
    source_path_str: &str,
    export_xmp: &export_metadata::ExportXmp,
    export_settings: &ExportSettings,
) -> Result<(), String> {
    save_image_with_metadata_and_shifts(
        image,
        hdr,
        output_path,
        source_path_str,
        export_xmp,
        export_settings,
        None,
    )
}

pub fn save_image_with_metadata_and_shifts(
    image: &DynamicImage,
    hdr: Option<&DynamicImage>,
    output_path: &std::path::Path,
    source_path_str: &str,
    export_xmp: &export_metadata::ExportXmp,
    export_settings: &ExportSettings,
    capture_shifts: Option<&HashMap<String, i32>>,
) -> Result<(), String> {
    let extension = output_path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_lowercase();

    let is_srgb = export_settings.color_space_for(&extension) == OutputColorSpace::Srgb;
    let capture_year = crate::library::capture_dates::effective_capture_year(
        Path::new(source_path_str),
        capture_shifts,
    );
    let tiff_metadata =
        if export_settings.keep_metadata && matches!(extension.as_str(), "tif" | "tiff") {
            export_metadata::collect_metadata_from_source_with_year(
                source_path_str,
                export_settings.strip_gps,
                Some(image.dimensions()),
                is_srgb,
                capture_year,
            )
        } else {
            None
        };

    let mut image_bytes =
        encode_image_to_bytes(image, &extension, export_settings, tiff_metadata.as_ref())?;

    if export_settings.keep_metadata {
        export_metadata::write_image_with_metadata_and_year(
            &mut image_bytes,
            source_path_str,
            &extension,
            export_settings.strip_gps,
            export_xmp,
            export_settings.dpi,
            is_srgb,
            capture_year,
        )?;
    }

    if let Some(hdr) = hdr {
        image_bytes = gain_map::attach(
            &image_bytes,
            image,
            hdr,
            export_settings.color_space_for(&extension),
            export_settings.jpeg_quality,
        )?;
    }

    #[cfg(target_os = "android")]
    {
        let file_name = output_path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| "Missing Android export file name".to_string())?;
        crate::platform::android::save_image_bytes_to_android_gallery(
            file_name,
            mime_type_for_extension(&extension),
            &image_bytes,
        )?;
    }

    #[cfg(not(target_os = "android"))]
    {
        if let Some(parent) = output_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Failed to create folder '{}': {}", parent.display(), e))?;
        }
        write_export_bytes(
            output_path,
            &image_bytes,
            export_settings.allows_overwrite(),
        )
        .map_err(|e| format!("Failed to write file to '{}': {}", output_path.display(), e))?;
    }

    Ok(())
}

#[cfg(target_os = "android")]
pub fn mime_type_for_extension(extension: &str) -> &'static str {
    match extension {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "gif" => "image/gif",
        "tif" | "tiff" => "image/tiff",
        "jxl" => "image/jxl",
        _ => "application/octet-stream",
    }
}

fn jxl_color_encoding(space: OutputColorSpace) -> ColorEncoding {
    let rgb = space.rgb();
    let xy = |point: glam::DVec2| CIExy {
        x: point.x,
        y: point.y,
    };
    let custom = |gamma: f32| ColorEncoding {
        gamma: Some(1.0 / gamma),
        ..ColorEncoding::with_custom_white_point_and_primaries(
            xy(rgb.white),
            CustomPrimaries {
                red: xy(rgb.primaries[0]),
                green: xy(rgb.primaries[1]),
                blue: xy(rgb.primaries[2]),
            },
        )
    };
    match space {
        OutputColorSpace::Srgb => ColorEncoding::srgb(),
        OutputColorSpace::DisplayP3 => ColorEncoding::display_p3(),
        OutputColorSpace::Rec2020 => ColorEncoding {
            primaries: Primaries::Bt2100,
            transfer_function: TransferFunction::Bt709,
            ..ColorEncoding::srgb()
        },
        OutputColorSpace::AdobeRgb => custom(563.0 / 256.0),
        OutputColorSpace::ProPhotoRgb => custom(1.8),
    }
}

fn encode_hdr_jxl(image: &DynamicImage, quality: u8) -> Result<Vec<u8>, String> {
    const ENCODER_WHITE_NITS: f32 = 255.0;
    const MIN_DISTANCE: f32 = 0.1;

    let (width, height) = image.dimensions();
    let (mut samples, channels, layout) = if image.color().has_alpha() {
        (image.to_rgba32f().into_raw(), 4, PixelLayout::RgbaLinearF32)
    } else {
        (image.to_rgb32f().into_raw(), 3, PixelLayout::RgbLinearF32)
    };
    let curve = OutputColorSpace::Rec2020.curve();
    let absolute = REFERENCE_WHITE_NITS / ENCODER_WHITE_NITS;
    samples.par_chunks_exact_mut(channels).for_each(|pixel| {
        for sample in &mut pixel[..3] {
            *sample = curve.decode(sample.max(0.0)) * absolute;
        }
    });
    let peak_nits = samples
        .par_chunks_exact(channels)
        .map(|pixel| pixel[0].max(pixel[1]).max(pixel[2]))
        .reduce(|| absolute, f32::max)
        * ENCODER_WHITE_NITS;

    let distance = quality_to_distance(calibrated_jxl_quality(f32::from(quality)));
    let metadata = ImageMetadata::new().with_intensity_target(peak_nits);
    LossyConfig::new(distance.max(MIN_DISTANCE))
        .encode_request(width, height, layout)
        .with_color_encoding(ColorEncoding::bt2100_pq())
        .with_metadata(&metadata)
        .encode(bytemuck::cast_slice(&samples))
        .map_err(|e| format!("Failed to encode HDR JXL: {}", e))
}

#[cfg(test)]
pub(crate) const SRGB_ICC_PROFILE: &[u8] = include_bytes!("../../icc/sRGB-v2-magic.icc");

pub fn encode_image_to_bytes(
    image: &DynamicImage,
    output_format: &str,
    export_settings: &ExportSettings,
    tiff_metadata: Option<&little_exif::metadata::Metadata>,
) -> Result<Vec<u8>, String> {
    let jpeg_quality = export_settings.jpeg_quality;
    let tiff_bit_depth = export_settings.tiff_bit_depth;
    let dpi = export_settings.dpi;
    if dpi == Some(0) {
        return Err("DPI must be between 1 and 65535".to_string());
    }
    let color_space = export_settings.color_space_for(output_format);
    let mut image_bytes = Vec::new();
    let mut cursor = Cursor::new(&mut image_bytes);

    match output_format.to_lowercase().as_str() {
        "jxl" if export_settings.hdr_output(output_format) == Some(HdrOutput::Pq) => {
            return encode_hdr_jxl(image, jpeg_quality);
        }
        "jxl" => {
            let (width, height) = image.dimensions();
            let has_alpha = image.color().has_alpha();
            let (pixels, layout, linear_layout) = if has_alpha {
                let pixels = image.to_rgba8().into_raw();
                (pixels, PixelLayout::Rgba8, PixelLayout::RgbaLinearF32)
            } else {
                let pixels = image.to_rgb8().into_raw();
                (pixels, PixelLayout::Rgb8, PixelLayout::RgbLinearF32)
            };
            let channels = layout.bytes_per_pixel();
            let metadata = match color_space {
                OutputColorSpace::Srgb => ImageMetadata::new(),
                _ => ImageMetadata::new().with_icc_profile(color_space.icc_profile()),
            };

            let jxl_data = if jpeg_quality == 100 {
                LosslessConfig::new()
                    .with_tree_learning(false)
                    .encode_request(width, height, layout)
                    .with_metadata(&metadata)
                    .encode(&pixels)
                    .map_err(|e| format!("Failed to encode lossless JXL: {}", e))?
            } else {
                let jxl_quality = calibrated_jxl_quality(jpeg_quality as f32);
                let config = LossyConfig::new(quality_to_distance(jxl_quality));

                if color_space == OutputColorSpace::Srgb {
                    config.encode_request(width, height, layout).encode(&pixels)
                } else {
                    let to_linear_srgb = color_space.linear_srgb_decoder();
                    let mut linear = vec![0.0f32; pixels.len()];
                    linear
                        .par_chunks_exact_mut(channels)
                        .zip(pixels.par_chunks_exact(channels))
                        .for_each(|(linear, encoded)| {
                            let rgb = to_linear_srgb([encoded[0], encoded[1], encoded[2]]);
                            linear[..3].copy_from_slice(&rgb);
                            if let Some(alpha) = encoded.get(3) {
                                linear[3] = f32::from(*alpha) / 255.0;
                            }
                        });
                    config
                        .encode_request(width, height, linear_layout)
                        .with_color_encoding(jxl_color_encoding(color_space))
                        .encode(bytemuck::cast_slice(&linear))
                }
                .map_err(|e| format!("Failed to encode lossy JXL: {}", e))?
            };

            return Ok(jxl_data);
        }
        "webp" => {
            let encoder = webp::Encoder::from_image(image)
                .map_err(|_| "Failed to create WebP encoder".to_string())?;
            let mut webp_data = encoder.encode(jpeg_quality as f32).to_vec();
            if color_space != OutputColorSpace::Srgb {
                export_metadata::embed_webp_icc(&mut webp_data, color_space.icc_profile());
            }
            return Ok(webp_data);
        }
        "jpg" | "jpeg" => {
            let mut encoder = JpegEncoder::new_with_quality(&mut cursor, jpeg_quality);
            encoder
                .set_icc_profile(color_space.icc_profile().to_vec())
                .map_err(|e| e.to_string())?;
            if let Some(dpi) = dpi {
                encoder.set_pixel_density(PixelDensity::dpi(dpi));
            }
            match image {
                DynamicImage::ImageRgba8(rgba) => encoder.encode_image(rgba),
                DynamicImage::ImageRgb8(rgb) => encoder.encode_image(rgb),
                other => encoder.encode_image(&other.to_rgb8()),
            }
            .map_err(|e| e.to_string())?;
        }
        "png" => {
            let converted;
            let image_to_encode = if image.as_rgb32f().is_some() {
                converted = DynamicImage::ImageRgb16(image.to_rgb16());
                &converted
            } else {
                image
            };

            let mut encoder = PngEncoder::new(&mut cursor);
            encoder
                .set_icc_profile(color_space.icc_profile().to_vec())
                .map_err(|e| e.to_string())?;
            image_to_encode
                .write_with_encoder(encoder)
                .map_err(|e| e.to_string())?;
        }
        "tif" | "tiff" => {
            let samples = match tiff_bit_depth {
                TiffBitDepth::Eight => TiffSamples::Eight,
                TiffBitDepth::Sixteen => TiffSamples::Sixteen,
            };
            return encode_tiff_with_metadata(
                image,
                samples,
                tiff_metadata,
                Some(color_space.icc_profile()),
                export_settings.dpi,
            );
        }
        "avif" => {
            image
                .write_to(&mut cursor, image::ImageFormat::Avif)
                .map_err(|e| e.to_string())?;
        }
        _ => return Err(format!("Unsupported file format: {}", output_format)),
    };
    if output_format.eq_ignore_ascii_case("png")
        && let Some(dpi) = dpi
    {
        insert_png_phys_chunk(&mut image_bytes, dpi);
    }
    Ok(image_bytes)
}

pub(crate) fn encode_grayscale_to_png(bitmap: &GrayImage) -> Result<Vec<u8>, String> {
    let mut buf = Vec::new();
    let mut cursor = Cursor::new(&mut buf);
    bitmap
        .write_to(&mut cursor, ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    Ok(buf)
}

pub(crate) fn encode_mask_alpha_to_png(
    image: &GrayImage,
    dpi: Option<u16>,
) -> Result<Vec<u8>, String> {
    if dpi == Some(0) {
        return Err("DPI must be between 1 and 65535".to_string());
    }
    let mut bytes = encode_grayscale_to_png(image)?;
    if let Some(dpi) = dpi {
        insert_png_phys_chunk(&mut bytes, dpi);
    }
    Ok(bytes)
}

fn insert_png_phys_chunk(image_bytes: &mut Vec<u8>, dpi: u16) {
    const IHDR_END: usize = 33;
    if image_bytes.len() < IHDR_END
        || &image_bytes[..8] != b"\x89PNG\r\n\x1a\n"
        || &image_bytes[12..16] != b"IHDR"
    {
        return;
    }
    let pixels_per_meter = (f64::from(dpi) / 0.0254).round() as u32;
    let mut data = Vec::with_capacity(9);
    data.extend_from_slice(&pixels_per_meter.to_be_bytes());
    data.extend_from_slice(&pixels_per_meter.to_be_bytes());
    data.push(1);
    export_metadata::insert_png_chunk(image_bytes, b"pHYs", &data);
}

#[cfg(test)]
mod dpi_tests {
    use super::*;
    use crate::metadata::sidecar::ImageMetadata;
    use image::{ImageBuffer, ImageDecoder};
    use little_exif::{
        exif_tag::ExifTag, filetype::FileExtension, metadata::Metadata, rational::uR64,
    };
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
            let plain = encode_image_to_bytes(&image, format, &settings(None), None).unwrap();
            for dpi in [1, 300, 65535] {
                let bytes =
                    encode_image_to_bytes(&image, format, &settings(Some(dpi)), None).unwrap();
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
            let bytes = encode_image_to_bytes(&image, "tiff", &settings, None).unwrap();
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
        let mut source = encode_image_to_bytes(&image, "jpeg", &settings(None), None).unwrap();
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
                encode_image_to_bytes(&image, format, &settings(Some(300)), None).unwrap();
            let plain_pixels = if format != "jxl" {
                Some(image::load_from_memory(&bytes).unwrap())
            } else {
                None
            };
            export_metadata::write_image_with_metadata(
                &mut bytes,
                source_path.to_str().unwrap(),
                format,
                true,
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
            encode_image_to_bytes(&image, "jpeg", &settings(Some(72)), None).unwrap(),
        )
        .unwrap();
        let xmp = export_metadata::ExportXmp::from_metadata(&ImageMetadata {
            rating_is_explicit: true,
            tags: Some(vec!["Literal &amp; token".to_string()]),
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
                &encode_image_to_bytes(&image, format, &settings, None).unwrap(),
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
        assert!(encode_image_to_bytes(&photo(), "png", &invalid, None).is_err());
        let image = DynamicImage::ImageRgb8(photo().to_rgb8());
        for format in ["jxl", "webp"] {
            assert_eq!(
                encode_image_to_bytes(&image, format, &settings(None), None).unwrap(),
                encode_image_to_bytes(&image, format, &settings(Some(300)), None).unwrap()
            );
        }
    }
}
