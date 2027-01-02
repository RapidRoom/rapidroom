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

/// A photo large enough for many tiles, with noise, a clipped patch and a dark one.
fn hdr_photo(width: u32, height: u32) -> DynamicImage {
    DynamicImage::ImageRgba32F(ImageBuffer::from_fn(width, height, |x, y| {
        let grain = ((x * 7919 + y * 104729 + x * y * 31) % 1000) as f32 / 1000.0 - 0.5;
        let wave = (x as f32 / 37.0).sin() * (y as f32 / 53.0).cos();
        if (100..220).contains(&x) && (80..170).contains(&y) {
            return image::Rgba([1.6, 1.6, 1.6, 1.0]);
        }
        let light = 0.35 + 0.3 * wave + 0.06 * grain;
        image::Rgba([light * 1.1, light, light * 0.8 + 0.05, 1.0])
    }))
}

/// `jxl-encoder` as it is on crates.io, as RapidRoom used it before. Ours in `vendor/` must write the same file to the last byte.
fn original(image: &DynamicImage, quality: u8, hdr: bool, depth: u8) -> Vec<u8> {
    use jxl_encoder_original::{
        ColorEncoding, ImageMetadata, LosslessConfig, LossyConfig, PixelLayout,
        calibrated_jxl_quality, quality_to_distance,
    };
    let (width, height) = image.dimensions();
    let distance = quality_to_distance(calibrated_jxl_quality(f32::from(quality)));
    if hdr {
        let curve = OutputColorSpace::Rec2020.curve();
        let mut samples = image.to_rgba32f().into_raw();
        for pixel in samples.as_chunks_mut::<4>().0 {
            for sample in &mut pixel[..3] {
                *sample = curve.decode(sample.max(0.0)) * (203.0 / 255.0);
            }
        }
        let peak = samples
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|pixel| &pixel[..3])
            .fold(203.0f32 / 255.0, |peak, &sample| peak.max(sample));
        return LossyConfig::new(distance.max(0.1))
            .encode_request(width, height, PixelLayout::RgbaLinearF32)
            .with_color_encoding(ColorEncoding::bt2100_pq())
            .with_metadata(&ImageMetadata::new().with_intensity_target(peak * 255.0))
            .encode(bytemuck::cast_slice(&samples))
            .unwrap();
    }
    let (samples, layout) = if depth == 16 {
        let samples = image.to_rgba16().into_raw();
        (bytemuck::cast_slice(&samples).to_vec(), PixelLayout::Rgba16)
    } else {
        (image.to_rgba8().into_raw(), PixelLayout::Rgba8)
    };
    if quality == 100 {
        LosslessConfig::new()
            .with_tree_learning(false)
            .encode_request(width, height, layout)
            .encode(&samples)
            .unwrap()
    } else {
        LossyConfig::new(distance)
            .encode_request(width, height, layout)
            .encode(&samples)
            .unwrap()
    }
}

#[test]
fn the_vendored_encoder_writes_the_files_of_the_original() {
    let image = hdr_photo(1100, 700);
    for (quality, hdr, depth) in [
        (50, true, 8),
        (90, true, 8),
        (100, true, 8),
        (30, false, 8),
        (90, false, 8),
        (90, false, 16),
        (100, false, 8),
        (100, false, 16),
    ] {
        let settings = settings(serde_json::json!({
            "hdr": hdr, "jpegQuality": quality, "jxlBitDepth": depth,
        }));
        assert!(
            encode(&image, "jxl", &settings) == original(&image, quality, hdr, depth),
            "quality {quality}, hdr {hdr}, {depth} bit"
        );
    }
}

#[test]
fn a_cancelled_export_stops_in_the_encoder_and_leaves_no_file() {
    use crate::export::encode::save_image_unless_cancelled;
    use crate::metadata::export_metadata::ExportXmp;
    let _mode = crate::library::file_ops::card_mode_test_support::CardMode::off();
    let image = hdr_photo(1100, 700);
    for extra in [
        serde_json::json!({ "hdr": true, "jpegQuality": 90 }),
        serde_json::json!({ "jpegQuality": 90 }),
        serde_json::json!({ "jpegQuality": 90, "colorSpace": "displayP3" }),
        serde_json::json!({ "jpegQuality": 90, "jxlBitDepth": 16 }),
        serde_json::json!({ "jpegQuality": 90, "jxlBitDepth": 16, "colorSpace": "displayP3" }),
        serde_json::json!({ "jpegQuality": 100 }),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let cancel = AtomicBool::new(true);
        let result = save_image_unless_cancelled(
            &image,
            None,
            &dir.path().join("photo.jxl"),
            "",
            &ExportXmp::from_metadata(&Default::default()),
            &settings(extra.clone()),
            Some(&cancel),
        );
        assert!(result.unwrap_err().contains("cancelled"), "{extra}");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0, "{extra}");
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

/// Cancels at the `after`th question of the encoder.
struct StopAfter {
    asked: std::sync::atomic::AtomicUsize,
    after: usize,
}

impl Stop for StopAfter {
    fn check(&self) -> Result<(), StopReason> {
        if self.asked.fetch_add(1, Ordering::Relaxed) >= self.after {
            Err(StopReason::Cancelled)
        } else {
            Ok(())
        }
    }
}

#[test]
fn the_encoder_asks_often_whether_to_stop_and_then_stops_soon() {
    let pixels = hdr_photo(1100, 700).to_rgb8().into_raw();
    let run = |after| {
        let stop = StopAfter {
            asked: Default::default(),
            after,
        };
        let result = LossyConfig::new(1.0)
            .encode_request(1100, 700, PixelLayout::Rgb8)
            .with_stop(&stop)
            .encode(&pixels);
        (result.is_ok(), stop.asked.into_inner())
    };
    let (finished, asked) = run(usize::MAX);
    assert!(finished);
    assert!(asked > 20, "asked {asked} times");
    for after in [0, asked / 4, asked / 2, asked - 1] {
        assert!(!run(after).0, "cancelled at question {after} of {asked}");
    }
}

#[test]
fn too_little_memory_is_an_error_that_says_what_to_do() {
    let gb = 1u64 << 30;
    assert_eq!(memory_error(3 * gb, 3 * gb), None);
    let error = memory_error(5 * gb / 2, gb).unwrap();
    assert!(
        error.contains("it needs 2.5 GB and 1.0 GB are free"),
        "{error}"
    );
}

#[cfg(target_os = "linux")]
const IN_CHILD: &str = "RAPIDROOM_JXL_MEMORY_CHILD";

/// In processes of their own, because the peak counts all tests that run at the same time.
/// The encoder of crates.io needs twice the planned memory at 24 megapixels and five times at
/// 61, where `RAPIDROOM_JXL_MP=61` measures. Each thread has a tile of its own, so many threads
/// need more.
#[cfg(target_os = "linux")]
#[test]
fn the_encoder_stays_within_the_memory_it_is_planned_with() {
    let Ok(kind) = std::env::var(IN_CHILD) else {
        let name = "the_encoder_stays_within_the_memory_it_is_planned_with";
        let module = module_path!().split_once("::").unwrap().1;
        for (kind, threads) in [("hdr", "8"), ("hdr", "32"), ("lossless", "8")] {
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", &format!("{module}::{name}"), "--nocapture"])
                .env(IN_CHILD, kind)
                .env("RAYON_NUM_THREADS", threads)
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&result.stdout);
            let errors = String::from_utf8_lossy(&result.stderr);
            assert!(result.status.success(), "{text}{errors}");
            assert!(text.contains("1 passed"), "{text}");
            println!("{text}");
        }
        return;
    };
    let kb = |name: &str| -> u64 {
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        let line = status.lines().find_map(|line| line.strip_prefix(name));
        let line = line.unwrap().trim().trim_end_matches(" kB");
        line.parse().unwrap()
    };
    let megapixels = std::env::var("RAPIDROOM_JXL_MP").map_or(12, |mp| mp.parse().unwrap());
    let image = hdr_photo(4000, megapixels * 250);
    let (quality, extra) = if kind == "hdr" {
        (90, serde_json::json!({ "hdr": true, "jpegQuality": 90 }))
    } else {
        (
            100,
            serde_json::json!({ "jpegQuality": 100, "jxlBitDepth": 16 }),
        )
    };
    let before = kb("VmRSS:");
    let started = std::time::Instant::now();
    encode(&image, "jxl", &settings(extra));
    let used = (kb("VmHWM:") - before) << 10;
    let planned = encoder_memory(u64::from(megapixels) * 1_000_000, quality);
    println!(
        "{kind}, {megapixels} MP: {} MB of {} MB planned, {:?}",
        used >> 20,
        planned >> 20,
        started.elapsed()
    );
    assert!(used <= planned, "{used} bytes, {planned} planned");
}
