//! #1186: a BM3D copy of a raw is a raw itself, so every edit works on it as on its original.
use super::*;
use crate::ai::denoise_preview::{tests::original_in_light, with_camera_preview};
use crate::app::settings::AppSettings;
use crate::decode::as_shot::{AsShot, as_shot_from_bytes};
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
        // BM3D itself ends at white.
        let mut denoised = before.clone();
        denoised.iter_mut().for_each(|v| *v = v.clamp(0.0, 1.0));

        let copy = LinearCopy::of(&source).unwrap();
        let dng = with_camera_preview(copy.write(denoised, &before).unwrap(), &source);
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
    let decoder = rawler::get_decoder(&raw_source).unwrap();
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
        let again = again.write(before.clone(), &before).unwrap();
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
    let decoder = rawler::get_decoder(&raw_source).unwrap();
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
