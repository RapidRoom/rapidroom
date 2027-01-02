use crate::export::gain_map;
use crate::export::rapidroom_jxl::{JxlBitDepth, JxlStop};
use crate::export::settings::{ExportSettings, HdrOutput, TiffBitDepth};
use crate::metadata::export_privacy::ExportMetadataPrivacy;
use crate::metadata::tiff_metadata::{TiffSamples, encode_tiff_with_metadata};
use crate::metadata::{exif_processing, export_metadata};
use crate::render::color_space::OutputColorSpace;
use crate::render::hdr::REFERENCE_WHITE_NITS;
use image::codecs::avif::AvifEncoder;
use image::codecs::jpeg::{JpegEncoder, PixelDensity};
use image::codecs::png::PngEncoder;
use image::{DynamicImage, GenericImageView, GrayImage, ImageEncoder, ImageFormat};
use jxl_encoder::{
    CIExy, ColorEncoding, CustomPrimaries, ImageMetadata, LosslessConfig, LossyConfig, PixelLayout,
    Primaries, TransferFunction,
    api::{calibrated_jxl_quality, quality_to_distance},
};
use rayon::prelude::*;
use std::borrow::Cow;
use std::fs;
use std::io::Cursor;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::UNIX_EPOCH;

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
        let now = std::time::SystemTime::now();
        let times = fs::FileTimes::new().set_modified(now).set_accessed(now);
        if let Err(e) = fs::set_times(dst, times) {
            log::warn!("Could not set timestamps on '{}': {}", dst.display(), e);
        }
        return;
    }

    let ft = UNIX_EPOCH
        + std::time::Duration::new(
            capture_dt.timestamp() as u64,
            capture_dt.timestamp_subsec_nanos(),
        );
    let times = fs::FileTimes::new().set_modified(ft).set_accessed(ft);
    if let Err(e) = fs::set_times(dst, times) {
        log::warn!("Could not set timestamps on '{}': {}", dst.display(), e);
    }
}

#[cfg(test)]
pub fn save_image_with_metadata(
    image: &DynamicImage,
    hdr: Option<&DynamicImage>,
    output_path: &std::path::Path,
    source_path_str: &str,
    export_xmp: &export_metadata::ExportXmp,
    export_settings: &ExportSettings,
) -> Result<(), String> {
    save_image_unless_cancelled(
        image,
        hdr,
        output_path,
        source_path_str,
        export_xmp,
        export_settings,
        None,
    )
}

/// The file appears complete or not at all.
pub fn save_image_unless_cancelled(
    image: &DynamicImage,
    hdr: Option<&DynamicImage>,
    output_path: &std::path::Path,
    source_path_str: &str,
    export_xmp: &export_metadata::ExportXmp,
    export_settings: &ExportSettings,
    cancel: Option<&AtomicBool>,
) -> Result<(), String> {
    let extension = output_path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_lowercase();

    let is_srgb = export_settings.color_space_for(&extension) == OutputColorSpace::Srgb
        && export_settings.print_profile.is_none();
    let privacy = ExportMetadataPrivacy::from_settings(export_settings);
    let tiff_metadata =
        export_settings.keep_metadata && matches!(extension.as_str(), "tif" | "tiff");
    let tiff_exif = tiff_metadata
        .then(|| {
            export_metadata::export_exif(
                source_path_str,
                privacy,
                Some(image.dimensions()),
                is_srgb,
                export_xmp,
            )
        })
        .flatten();
    let tiff_xmp = tiff_metadata
        .then(|| export_metadata::export_xmp_packet(source_path_str, privacy, export_xmp))
        .flatten();

    if extension == "jxl" {
        crate::export::rapidroom_jxl::ensure_memory(
            image.dimensions(),
            export_settings.jpeg_quality,
        )?;
    }
    let mut image_bytes = encode_image_unless_cancelled(
        image,
        &extension,
        export_settings,
        tiff_exif.as_ref(),
        tiff_xmp.as_deref(),
        cancel,
    )?;

    if export_settings.keep_metadata {
        export_metadata::write_image_with_metadata(
            &mut image_bytes,
            source_path_str,
            &extension,
            privacy,
            export_xmp,
            export_settings.dpi,
            is_srgb,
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

pub(super) fn jxl_color_encoding(space: OutputColorSpace) -> ColorEncoding {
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

fn encode_hdr_jxl(
    image: &DynamicImage,
    quality: u8,
    cancel: Option<&AtomicBool>,
) -> Result<Vec<u8>, String> {
    const ENCODER_WHITE_NITS: f32 = 255.0;
    const MIN_DISTANCE: f32 = 0.1;

    let (width, height) = image.dimensions();
    let (samples, channels): (Cow<[f32]>, usize) = match image {
        DynamicImage::ImageRgba32F(buffer) => (Cow::Borrowed(buffer.as_raw()), 4),
        DynamicImage::ImageRgb32F(buffer) => (Cow::Borrowed(buffer.as_raw()), 3),
        other if other.color().has_alpha() => (Cow::Owned(other.to_rgba32f().into_raw()), 4),
        other => (Cow::Owned(other.to_rgb32f().into_raw()), 3),
    };
    let curve = OutputColorSpace::Rec2020.curve();
    let absolute = REFERENCE_WHITE_NITS / ENCODER_WHITE_NITS;
    let linear = |sample: f32| curve.decode(sample.max(0.0)) * absolute;
    let peak_nits = samples
        .par_chunks_exact(channels)
        .map(|pixel| linear(pixel[0]).max(linear(pixel[1])).max(linear(pixel[2])))
        .reduce(|| absolute, f32::max)
        * ENCODER_WHITE_NITS;
    let alpha: Option<Vec<u8>> = (channels == 4).then(|| {
        samples
            .par_chunks_exact(4)
            .map(|pixel| (pixel[3].clamp(0.0, 1.0) * 255.0 + 0.5) as u8)
            .collect()
    });

    let distance = quality_to_distance(calibrated_jxl_quality(f32::from(quality)));
    let metadata = ImageMetadata::new().with_intensity_target(peak_nits);
    let stride = width as usize * channels;
    LossyConfig::new(distance.max(MIN_DISTANCE))
        .encode_request(width, height, PixelLayout::RgbLinearF32)
        .with_color_encoding(ColorEncoding::bt2100_pq())
        .with_metadata(&metadata)
        .with_stop(&JxlStop(cancel))
        .encode_rows(
            &|y, row| {
                let pixels = samples[y * stride..][..stride].chunks_exact(channels);
                for (row, pixel) in row.as_chunks_mut::<3>().0.iter_mut().zip(pixels) {
                    row.copy_from_slice(&[0, 1, 2].map(|i| linear(pixel[i])));
                }
            },
            alpha.as_deref(),
        )
        .map_err(|e| format!("Failed to encode HDR JXL: {}", e))
}

#[cfg(test)]
pub(crate) const SRGB_ICC_PROFILE: &[u8] = include_bytes!("../../icc/sRGB-v2-magic.icc");

const AVIF_SPEED: u8 = 4;

/// The slider's default of 90 is the encoder's own default of 80, and 100 is its best.
fn avif_quality(quality: u8) -> u8 {
    match quality.clamp(1, 100) {
        quality @ ..=90 => (u32::from(quality) * 8).div_ceil(9) as u8,
        quality => 80 + (quality - 90) * 2,
    }
}

pub fn encode_image_to_bytes(
    image: &DynamicImage,
    output_format: &str,
    export_settings: &ExportSettings,
    tiff_metadata: Option<&little_exif::metadata::Metadata>,
    tiff_xmp: Option<&str>,
) -> Result<Vec<u8>, String> {
    encode_image_unless_cancelled(
        image,
        output_format,
        export_settings,
        tiff_metadata,
        tiff_xmp,
        None,
    )
}

/// JPEG XL is the slow one and stops in the middle; the other formats finish.
fn encode_image_unless_cancelled(
    image: &DynamicImage,
    output_format: &str,
    export_settings: &ExportSettings,
    tiff_metadata: Option<&little_exif::metadata::Metadata>,
    tiff_xmp: Option<&str>,
    cancel: Option<&AtomicBool>,
) -> Result<Vec<u8>, String> {
    let jpeg_quality = export_settings.jpeg_quality;
    let tiff_bit_depth = export_settings.tiff_bit_depth;
    let dpi = export_settings.dpi;
    if dpi == Some(0) {
        return Err("DPI must be between 1 and 65535".to_string());
    }
    let color_space = export_settings.color_space_for(output_format);
    let converted =
        crate::rapidroom::print_proof::convert_for_export(image, output_format, export_settings)?;
    let (image, icc) = match &converted {
        Some((converted, profile)) => (converted, profile.as_slice()),
        None => (image, color_space.icc_profile()),
    };
    let mut image_bytes = Vec::new();
    let mut cursor = Cursor::new(&mut image_bytes);

    match output_format.to_lowercase().as_str() {
        "jxl" if export_settings.hdr_output(output_format) == Some(HdrOutput::Pq) => {
            return encode_hdr_jxl(image, jpeg_quality, cancel);
        }
        "jxl" if export_settings.jxl_bit_depth == JxlBitDepth::Sixteen => {
            return crate::export::rapidroom_jxl::encode_16_bit(
                image,
                jpeg_quality,
                color_space,
                jxl_color_encoding(color_space),
                cancel,
            );
        }
        "jxl" => {
            let (width, height) = image.dimensions();
            let has_alpha = image.color().has_alpha();
            let (pixels, layout) = if has_alpha {
                (image.to_rgba8().into_raw(), PixelLayout::Rgba8)
            } else {
                (image.to_rgb8().into_raw(), PixelLayout::Rgb8)
            };
            let stop = JxlStop(cancel);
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
                    .with_stop(&stop)
                    .encode(&pixels)
                    .map_err(|e| format!("Failed to encode lossless JXL: {}", e))?
            } else {
                let jxl_quality = calibrated_jxl_quality(jpeg_quality as f32);
                let config = LossyConfig::new(quality_to_distance(jxl_quality));

                if color_space == OutputColorSpace::Srgb {
                    config
                        .encode_request(width, height, layout)
                        .with_stop(&stop)
                        .encode(&pixels)
                } else {
                    // Linear light in the output's own primaries: the encoder
                    // converts from the declared ones to sRGB itself.
                    let curve = color_space.curve();
                    let decoded: [f32; 256] =
                        std::array::from_fn(|value| curve.decode(value as f32 / 255.0));
                    let alpha: Option<Vec<u8>> = has_alpha.then(|| {
                        pixels
                            .chunks_exact(channels)
                            .map(|pixel| pixel[3])
                            .collect()
                    });
                    let stride = width as usize * channels;
                    config
                        .encode_request(width, height, layout)
                        .with_color_encoding(crate::export::rapidroom_jxl::under_d65(
                            color_space,
                            jxl_color_encoding(color_space),
                        ))
                        .with_stop(&stop)
                        .encode_rows(
                            &|y, row| {
                                let pixels = pixels[y * stride..][..stride].chunks_exact(channels);
                                for (row, pixel) in
                                    row.as_chunks_mut::<3>().0.iter_mut().zip(pixels)
                                {
                                    row.copy_from_slice(
                                        &[0, 1, 2].map(|i| decoded[usize::from(pixel[i])]),
                                    );
                                }
                            },
                            alpha.as_deref(),
                        )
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
                .set_icc_profile(icc.to_vec())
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
                .set_icc_profile(icc.to_vec())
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
                tiff_xmp,
                Some(icc),
                export_settings.dpi,
            );
        }
        "avif" => {
            let encoder = AvifEncoder::new_with_speed_quality(
                &mut cursor,
                AVIF_SPEED,
                avif_quality(jpeg_quality),
            );
            image
                .write_with_encoder(encoder)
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
#[path = "rapidroom_encode_dpi_tests.rs"]
mod dpi_tests;
