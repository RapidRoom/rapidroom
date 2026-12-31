use super::*;
use crate::export::encode::encode_image_to_bytes;
use crate::export::settings::{ExportSettings, render_output_precision};
use crate::render::gpu::processor::RenderOutputPrecision;
use image::ImageBuffer;
use std::io::Cursor;

const WIDE: [OutputColorSpace; 4] = [
    OutputColorSpace::DisplayP3,
    OutputColorSpace::AdobeRgb,
    OutputColorSpace::ProPhotoRgb,
    OutputColorSpace::Rec2020,
];

fn settings(extra: serde_json::Value) -> ExportSettings {
    let mut value = serde_json::json!({
        "jpegQuality": 100, "keepMetadata": false, "stripGps": true,
        "resize": null, "filenameTemplate": null, "watermark": null,
    });
    value
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    serde_json::from_value(value).unwrap()
}

/// Low bytes differ from high bytes almost everywhere, so an 8-bit step
/// anywhere on the way shows.
fn photo(alpha: bool) -> DynamicImage {
    let value = |x: u32, y: u32, c: u32| ((x * 1009 + y * 3571 + c * 17011 + 77) % 65536) as u16;
    if alpha {
        DynamicImage::ImageRgba16(ImageBuffer::from_fn(37, 29, |x, y| {
            image::Rgba([0, 1, 2, 3].map(|c| value(x, y, c)))
        }))
    } else {
        DynamicImage::ImageRgb16(ImageBuffer::from_fn(37, 29, |x, y| {
            image::Rgb([0, 1, 2].map(|c| value(x, y, c)))
        }))
    }
}

/// Smooth colours that every output space holds, for lossy files.
fn gradient() -> DynamicImage {
    DynamicImage::ImageRgb16(ImageBuffer::from_fn(96, 64, |x, y| {
        image::Rgb([
            (12000 + x * 300) as u16,
            (15000 + y * 400) as u16,
            (20000 + (x + y) * 150) as u16,
        ])
    }))
}

fn decode(bytes: &[u8]) -> DynamicImage {
    let decoder = jxl_oxide::integration::JxlDecoder::new(Cursor::new(bytes)).unwrap();
    DynamicImage::from_decoder(decoder).unwrap()
}

/// The profile stored in the file. A decoder may render with one of its own.
fn stored_icc(bytes: &[u8]) -> Option<Vec<u8>> {
    let jxl = jxl_oxide::JxlImage::builder()
        .read(Cursor::new(bytes))
        .unwrap();
    jxl.original_icc().map(<[u8]>::to_vec)
}

fn header_bits(bytes: &[u8]) -> u32 {
    let jxl = jxl_oxide::JxlImage::builder()
        .read(Cursor::new(bytes))
        .unwrap();
    jxl.image_header().metadata.bit_depth.bits_per_sample()
}

/// The decoded colours as linear sRGB. Asking for that leaves the file's profile out
/// of it: decoders differ in what they do with one in a lossy file.
fn decode_linear(bytes: &[u8]) -> Vec<f32> {
    let mut jxl = jxl_oxide::JxlImage::builder()
        .read(Cursor::new(bytes))
        .unwrap();
    jxl.request_color_encoding(jxl_oxide::EnumColourEncoding::srgb_linear(
        jxl_oxide::RenderingIntent::Relative,
    ));
    let frame = jxl.render_frame(0).unwrap();
    frame.image_all_channels().buf().to_vec()
}

fn encode(image: &DynamicImage, format: &str, settings: &ExportSettings) -> Vec<u8> {
    encode_image_to_bytes(image, format, settings, None, None).unwrap()
}

#[test]
fn lossless_16_bit_holds_the_pixels_of_a_16_bit_tiff() {
    for space in [OutputColorSpace::Srgb].into_iter().chain(WIDE) {
        let settings = settings(serde_json::json!({
            "jxlBitDepth": 16, "tiffBitDepth": 16, "colorSpace": space,
        }));
        for alpha in [false, true] {
            let image = photo(alpha);
            let jxl = encode(&image, "jxl", &settings);
            let tiff = image::load_from_memory(&encode(&image, "tiff", &settings)).unwrap();
            let decoded = decode(&jxl);
            assert_eq!(header_bits(&jxl), 16, "{space:?} alpha {alpha}");
            assert_eq!(
                decoded.to_rgb16(),
                tiff.to_rgb16(),
                "{space:?} alpha {alpha}"
            );
            if alpha {
                assert_eq!(decoded.to_rgba16(), image.to_rgba16(), "{space:?}");
            }
            if space != OutputColorSpace::Srgb {
                assert_eq!(
                    stored_icc(&jxl).as_deref(),
                    Some(space.icc_profile()),
                    "{space:?}"
                );
            }
        }
    }
}

fn mean_difference(a: &[f32], b: &[f32]) -> f32 {
    assert_eq!(a.len(), b.len());
    a.iter().zip(b).map(|(a, b)| (a - b).abs()).sum::<f32>() / a.len() as f32
}

fn lossy(space: OutputColorSpace, depth: u8) -> Vec<u8> {
    let settings = settings(serde_json::json!({
        "jxlBitDepth": depth, "jpegQuality": 95, "colorSpace": space,
    }));
    encode(&gradient(), "jxl", &settings)
}

#[test]
fn lossy_16_bit_says_16_bits_and_keeps_the_colours_of_the_source() {
    let jxl = lossy(OutputColorSpace::Srgb, 16);
    assert_eq!(header_bits(&jxl), 16);
    assert!(matches!(decode(&jxl), DynamicImage::ImageRgb16(_)));
    let curve = OutputColorSpace::Srgb.curve();
    let expected: Vec<f32> = gradient()
        .to_rgb32f()
        .iter()
        .map(|&v| curve.decode(v))
        .collect();
    let error = mean_difference(&decode_linear(&jxl), &expected);
    assert!(error < 0.006, "mean linear error {error}");
}

/// The colours of `gradient`, taken to be in `space`, as linear sRGB.
fn gradient_in_linear_srgb(space: OutputColorSpace) -> Vec<f32> {
    let (matrix, curve) = (space.srgb_matrix(), space.curve());
    gradient()
        .to_rgb32f()
        .pixels()
        .flat_map(|p| {
            let rgb = glam::Vec3::from_array(p.0.map(|v| curve.decode(v)));
            (matrix * rgb).to_array()
        })
        .collect()
}

#[test]
fn lossy_wide_gamut_keeps_the_colours_of_the_source() {
    for space in WIDE {
        for depth in [8, 16] {
            let jxl = lossy(space, depth);
            assert_eq!(header_bits(&jxl), u32::from(depth), "{space:?}");
            assert_eq!(
                matches!(decode(&jxl), DynamicImage::ImageRgb16(_)),
                depth == 16,
                "{space:?}"
            );
            let error = mean_difference(&decode_linear(&jxl), &gradient_in_linear_srgb(space));
            assert!(
                error < 0.006,
                "{space:?} {depth} bit: mean linear error {error}"
            );
        }
    }
}

#[test]
fn the_wide_gamut_encoder_matches_the_public_api_at_8_bits() {
    let image = gradient().to_rgb8();
    for space in WIDE {
        let curve = space.curve();
        let linear: Vec<f32> = image
            .iter()
            .map(|&v| curve.decode(f32::from(v) / 255.0))
            .collect();
        let color = under_d65(space, crate::export::encode::jxl_color_encoding(space));
        for distance in [0.3f32, 2.0] {
            let ours =
                encode_wide_gamut((96, 64), &linear, None, distance, color.clone(), false).unwrap();
            let public = LossyConfig::new(distance)
                .encode_request(96, 64, PixelLayout::RgbLinearF32)
                .with_color_encoding(color.clone())
                .encode(bytemuck::cast_slice(&linear))
                .unwrap();
            assert!(ours == public, "{space:?} at distance {distance}");
        }
    }
}

#[test]
fn settings_without_the_choice_stay_8_bit() {
    let old = settings(serde_json::json!({}));
    assert_eq!(old.jxl_bit_depth, JxlBitDepth::Eight);
    assert_eq!(header_bits(&encode(&photo(false), "jxl", &old)), 8);
    assert_eq!(
        render_output_precision("jxl", &old),
        RenderOutputPrecision::EightBit
    );
    let sixteen = settings(serde_json::json!({ "jxlBitDepth": 16 }));
    assert_eq!(
        render_output_precision("jxl", &sixteen),
        RenderOutputPrecision::SixteenBit
    );
    assert_eq!(
        render_output_precision("png", &sixteen),
        RenderOutputPrecision::EightBit
    );
}

#[test]
fn a_preset_and_the_command_line_carry_the_choice() {
    use crate::app::launch_request::{LaunchRequest, parse_launch_args};
    use crate::app::settings::default_export_presets;
    use crate::export::export_recipes::preset_to_export_settings;

    let mut preset = default_export_presets().remove(0);
    let old = preset_to_export_settings(&preset).unwrap();
    assert_eq!(old.jxl_bit_depth, JxlBitDepth::Eight);
    preset.jxl_bit_depth = Some(16);
    let new = preset_to_export_settings(&preset).unwrap();
    assert_eq!(new.jxl_bit_depth, JxlBitDepth::Sixteen);

    let parse = |depth: &str| {
        let args = [
            "export",
            "in.dng",
            "--output",
            "out",
            "--jxl-bit-depth",
            depth,
        ];
        parse_launch_args(&args.map(String::from))
    };
    assert!(matches!(
        parse("16"),
        LaunchRequest::HeadlessExport(session)
            if session.jxl_bit_depth == Some(JxlBitDepth::Sixteen)
    ));
    assert!(matches!(parse("12"), LaunchRequest::InvalidHeadless(_)));
}
