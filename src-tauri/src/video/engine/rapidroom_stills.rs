use std::path::Path;
use std::sync::Arc;

use image::{DynamicImage, GenericImageView};
use serde_json::Value;

use crate::adjustments::rapidroom_lateral_ca::{self as lateral_ca, LateralCa};
use crate::app::settings::AppSettings;
use crate::app::state::AppState;
use crate::decode::image_loader::{PristineCachePolicy, get_or_decode_pristine};
use crate::library::sidecars::parse_virtual_path;
use crate::render::gpu::compute;
use crate::render::gpu::context::GpuContext;
use crate::render::image_processing::downscale_f32_image;

use super::Cached;
use super::look::animate_look;
use super::transparency::transparent_still;

/// Decode once per alignment, even when clips share the same file.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct SourceKey {
    pub path: String,
    alignment: Option<[u64; 6]>,
}

impl SourceKey {
    pub fn new(path: &str, alignment: Option<LateralCa>) -> Self {
        Self {
            path: path.to_owned(),
            alignment: alignment.map(|ca| ca.key()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct StillKey {
    pub source: SourceKey,
    pub size: (u32, u32),
}

pub(super) fn decode_settings(
    settings: &AppSettings,
    path: &str,
    look: &Value,
    time: f64,
) -> AppSettings {
    // TCA strength can be animated. A keyframe at zero needs an unaligned decode.
    let animated = look["animation"]
        .get("lensTcaAmount")
        .and_then(|_| animate_look(look, time));
    lateral_ca::settings_for(settings, path, animated.as_ref().unwrap_or(look))
}

fn decode(
    state: &AppState,
    settings: &AppSettings,
    source: &Path,
) -> Result<Arc<DynamicImage>, String> {
    get_or_decode_pristine(state, source, settings, None, PristineCachePolicy::Reuse)
        .map(|(image, _, _)| image)
}

pub(super) fn load_still(
    state: &AppState,
    context: &GpuContext,
    settings: &AppSettings,
    path: &str,
    size: (u32, u32),
) -> Result<Cached, String> {
    let source = parse_virtual_path(path).0;
    let image = decode(state, settings, &source)?;
    let alignment = lateral_ca::applied(path, settings.decode_lateral_ca);
    let (slot, transparent) = if let Some(rgba) = transparent_still(&image, &source, size) {
        (
            compute::upload_image(context, &DynamicImage::ImageRgba32F(rgba)),
            true,
        )
    } else if image.dimensions() == size {
        (compute::upload_image(context, &image), false)
    } else {
        let image = downscale_f32_image(&image, size.0, size.1);
        (compute::upload_image(context, &image), false)
    };
    Ok(Cached {
        slot,
        transparent,
        alignment,
    })
}

pub(super) fn image_size(
    state: &AppState,
    settings: &AppSettings,
    source: &Path,
) -> Result<(u32, u32), String> {
    decode(state, settings, source).map(|image| image.dimensions())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use serde_json::json;

    use super::*;
    use crate::adjustments::lens_correction::{Shot, init_test_lensfun_db, remember_shot};
    use crate::render::cache_utils::DecodeFingerprint;
    use crate::render::geometry::WarpModel;
    use crate::render::source::SourceTransform;
    use crate::video::model::TICKS_PER_SECOND;

    fn sony_shot() -> Shot {
        Shot::from_exif(&HashMap::from([
            ("Make".into(), "SONY".into()),
            ("Model".into(), "ILCE-7CM2".into()),
            ("LensModel".into(), "FE 24-70mm F4 ZA OSS".into()),
            ("FocalLength".into(), "24 mm".into()),
            ("FNumber".into(), "4".into()),
        ]))
    }

    fn auto_lens() -> Value {
        json!({ "lensCorrectionMode": "auto", "lensTcaEnabled": true, "lensTcaAmount": 100.0 })
    }

    #[test]
    fn raw_still_alignment_matches_editor_and_tracks_animated_tca() {
        init_test_lensfun_db();
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("slide.ARW");
        std::fs::write(&raw, b"decode fingerprint fixture").unwrap();
        let path = raw.to_str().unwrap();
        remember_shot(path, sony_shot());

        let settings = AppSettings::default();
        let mut look = auto_lens();
        look["animation"] = json!({
            "lensTcaAmount": [
                { "time": 0, "value": 0.0 },
                { "time": TICKS_PER_SECOND, "value": 100.0 },
            ]
        });
        let aligned = decode_settings(&settings, path, &look, 1.0);
        let half = decode_settings(&settings, path, &look, 0.5);
        let unaligned = decode_settings(&settings, path, &look, 0.0);
        let ca = aligned.decode_lateral_ca.expect("bundled Sony TCA profile");
        assert_eq!(
            aligned.decode_lateral_ca,
            lateral_ca::settings_for(&settings, path, &auto_lens()).decode_lateral_ca,
        );
        assert_eq!(half.decode_lateral_ca, Some(ca));
        assert_eq!(unaligned.decode_lateral_ca, None);

        let still_key = |settings: &AppSettings| StillKey {
            source: SourceKey::new(path, settings.decode_lateral_ca),
            size: (6000, 4000),
        };
        assert_ne!(still_key(&aligned), still_key(&unaligned));
        assert_eq!(still_key(&aligned), still_key(&half));
        let fingerprint = |settings| DecodeFingerprint::for_file(&raw, settings).unwrap();
        assert_ne!(fingerprint(&aligned), fingerprint(&unaligned));

        let video = SourceTransform::from_decoded(path, &look, Some(ca));
        let editor = SourceTransform::from_adjustments(path, &look);
        let old = SourceTransform::from_unaligned(path, &look);
        let warp = video.warp.unwrap();
        assert_eq!(
            warp.decoded_lateral_ca,
            editor.warp.unwrap().decoded_lateral_ca
        );
        assert!(!WarpModel::new(&warp, 6000, 4000).has_tca);
        assert!(WarpModel::new(&old.warp.unwrap(), 6000, 4000).has_tca);
        let half_look = animate_look(&look, 0.5).unwrap();
        let half_warp = SourceTransform::from_decoded(path, &half_look, Some(ca))
            .warp
            .unwrap();
        let half_model = WarpModel::new(&half_warp, 6000, 4000);
        assert!(half_model.has_tca);
        assert!((half_model.tca_red[0] - (1.0 - (ca.red[0] - 1.0) / 2.0)).abs() < 1e-8);
    }

    #[test]
    fn jpeg_and_tca_off_keep_their_decode_and_warp() {
        init_test_lensfun_db();
        let dir = tempfile::tempdir().unwrap();
        let settings = AppSettings::default();
        let mut off = auto_lens();
        off["lensTcaEnabled"] = json!(false);
        for (name, look, has_tca) in [("slide.jpg", auto_lens(), true), ("slide.ARW", off, false)] {
            let file = dir.path().join(name);
            std::fs::write(&file, b"decode fingerprint fixture").unwrap();
            let path = file.to_str().unwrap();
            remember_shot(path, sony_shot());
            let decoded = decode_settings(&settings, path, &look, 0.0);
            assert_eq!(decoded.decode_lateral_ca, None);
            assert_eq!(
                DecodeFingerprint::for_file(&file, &decoded),
                DecodeFingerprint::for_file(&file, &settings),
            );
            let warp = SourceTransform::from_decoded(path, &look, decoded.decode_lateral_ca)
                .warp
                .unwrap();
            assert_eq!(WarpModel::new(&warp, 6000, 4000).has_tca, has_tca);
        }
    }

    #[test]
    fn unaligned_frame_decode_cannot_replace_the_still_alignment_route() {
        init_test_lensfun_db();
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("slide.ARW");
        let path = raw.to_str().unwrap();
        remember_shot(path, sony_shot());

        let look = auto_lens();
        let settings = decode_settings(&AppSettings::default(), path, &look, 0.0);
        let ca = settings
            .decode_lateral_ca
            .expect("bundled Sony TCA profile");
        lateral_ca::record_route(path, Some(ca), true);
        lateral_ca::record_route(path, None, false);
        assert_eq!(lateral_ca::applied(path, Some(ca)), Some(ca));

        lateral_ca::record_route(path, Some(ca), false);
        lateral_ca::record_route(path, None, true);
        assert_eq!(lateral_ca::applied(path, Some(ca)), None);
        lateral_ca::record_route(path, Some(ca), true);
    }

    #[test]
    #[ignore = "requires GPU and the CC0 A7C II + FE 24-70 F4 at 24mm raw in RAPIDROOM_VIDEO_CA_RAW"]
    fn real_raw_video_still_geometry_matches_editor_on_gpu() {
        use crate::decode::image_loader::decode_pristine;
        use crate::render::source::RenderSource;
        use crate::video::compose::{Packing, pack};

        init_test_lensfun_db();
        let path = std::env::var("RAPIDROOM_VIDEO_CA_RAW").unwrap();
        let look = auto_lens();
        let base = AppSettings {
            raw_preprocessing_color_nr: Some(0.5),
            ..AppSettings::default()
        };
        let video_settings = decode_settings(&base, &path, &look, 0.0);
        assert!(video_settings.decode_lateral_ca.is_some());

        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
        eprintln!("Still geometry adapter: {:?}", adapter.get_info());
        let (device, queue) =
            pollster::block_on(adapter.request_device(&Default::default())).unwrap();
        let context = GpuContext {
            limits: device.limits(),
            backend: adapter.get_info().backend,
            instance,
            adapter,
            device: Arc::new(device),
            queue: Arc::new(queue),
            display: Default::default(),
            pending_surface_size: Default::default(),
            viewer_display: Default::default(),
            pipelines: Default::default(),
            compute: Default::default(),
            motion_blur: Default::default(),
        };
        let decode = |settings| {
            decode_pristine(Path::new(&path), &path, settings, None)
                .unwrap()
                .0
        };
        let aligned = decode(&video_settings);
        let ca = lateral_ca::applied(&path, video_settings.decode_lateral_ca);
        assert!(ca.is_some(), "raw must develop without falling back");
        let input = compute::upload_image(&context, &aligned);
        let video = RenderSource::gpu(
            &input,
            1,
            &look,
            SourceTransform::from_decoded(&path, &look, ca),
        );
        let editor = RenderSource::edited(&aligned, 2, &path, &look);
        let read = |source: &RenderSource<'_>, input| {
            let slot = source.render(&context, input).unwrap();
            pack(&context, &slot, Packing::Rgb48).unwrap()
        };
        let fixed = read(&video, &input);
        assert!(fixed == read(&editor, &input));

        let plain = decode(&base);
        let unaligned = compute::upload_image(&context, &plain);
        let old = RenderSource::gpu(
            &unaligned,
            3,
            &look,
            SourceTransform::from_unaligned(&path, &look),
        );
        let before = read(&old, &unaligned);
        assert!(fixed != before);

        let changed = fixed
            .as_chunks::<6>()
            .0
            .iter()
            .zip(before.as_chunks::<6>().0)
            .filter(|(after, before)| after != before)
            .count();
        eprintln!("Changed {changed} of {} RGB48 pixels", fixed.len() / 6);

        if let Some(dir) = std::env::var_os("RAPIDROOM_VIDEO_CA_OUTPUT") {
            for (name, bytes) in [("before.png", before), ("after.png", fixed)] {
                let rgb = bytes
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .copied()
                    .map(u16::from_le_bytes)
                    .collect::<Vec<_>>();
                image::ImageBuffer::<image::Rgb<u16>, _>::from_raw(
                    aligned.width(),
                    aligned.height(),
                    rgb,
                )
                .unwrap()
                .save(Path::new(&dir).join(name))
                .unwrap();
            }
        }
    }
}
