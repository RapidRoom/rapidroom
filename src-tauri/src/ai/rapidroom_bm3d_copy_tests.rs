//! #1186: a BM3D copy of a raw is a raw itself, so every edit works on it as on its original.
use super::*;
use crate::ai::denoise_preview::{tests::original_in_light, with_camera_preview};
use crate::app::settings::AppSettings;
use crate::decode::as_shot::{AsShot, as_shot_from_bytes};
use crate::decode::rapidroom_raw_size::get_decoder;
use crate::decode::raw_processing::LinearCopy;

const LIGHT: [f32; 3] = [2.1, 1.0, 1.6];

/// What the editor and the exports work on, without the decoder's own colour noise reduction.
fn decode(bytes: &[u8], path: &Path) -> (Rgb32FImage, AsShot) {
    let path = path.to_string_lossy();
    let settings = AppSettings {
        raw_preprocessing_color_nr: Some(0.0),
        ..Default::default()
    };
    let image = load_base_image_from_bytes(bytes, &path, false, &settings, None).unwrap();
    (image.into_rgb32f(), as_shot_from_bytes(&path, bytes))
}

#[test]
fn a_bm3d_copy_holds_the_same_light_as_its_original() {
    let dir = tempfile::tempdir().unwrap();
    for orientation in [1, 3, 6, 8] {
        let source = original_in_light(LIGHT, orientation);
        let (before, shot) = decode(&source, &dir.path().join(format!("raw-{orientation}.dng")));
        let above_white = before.iter().filter(|value| **value > 1.05).count();
        assert!(above_white > 1000, "nothing above white: {above_white}");

        let copy = LinearCopy::of(&source).unwrap();
        let dng = with_camera_preview(copy.write(before.clone()).unwrap(), &source);
        let (after, copied) = decode(&dng, &dir.path().join(format!("copy-{orientation}.dng")));
        assert_eq!(after.dimensions(), before.dimensions());
        for (a, b) in after.iter().zip(before.iter()) {
            assert!(
                (a - b).abs() <= 0.002 * b.max(0.5),
                "{orientation}: {a} {b}"
            );
        }
        // White balance in Kelvin and camera profiles start from the same point.
        let (a, b) = (copied.white_balance, shot.white_balance);
        assert!((a.temperature - b.temperature).abs() < 5.0, "{a:?} {b:?}");
        assert!((a.tint - b.tint).abs() < 0.5, "{a:?} {b:?}");
        assert_eq!(copied.camera.unwrap().id, shot.camera.unwrap().id);
        assert!(copied.camera_match.is_some() && shot.camera_match.is_some());
    }
}

/// BM3D works on brightness and colour, so cutting its result at white changes the colour of light
/// above white, and adding the cut part per channel does not bring it back.
#[test]
fn coloured_light_above_white_keeps_its_colour() {
    for light in [
        [2.0f32, 1.6, 1.2],
        [3.0, 2.0, 0.8],
        [0.6, 0.9, 1.6],
        [0.4, 0.3, 0.2],
    ] {
        let patch = Rgb32FImage::from_pixel(48, 48, Rgb(light));
        let kept = bm3d_denoise(&patch, 0.5, f32::INFINITY, None).unwrap();
        for (a, b) in kept.get_pixel(24, 24).0.iter().zip(light) {
            assert!(
                (a - b).abs() < 0.01,
                "{light:?}: {:?}",
                kept.get_pixel(24, 24)
            );
        }
        let finished = bm3d_denoise(&patch, 0.5, 1.0, None).unwrap();
        assert!(finished.iter().all(|value| *value <= 1.0));
    }
}

#[test]
fn a_raw_without_its_cameras_colours_keeps_the_developed_copy() {
    // The camera has balanced this one already.
    assert!(LinearCopy::of(&original_in_light([1.0; 3], 1)).is_none());
    assert!(LinearCopy::of(b"not a raw").is_none());
}

#[test]
fn a_batch_saves_what_bm3d_made_of_a_raw() {
    let save = |output: DenoisedOutput| {
        let unused = || Err("not a sensor method".to_string());
        prepare_output_for_save(
            DenoiseModels::Basic,
            |_, _, _| unused(),
            |_| unused(),
            |_| Ok(output),
        )
        .unwrap()
    };
    assert_eq!(save(DenoisedOutput::Raw(vec![1])).extension(true), "dng");
    let developed = DenoisedOutput::Image(DynamicImage::new_rgb32f(2, 2));
    assert_eq!(save(developed).extension(true), "tiff");
}

/// Canon's Auto Lighting Optimizer, Fuji's DR200 and the like: the raw starts brighter.
#[test]
fn a_copy_remembers_how_much_the_camera_underexposed() {
    use crate::decode::baseline_exposure::note_for_copy;
    let dir = tempfile::tempdir().unwrap();
    let source = original_in_light(LIGHT, 1);
    let preserved = |bytes: &[u8]| {
        let shot = crate::decode::raw_processing::read_as_shot(bytes).unwrap();
        shot.exposure
    };
    assert_eq!(preserved(&source).highlight_preservation, 0.0);
    assert!(note_for_copy(preserved(&source)).is_none());

    let raw_source = rawler::rawsource::RawSource::new_from_slice(&source);
    let decoder = get_decoder(&raw_source).unwrap();
    let params = rawler::decoders::RawDecodeParams::default();
    let raw = decoder.raw_image(&raw_source, &params, false).unwrap();
    let metadata = decoder.raw_metadata(&raw_source, &params).unwrap();
    for (name, value) in [("canon", 0.33f32), ("fuji", 2.0)] {
        let mut exposure = preserved(&source);
        exposure.highlight_preservation = value;
        let path = dir.path().join(format!("{name}.dng"));
        crate::ai::tree_denoise::write_dng(
            &path,
            &raw,
            &metadata,
            rawler::dng::DngCompression::Uncompressed,
            note_for_copy(exposure),
        )
        .unwrap();
        let noted = with_camera_preview(fs::read(&path).unwrap(), &source);
        assert_eq!(preserved(&noted).highlight_preservation, value);
        // A copy of a copy keeps it.
        let (before, _) = decode(&noted, &path);
        let again = LinearCopy::of(&noted).unwrap();
        let again = again.write(before).unwrap();
        assert_eq!(preserved(&again).highlight_preservation, value);
    }
}

/// Best, Fast and Okeinla (#1189).
#[test]
fn a_denoised_copy_from_the_cache_remembers_it_too() {
    use crate::ai::tree_denoise::{cached_copy, write_dng};
    use crate::decode::baseline_exposure::note_for_copy;
    use rawler::dng::DngCompression::Uncompressed;
    let dir = tempfile::tempdir().unwrap();
    let plain = original_in_light(LIGHT, 1);
    let raw_source = rawler::rawsource::RawSource::new_from_slice(&plain);
    let decoder = get_decoder(&raw_source).unwrap();
    let params = rawler::decoders::RawDecodeParams::default();
    let raw = decoder.raw_image(&raw_source, &params, false).unwrap();
    let metadata = decoder.raw_metadata(&raw_source, &params).unwrap();
    let exposure = |bytes: &[u8]| {
        crate::decode::raw_processing::read_as_shot(bytes)
            .unwrap()
            .exposure
    };
    let written = |name: &str, note| {
        let path = dir.path().join(name);
        write_dng(&path, &raw, &metadata, Uncompressed, note).unwrap();
        fs::read(path).unwrap()
    };
    let mut saved_highlights = exposure(&plain);
    saved_highlights.highlight_preservation = 0.5;
    let underexposed = written("source.dng", note_for_copy(saved_highlights));

    let cache = dir.path().join("cache");
    let job = DenoiseJob::testing();
    let settings = serde_json::json!({"model": "fast"});
    let copy = |source: &[u8], denoise: &dyn Fn() -> anyhow::Result<rawler::RawImage>| {
        let identity = settings.clone();
        cached_copy(
            source,
            &cache,
            identity,
            &metadata,
            Uncompressed,
            &job,
            denoise,
        )
    };
    // A photo without it: the cached copies of older versions still count, and nothing is added.
    let first = copy(&plain, &|| Ok(raw.clone())).unwrap();
    let old_key = blake3::hash(&serde_json::to_vec(&settings).unwrap()).to_hex();
    assert_eq!(first, cache.join(old_key.as_str()).join("sensor.dng"));
    assert_eq!(fs::read(&first).unwrap(), written("plain.dng", None));
    // With it, an older cached copy is not taken, as it would come out darker.
    let path = copy(&underexposed, &|| Ok(raw.clone())).unwrap();
    assert_ne!(path, first);
    let copied = with_camera_preview(fs::read(&path).unwrap(), &plain);
    assert_eq!(exposure(&copied).highlight_preservation, 0.5);
    let again = copy(&underexposed, &|| Err(anyhow::anyhow!("denoised again"))).unwrap();
    assert_eq!(again, path);
}

/// Colour noise reduction on red and blue that are not aligned yet hides the lens's shift from the
/// measurement made when the copy is opened (#672).
#[test]
fn red_blue_alignment_and_colour_noise_are_left_to_the_copy() {
    use crate::adjustments::rapidroom_lateral_ca::LateralCa;
    let mut settings = AppSettings {
        decode_lateral_ca: Some(LateralCa::IDENTITY),
        ..Default::default()
    };
    for_linear_copy(&mut settings);
    assert!(settings.decode_lateral_ca.is_none());
    assert_eq!(settings.raw_preprocessing_color_nr, Some(0.0));
}

/// Some programs (darktable) show the margin the crop hides, so it must not be black.
#[test]
fn the_margin_around_the_crop_repeats_the_edge() {
    use rawler::imgop::{Dim2, Point, Rect};
    let dir = tempfile::tempdir().unwrap();
    let params = rawler::decoders::RawDecodeParams::default();
    let source = original_in_light(LIGHT, 1);
    let raw_source = rawler::rawsource::RawSource::new_from_slice(&source);
    let decoder = get_decoder(&raw_source).unwrap();
    let mut raw = decoder.raw_image(&raw_source, &params, false).unwrap();
    let crop = Rect::new(Point::new(8, 6), Dim2::new(raw.width - 20, raw.height - 16));
    raw.crop_area = Some(crop);
    let path = dir.path().join("margin.dng");
    crate::ai::tree_denoise::write_dng(
        &path,
        &raw,
        &decoder.raw_metadata(&raw_source, &params).unwrap(),
        rawler::dng::DngCompression::Uncompressed,
        None,
    )
    .unwrap();
    let source = fs::read(&path).unwrap();
    let (light, _) = decode(&source, &path);
    assert_eq!(
        light.dimensions(),
        (crop.d.w as u32, crop.d.h as u32),
        "the picture is the crop"
    );

    let copy = LinearCopy::of(&source).unwrap().write(light).unwrap();
    let copy = rawler::rawsource::RawSource::new_from_slice(&copy);
    let copy = get_decoder(&copy)
        .unwrap()
        .raw_image(&copy, &params, false)
        .unwrap();
    assert_eq!((copy.width, copy.height), (raw.width, raw.height));
    assert_eq!(copy.crop_area, Some(crop));
    let data = copy.data.as_f32();
    let at = |x: usize, y: usize| &data[(y * copy.width + x) * 3..][..3];
    let (right, bottom) = (crop.p.x + crop.d.w - 1, crop.p.y + crop.d.h - 1);
    for y in 0..copy.height {
        for x in 0..copy.width {
            let inside = at(x.clamp(crop.p.x, right), y.clamp(crop.p.y, bottom));
            assert_eq!(at(x, y), inside, "{x} {y}");
        }
    }
    assert!(at(0, 0).iter().any(|value| *value > 0.0));
}

/// The start of a Sony raw: its maker and the lens's distortion on an APS-C crop (11 knots).
fn sony_raw(maker: &[u8; 5], samples: [i16; 16]) -> Vec<u8> {
    let mut bytes = b"II\x2a\0\x08\0\0\0\x02\0".to_vec();
    for (tag, kind, count, at) in [(0x010f_u16, 2_u16, 5_u32, 38_u32), (0x7037, 8, 17, 44)] {
        bytes.extend(tag.to_le_bytes());
        bytes.extend(kind.to_le_bytes());
        bytes.extend(count.to_le_bytes());
        bytes.extend(at.to_le_bytes());
    }
    bytes.extend([0; 4]);
    bytes.extend(maker);
    bytes.push(0);
    bytes.extend(11_i16.to_le_bytes());
    bytes.extend(samples.iter().flat_map(|sample| sample.to_le_bytes()));
    bytes
}

/// Auto lens correction bends a copy of a Sony raw as it bends the raw (#1206).
#[test]
fn a_copy_of_a_sony_raw_is_corrected_with_the_cameras_own_table() {
    use crate::ai::tree_denoise::{cached_copy, write_dng};
    use crate::render::geometry::get_geometry_params_from_json;
    use rawler::dng::DngCompression::Uncompressed;
    let dir = tempfile::tempdir().unwrap();
    let plain = original_in_light(LIGHT, 1);
    let raw_source = rawler::rawsource::RawSource::new_from_slice(&plain);
    let decoder = get_decoder(&raw_source).unwrap();
    let params = rawler::decoders::RawDecodeParams::default();
    let raw = decoder.raw_image(&raw_source, &params, false).unwrap();
    let metadata = decoder.raw_metadata(&raw_source, &params).unwrap();
    let used = |name: &str| {
        let path = dir.path().join(name);
        let auto =
            serde_json::json!({"lensCorrectionMode": "auto", "cameraLensCorrectionVersion": 3});
        let geometry = get_geometry_params_from_json(&path.to_string_lossy(), &auto);
        geometry
            .sony_distortion
            .map(|table| (table, geometry.sony_knots))
    };
    let correction = |name: &str, bytes: &[u8]| {
        let path = dir.path().join(name);
        fs::write(&path, bytes).unwrap();
        fs::write(
            crate::metadata::exif_processing::get_rrexif_path(&path),
            r#"{"Make":"SONY"}"#,
        )
        .unwrap();
        used(name)
    };
    let samples = [
        9, 0, -25, -57, -106, -164, -234, -313, -401, -491, -584, 0, 0, 0, 0, 0,
    ];
    let cache = dir.path().join("cache");
    let copy_of = |source: &[u8]| {
        let made = cached_copy(
            source,
            &cache,
            serde_json::json!({"model": "fast"}),
            &metadata,
            Uncompressed,
            &DenoiseJob::testing(),
            || Ok(raw.clone()),
        );
        fs::read(made.unwrap()).unwrap()
    };

    let sony = sony_raw(b"SONY\0", samples);
    assert_eq!(correction("original.ARW", &sony), Some((samples, 11)));
    let copy = copy_of(&sony);
    let shown = with_camera_preview(copy.clone(), &plain);
    assert_eq!(correction("copy.dng", &shown), Some((samples, 11)));
    // A copy that another program holds for a moment is read again (#1260).
    fs::copy(dir.path().join("copy.dng"), dir.path().join("held.dng")).unwrap();
    let other_program = fs::File::open(dir.path().join("held.dng")).unwrap();
    other_program.lock().unwrap();
    assert_eq!(used("held.dng"), None);
    other_program.unlock().unwrap();
    assert_eq!(used("held.dng"), Some((samples, 11)));
    // BM3D, and a copy of a copy.
    let (light, _) = decode(&copy, &dir.path().join("light.dng"));
    let again = LinearCopy::of(&copy).unwrap().write(light).unwrap();
    assert_eq!(correction("again.dng", &again), Some((samples, 11)));
    assert_eq!(
        correction("cached-again.dng", &copy_of(&copy)),
        Some((samples, 11))
    );

    // A copy of an older version has no table, and the copies of other photos do not change.
    let old = dir.path().join("old.dng");
    write_dng(&old, &raw, &metadata, Uncompressed, None).unwrap();
    let old = fs::read(old).unwrap();
    assert_eq!(correction("old-copy.dng", &old), None);
    assert_eq!(copy_of(&sony_raw(b"SONX\0", samples)), old);
    // A table that folds the picture over is no more used than in the raw.
    let broken = sony_raw(b"SONY\0", std::array::from_fn(|i| [0, -16000][i % 2]));
    assert_eq!(correction("broken.ARW", &broken), None);
    assert_eq!(copy_of(&broken), old);
}

/// A later version can add a line to the note of a copy, and a broken line bends nothing.
#[test]
fn a_note_can_hold_several_lines_and_broken_ones_are_left_out() {
    use crate::decode::baseline_exposure::{note_of, sony_distortion_in_copy};
    let dir = tempfile::tempdir().unwrap();
    let plain = original_in_light(LIGHT, 1);
    let raw_source = rawler::rawsource::RawSource::new_from_slice(&plain);
    let decoder = get_decoder(&raw_source).unwrap();
    let params = rawler::decoders::RawDecodeParams::default();
    let raw = decoder.raw_image(&raw_source, &params, false).unwrap();
    let metadata = decoder.raw_metadata(&raw_source, &params).unwrap();
    let noted = |lines: &str| {
        let note = format!("RapidRoom\0{lines}").into_bytes();
        let path = dir.path().join("noted.dng");
        let compression = rawler::dng::DngCompression::Uncompressed;
        crate::ai::tree_denoise::write_dng(&path, &raw, &metadata, compression, Some(note))
            .unwrap();
        fs::read(path).unwrap()
    };
    let read = |copy: &[u8]| {
        let shot = crate::decode::raw_processing::read_as_shot(copy).unwrap();
        let samples = sony_distortion_in_copy(copy).map(|table| table.samples[..3].to_vec());
        (shot.exposure.highlight_preservation, samples)
    };
    let (highlights, table) = ("highlight preservation 0.5", "sony distortion 9 0 -25");
    let both = (0.5, Some(vec![9, 0, -25]));
    let several = noted(&format!("{table}\nsomething new 1 2\n{highlights}"));
    assert_eq!(read(&several), both);
    let again = String::from_utf8(note_of(&several).unwrap()).unwrap();
    assert_eq!(again, format!("RapidRoom\0{highlights}\n{table}"));
    assert_eq!(read(&noted(&format!("{highlights}\n{table}"))), both);

    for broken in [
        "9",
        "9 x",
        "0 40000",
        "0 -16000 0 -16000",
        "1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17",
    ] {
        let copy = noted(&format!("{highlights}\nsony distortion {broken}"));
        assert_eq!(read(&copy), (0.5, None), "{broken}");
    }
}
