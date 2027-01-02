//! Best, Fast and Okeinla save the denoised sensor data as a new DNG. "Match camera" is fitted to
//! the preview the camera stored in the raw, so the DNG needs that preview to look like its
//! original. The fit itself comes along too (`rapidroom_copied_match`). The preview also gives the
//! library and other apps a thumbnail.
use crate::decode::image_loader::safe_embedded_preview;
use crate::decode::rapidroom_copied_match;
use crate::decode::raw_processing::MATCH_PREVIEW_SIZE;
use crate::render::geometry::apply_orientation;
use image::DynamicImage;
use image::codecs::jpeg::JpegEncoder;
use rawler::Orientation;

const JPEG_QUALITY: u8 = 95;
/// Enough for the library's thumbnails, which are made from a preview of at least 1216 px.
const MAX_SIDE: u32 = 2048;

const BYTE: u16 = 1;
const SHORT: u16 = 3;
const LONG: u16 = 4;
const ORIENTATION: u16 = 274;
const SUB_IFDS: u16 = 330;

/// `dng` with the camera's preview from `source`, or unchanged when there is none. Everything
/// already in the DNG keeps its place; only the main directory is written again at the end, with
/// a pointer to the preview.
pub(super) fn with_camera_preview(dng: Vec<u8>, source: &[u8]) -> Vec<u8> {
    // The smallest preview of at least this size, or else the largest one.
    let preview = safe_embedded_preview(source, "", Some(MAX_SIDE))
        .filter(|preview| preview.width().max(preview.height()) >= MATCH_PREVIEW_SIZE);
    let note = || rapidroom_copied_match::note_of(source);
    match preview.and_then(|preview| append_preview(&dng, preview, note())) {
        Some(with_preview) => with_preview,
        None => dng,
    }
}

fn append_preview(dng: &[u8], preview: DynamicImage, note: Option<Vec<u8>>) -> Option<Vec<u8>> {
    let u16_at = |at: usize| Some(u16::from_le_bytes(*dng.get(at..)?.first_chunk()?));
    let u32_at = |at: usize| Some(u32::from_le_bytes(*dng.get(at..)?.first_chunk()?));
    if dng.get(..4)? != b"II*\0" {
        return None;
    }
    let root = u32_at(4)? as usize;
    let count = usize::from(u16_at(root)?);
    let entries = dng
        .get(root + 2..root + 2 + count * 12)?
        .as_chunks::<12>()
        .0;
    let tag = |entry: &[u8; 12]| u16::from_le_bytes([entry[0], entry[1]]);
    if entries.iter().any(|entry| tag(entry) == SUB_IFDS) {
        return None;
    }
    let orientation = entries
        .iter()
        .find(|entry| tag(entry) == ORIENTATION)
        .map_or(1, |entry| entry[8]);
    let next = u32_at(root + 2 + count * 12)?;

    let preview = if preview.width().max(preview.height()) > MAX_SIDE {
        preview.thumbnail(MAX_SIDE, MAX_SIDE)
    } else {
        preview
    };
    // The preview arrives upright; readers turn it by the DNG's orientation again.
    let turned = match orientation {
        6 => 8,
        8 => 6,
        other => other,
    };
    let preview = apply_orientation(
        preview,
        Orientation::from_u16(turned.into()).unwrap_or(Orientation::Normal),
    )
    .into_rgb8();
    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(&mut jpeg, JPEG_QUALITY)
        .encode_image(&preview)
        .ok()?;

    let mut out = dng.to_vec();
    let append = |out: &mut Vec<u8>, bytes: &[u8]| {
        if out.len() % 2 == 1 {
            out.push(0);
        }
        let at = u32::try_from(out.len()).ok()?;
        out.extend_from_slice(bytes);
        u32::try_from(out.len()).ok()?;
        Some(at)
    };
    let jpeg_at = append(&mut out, &jpeg)?;
    let bits_at = append(&mut out, &[8, 0, 8, 0, 8, 0])?;
    let mut preview_tags = vec![
        entry(254, LONG, 1, 1), // NewSubfileType: preview
        entry(256, LONG, 1, preview.width()),
        entry(257, LONG, 1, preview.height()),
        entry(258, SHORT, 3, bits_at),
        entry(259, SHORT, 1, 7), // Compression: JPEG
        entry(262, SHORT, 1, 6), // Photometric: YCbCr
        entry(273, LONG, 1, jpeg_at),
        entry(277, SHORT, 1, 3),
        entry(278, LONG, 1, preview.height()),
        entry(279, LONG, 1, u32::try_from(jpeg.len()).ok()?),
        entry(284, SHORT, 1, 1),
        entry(50970, LONG, 1, 2), // PreviewColorSpace: sRGB
    ];
    if let Some(note) = note {
        let at = append(&mut out, &note)?;
        let note = entry(
            rapidroom_copied_match::TAG,
            BYTE,
            u32::try_from(note.len()).ok()?,
            at,
        );
        preview_tags.insert(preview_tags.len() - 1, note);
    }
    let preview_ifd = directory(&preview_tags, 0);
    let preview_at = append(&mut out, &preview_ifd)?;
    let mut entries = entries.to_vec();
    let place = entries.partition_point(|entry| tag(entry) < SUB_IFDS);
    entries.insert(place, entry(SUB_IFDS, LONG, 1, preview_at));
    let root_at = append(&mut out, &directory(&entries, next))?;
    out[4..8].copy_from_slice(&root_at.to_le_bytes());
    Some(out)
}

fn entry(tag: u16, kind: u16, count: u32, value: u32) -> [u8; 12] {
    let mut entry = [0; 12];
    entry[..2].copy_from_slice(&tag.to_le_bytes());
    entry[2..4].copy_from_slice(&kind.to_le_bytes());
    entry[4..8].copy_from_slice(&count.to_le_bytes());
    entry[8..].copy_from_slice(&value.to_le_bytes());
    entry
}

fn directory(entries: &[[u8; 12]], next: u32) -> Vec<u8> {
    let mut bytes = (entries.len() as u16).to_le_bytes().to_vec();
    bytes.extend_from_slice(entries.as_flattened());
    bytes.extend_from_slice(&next.to_le_bytes());
    bytes
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::ai::tree_denoise::write_dng;
    use crate::decode::camera_match::CameraMatch;
    use crate::decode::image_loader::embedded_raw_preview;
    use crate::decode::raw_processing::read_camera_match;
    use rawler::cfa::CFA;
    use rawler::decoders::{Camera, RawDecodeParams, RawMetadata};
    use rawler::dng::DngCompression;
    use rawler::rawimage::{
        BlackLevel, CFAConfig, RawImage, RawImageData, RawPhotometricInterpretation, WhiteLevel,
    };
    use rawler::rawsource::RawSource;

    const W: usize = 960;
    const H: usize = 640;

    /// Soft coloured patches from deep shadow to near white, in white-balanced camera RGB.
    fn scene(x: usize, y: usize) -> [f32; 3] {
        let (u, v) = (x as f32 / W as f32, y as f32 / H as f32);
        let light = (0.02 + 0.6 * u) * (0.6 + 0.4 * (9.0 * v).sin() * (7.0 * u).cos());
        [
            light * (0.9 + 0.2 * (5.0 * v).sin()),
            light,
            light * (0.9 + 0.2 * (6.0 * u).cos()),
        ]
    }

    /// The JPEG look of the made-up camera: a gain and its own contrast curve.
    fn camera_jpeg() -> DynamicImage {
        DynamicImage::ImageRgb8(image::RgbImage::from_fn(W as u32, H as u32, |x, y| {
            image::Rgb(scene(x as usize, y as usize).map(|value| {
                let value = (value * 1.7).min(1.0).powf(1.15);
                (crate::render::color_space::srgb_encode(value) * 255.0) as u8
            }))
        }))
    }

    fn camera() -> Camera {
        let mut camera = Camera::new();
        camera.cfa = CFA::new("RGGB");
        camera.make = "SONY".into();
        camera.model = "ILCE-7CM2".into();
        camera.color_matrix.insert(
            rawler::imgop::xyz::Illuminant::D65,
            vec![
                0.7374, -0.2389, -0.0551, -0.5435, 1.3162, 0.2519, -0.1006, 0.1795, 0.6552,
            ],
        );
        camera
    }

    /// `noise` is what the denoiser took out.
    fn mosaic(noise: f32) -> RawImage {
        let camera = camera();
        let cfa = RawPhotometricInterpretation::Cfa(CFAConfig::new_from_camera(&camera));
        let mut raw = RawImage::new(
            camera,
            rawler::pixarray::PixU16::new_with(vec![0; W * H], W, H),
            1,
            [1.0, 1.0, 1.0, f32::NAN],
            cfa,
            Some(BlackLevel::new(&[512u16; 4], 2, 2, 1)),
            Some(WhiteLevel::new(vec![16383])),
            false,
        );
        let sample = |i: usize| {
            let (x, y) = (i % W, i / W);
            let grain = ((i * 7919 % 101) as f32 / 50.0 - 1.0) * noise;
            512.0 + (scene(x, y)[x % 2 + y % 2] + grain) * (16383.0 - 512.0)
        };
        raw.data = RawImageData::Float((0..W * H).map(sample).collect());
        raw
    }

    fn dng(raw: &RawImage, orientation: u16, compression: DngCompression) -> Vec<u8> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sensor.dng");
        let metadata = RawMetadata {
            exif: rawler::exif::Exif {
                orientation: Some(orientation),
                ..Default::default()
            },
            make: raw.clean_make.clone(),
            model: raw.clean_model.clone(),
            lens: None,
            unique_image_id: None,
            rating: None,
        };
        write_dng(&path, raw, &metadata, compression, None).unwrap();
        std::fs::read(path).unwrap()
    }

    /// The camera's file: noisy sensor data and its own JPEG.
    pub(in crate::ai) fn original(orientation: u16) -> Vec<u8> {
        original_in_light([1.0; 3], orientation)
    }

    /// The same under a light that the camera's white balance has to take out with these gains.
    pub(in crate::ai) fn original_in_light([r, g, b]: [f32; 3], orientation: u16) -> Vec<u8> {
        let mut raw = mosaic(0.02);
        raw.wb_coeffs = [r, g, b, f32::NAN];
        let dng = dng(&raw, orientation, DngCompression::Uncompressed);
        let upright = apply_orientation(camera_jpeg(), Orientation::from_u16(orientation).unwrap());
        append_preview(&dng, upright, None).unwrap()
    }

    fn assert_same_look(original: &CameraMatch, copy: &CameraMatch) {
        for agx in [false, true] {
            let (a, b) = (original.color(agx), copy.color(agx));
            assert!((a.exposure - b.exposure).abs() < 0.05, "{a:?} {b:?}");
        }
        for scene in [0.01f32, 0.05, 0.18, 0.4, 0.8] {
            let (a, b) = (
                original.encoded(scene * original.basic.exposure.exp2()),
                copy.encoded(scene * copy.basic.exposure.exp2()),
            );
            assert!((a - b).abs() < 0.015, "{scene}: {a} {b}");
        }
    }

    #[test]
    fn best_and_fast_copies_keep_the_camera_match() {
        let source = original(1);
        let look = read_camera_match(&source).expect("the original has a camera match");
        let denoised = dng(&mosaic(0.0), 1, DngCompression::Uncompressed);
        assert!(read_camera_match(&denoised).is_none());
        let copy = with_camera_preview(denoised, &source);
        assert_eq!(read_camera_match(&copy), Some(look));
    }

    #[test]
    fn a_copy_without_a_usable_note_is_fitted_again() {
        let source = original(1);
        let look = read_camera_match(&source).unwrap();
        let denoised = dng(&mosaic(0.0), 1, DngCompression::Uncompressed);
        let mut copy = with_camera_preview(denoised, &source);
        let note = b"camera match 1";
        let at = copy.windows(note.len()).position(|w| w == note).unwrap();
        copy[at + note.len() - 1] = b'0';
        let fitted = read_camera_match(&copy).unwrap();
        assert_ne!(fitted, look);
        assert_same_look(&look, &fitted);
    }

    /// The picture a camera saves with a double exposure or an effect can be another one.
    #[test]
    fn a_copy_of_a_raw_without_a_match_gets_none_either() {
        // Too noisy to line up with the camera's picture, which its copy would do.
        let noisy = dng(&mosaic(40.0), 1, DngCompression::Uncompressed);
        let source = append_preview(&noisy, camera_jpeg(), None).unwrap();
        assert!(read_camera_match(&source).is_none());
        let denoised = dng(&mosaic(0.0), 1, DngCompression::Uncompressed);
        let fitted = append_preview(&denoised, camera_jpeg(), None).unwrap();
        assert!(read_camera_match(&fitted).is_some());
        let copy = with_camera_preview(denoised, &source);
        assert!(read_camera_match(&copy).is_none());
        assert!(safe_embedded_preview(&copy, "", Some(1)).is_some());
    }

    #[test]
    fn a_damaged_note_is_not_used() {
        let denoised = dng(&mosaic(0.0), 1, DngCompression::Uncompressed);
        let with_note = |note: Vec<u8>| {
            read_camera_match(&append_preview(&denoised, camera_jpeg(), Some(note)).unwrap())
        };
        let source = original(1);
        let look = read_camera_match(&source).unwrap();
        let note = String::from_utf8(rapidroom_copied_match::note_of(&source).unwrap()).unwrap();
        assert_eq!(with_note(note.clone().into()), Some(look));
        let fitted = with_note(Vec::new()).unwrap();
        assert_ne!(fitted, look);

        let start = &note[..note.find('{').unwrap()];
        let changed = |change: &dyn Fn(&mut CameraMatch)| {
            let mut look = look;
            change(&mut look);
            format!("{start}{}", serde_json::to_string(&look).unwrap())
        };
        let exposure = format!("\"exposure\":{}", look.basic.exposure);
        assert!(note.contains(&exposure));
        for damaged in [
            note[..note.len() - 1].to_string(),
            note.replace(&exposure, "\"exposure\":1e300"),
            note.replace(&exposure, "\"exposure\":1e999"),
            changed(&|look| look.agx.exposure = f32::NAN),
            changed(&|look| look.agx.exposure = -40.0),
            changed(&|look| look.basic.matrix[1][2] = 1e20),
            changed(&|look| look.curve[4] = 2.0),
            changed(&|look| look.curve[15] = 0.0),
        ] {
            assert_eq!(with_note(damaged.clone().into()), Some(fitted), "{damaged}");
        }
        let mut broken_text = note.into_bytes();
        *broken_text.last_mut().unwrap() = 0xff;
        assert_eq!(with_note(broken_text), Some(fitted));
    }

    /// Copies hold the numbers of the version they were made with.
    #[test]
    fn a_new_way_to_fit_needs_a_new_number_in_the_note() {
        let look = read_camera_match(&original(1)).unwrap();
        let fitted = [
            look.basic.exposure,
            look.agx.exposure,
            look.curve[7],
            look.curve[9],
            look.curve[11],
        ];
        let version_1 = [0.29928, 0.23968, 0.26163, 0.55395, 1.0];
        assert!(
            fitted
                .iter()
                .zip(version_1)
                .all(|(a, b)| (a - b).abs() < 0.002),
            "{fitted:?}: if the fit changed on purpose, count up NOTE in rapidroom_copied_match.rs"
        );
    }

    #[test]
    fn okeinla_copies_keep_the_camera_match() {
        let source = original(1);
        let look = read_camera_match(&source).unwrap();
        let mut linear = mosaic(0.0);
        linear.cpp = 3;
        linear.data = RawImageData::Float((0..W * H).flat_map(|i| scene(i % W, i / W)).collect());
        linear.photometric = RawPhotometricInterpretation::LinearRaw;
        linear.blacklevel = BlackLevel::zero(1, 1, 3);
        linear.whitelevel = WhiteLevel::new(vec![1; 3]);
        let denoised = dng(&linear, 1, DngCompression::Deflate);
        let copy = with_camera_preview(denoised, &source);
        assert_eq!(read_camera_match(&copy), Some(look));
    }

    #[test]
    fn the_sensor_data_stays_and_the_preview_is_upright() {
        for orientation in [1u16, 3, 6, 8] {
            let source = original(orientation);
            let denoised = dng(&mosaic(0.0), orientation, DngCompression::Uncompressed);
            let copy = with_camera_preview(denoised.clone(), &source);
            // Only the pointer to the main directory differs in what was there before.
            assert_eq!(copy[8..denoised.len()], denoised[8..]);

            let shown = |bytes: &[u8]| {
                embedded_raw_preview(bytes, "", MATCH_PREVIEW_SIZE)
                    .unwrap()
                    .into_rgb8()
            };
            let (a, b) = (shown(&source), shown(&copy));
            assert_eq!(a.dimensions(), b.dimensions());
            let difference = a
                .as_raw()
                .iter()
                .zip(b.as_raw())
                .map(|(a, b)| a.abs_diff(*b) as u64)
                .sum::<u64>() as f64
                / a.as_raw().len() as f64;
            assert!(difference < 2.0, "orientation {orientation}: {difference}");

            let raw = |bytes: &[u8]| {
                let source = RawSource::new_from_slice(bytes);
                let decoder = crate::decode::rapidroom_raw_size::get_decoder(&source).unwrap();
                let params = RawDecodeParams::default();
                let metadata = decoder.raw_metadata(&source, &params).unwrap();
                let raw = decoder.raw_image(&source, &params, false).unwrap();
                (
                    raw.data.as_f32().into_owned(),
                    metadata.exif.orientation,
                    raw.camera.model.clone(),
                )
            };
            assert!(raw(&copy) == raw(&denoised));
        }
    }

    #[test]
    fn a_source_without_a_preview_leaves_the_dng_alone() {
        let denoised = dng(&mosaic(0.0), 1, DngCompression::Uncompressed);
        assert_eq!(
            with_camera_preview(denoised.clone(), b"no preview"),
            denoised
        );
        assert_eq!(
            with_camera_preview(b"not a dng".to_vec(), &original(1)),
            b"not a dng"
        );
    }

    /// A camera file with two previews, `sides` px on their long side.
    fn with_two_previews(sides: [u32; 2]) -> Vec<u8> {
        let word = |bytes: &[u8], at: usize| {
            u32::from_le_bytes(*bytes[at..].first_chunk().unwrap()) as usize
        };
        let sub_ifds = |bytes: &[u8]| {
            let root = word(bytes, 4);
            let count = usize::from(u16::from_le_bytes([bytes[root], bytes[root + 1]]));
            (0..count)
                .map(|n| root + 2 + n * 12)
                .find(|at| bytes[*at..at + 2] == SUB_IFDS.to_le_bytes())
                .unwrap()
        };
        let mut file = dng(&mosaic(0.02), 1, DngCompression::Uncompressed);
        let mut previews = Vec::new();
        for side in sides {
            let height = side * H as u32 / W as u32;
            let filter = image::imageops::FilterType::Triangle;
            let preview = camera_jpeg().resize_exact(side, height, filter);
            file = append_preview(&file, preview, None).unwrap();
            let at = sub_ifds(&file);
            previews.extend_from_slice(&file[at + 8..at + 12]);
            // An unused tag, so that the next preview can be added.
            file[at..at + 2].copy_from_slice(&(SUB_IFDS + 1).to_le_bytes());
        }
        file = append_preview(&file, camera_jpeg(), None).unwrap();
        let at = sub_ifds(&file);
        file[at + 4] = 2;
        let list = (file.len() as u32).to_le_bytes();
        file[at + 8..at + 12].copy_from_slice(&list);
        file.extend_from_slice(&previews);
        file
    }

    #[test]
    fn the_copy_gets_a_preview_the_library_can_use() {
        let denoised = dng(&mosaic(0.0), 1, DngCompression::Uncompressed);
        // The camera's order varies.
        for (sides, expected) in [
            ([600, 1800], 1800),
            ([1800, 600], 1800),
            ([600, 3000], MAX_SIDE),
            ([500, 900], 900),
        ] {
            let source = with_two_previews(sides);
            let size = |bytes: &[u8], min: u32| {
                let preview = safe_embedded_preview(bytes, "", Some(min)).unwrap();
                preview.width().max(preview.height())
            };
            assert_eq!(size(&source, 480), *sides.iter().min().unwrap());
            let copy = with_camera_preview(denoised.clone(), &source);
            assert_eq!(size(&copy, 1), expected, "{sides:?}");
            let look = read_camera_match(&source).unwrap();
            assert_eq!(read_camera_match(&copy), Some(look));
        }
    }

    /// Real raws, rewritten the way Best and Fast do without running the model:
    /// `RAPIDROOM_CROP_CORPUS=<folder> cargo test --lib real_copies_keep -- --nocapture`.
    #[test]
    fn real_copies_keep_the_camera_match() {
        let Ok(corpus) = std::env::var("RAPIDROOM_CROP_CORPUS") else {
            return;
        };
        for entry in std::fs::read_dir(corpus).unwrap() {
            let path = entry.unwrap().path();
            if !path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("arw"))
            {
                continue;
            }
            let bytes = std::fs::read(&path).unwrap();
            let source = RawSource::new_from_slice(&bytes);
            let decoder = crate::decode::rapidroom_raw_size::get_decoder(&source).unwrap();
            let params = RawDecodeParams::default();
            let mut raw = decoder.raw_image(&source, &params, false).unwrap();
            raw.data = RawImageData::Float(raw.data.as_f32().into_owned());
            let metadata = decoder.raw_metadata(&source, &params).unwrap();
            let dir = tempfile::tempdir().unwrap();
            let out = dir.path().join("sensor.dng");
            write_dng(&out, &raw, &metadata, DngCompression::Uncompressed, None).unwrap();
            let copy = with_camera_preview(std::fs::read(out).unwrap(), &bytes);
            println!("{}", path.display());
            assert_eq!(read_camera_match(&bytes), read_camera_match(&copy));
            let preview = safe_embedded_preview(&copy, "", Some(1)).unwrap();
            assert!(preview.width().max(preview.height()) >= 1216);
        }
    }
}
