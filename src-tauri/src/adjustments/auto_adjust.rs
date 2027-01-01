use crate::adjustments::dcp::library::{ProfileTable, table_and_amount};
use crate::adjustments::negative_conversion::apply_negative_conversion;
use crate::app::state::AppState;
use crate::decode::as_shot::AsShot;
use crate::library::thumbnails::{RawCurve, show_unedited};
use crate::merge::raster::percentile;
use crate::render::adjustment_utils::{BaseLook, base_look, rendered_as};
use crate::render::color_space::{luminance, srgb_decode, srgb_encode, working_to_srgb};
use crate::render::image_processing::downscale_f32_image;
use crate::render::options::{RenderOptions, resolve_render_options_from_handle};
use glam::Vec3;
use image::DynamicImage;
use rayon::prelude::*;
use serde::Deserialize;
use serde_json::json;
use std::borrow::Cow;
use std::sync::Arc;

const ANALYSIS_MAX_DIM: u32 = 1024;

/// The eight sliders Auto sets, the same ones as Lightroom's Auto.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AutoAdjustmentResults {
    pub exposure: f32,
    pub contrast: f32,
    pub highlights: f32,
    pub shadows: f32,
    pub whites: f32,
    pub blacks: f32,
    pub vibrance: f32,
    pub saturation: f32,
}

/// Below this level the colour of a pixel is mostly noise.
const CHROMA_FLOOR: f32 = 0.02;

/// Measurements of the photo with every slider at 0, encoded for display.
struct Levels {
    luma: Vec<f32>,
    /// The brightest channel.
    peak: Vec<f32>,
    /// 0 for grey, 1 for a pure colour.
    chroma: Vec<f32>,
}

impl Levels {
    fn of(shown: &DynamicImage) -> Self {
        let to_srgb = working_to_srgb();
        let pixels: Vec<[f32; 3]> = shown
            .to_rgb32f()
            .as_raw()
            .par_chunks_exact(3)
            .map(|pixel| {
                let linear = Vec3::from_slice(pixel).map(|c| srgb_decode(c.clamp(0.0, 1.0)));
                let srgb = (to_srgb * linear).map(|c| srgb_encode(c.clamp(0.0, 1.0)));
                let peak = srgb.max_element();
                let chroma = if peak > CHROMA_FLOOR {
                    (peak - srgb.min_element()) / peak
                } else {
                    0.0
                };
                [srgb_encode(luminance(&linear.to_array())), peak, chroma]
            })
            .collect();
        let channel = |i: usize| pixels.iter().map(|pixel| pixel[i]).collect();
        Self {
            luma: channel(0),
            peak: channel(1),
            chroma: channel(2),
        }
    }
}

/// Auto for the photo as it looks with every slider at 0.
///
/// The slider formulas are RAWmakase's fits to Lightroom's Auto (pch/rawmakase@b77a5e37ba, MIT),
/// refitted for this renderer; see CREDITS.md.
pub fn perform_auto_analysis(
    image: &DynamicImage,
    is_raw: bool,
    adjustments: &serde_json::Value,
    as_shot: AsShot,
    render: RenderOptions,
) -> AutoAdjustmentResults {
    let small = downscale_f32_image(image, ANALYSIS_MAX_DIM, ANALYSIS_MAX_DIM);
    let small = apply_negative_conversion(Cow::Owned(small), is_raw, adjustments).into_owned();
    let (is_raw, as_shot, render) = rendered_as(adjustments, is_raw, as_shot, render);
    let base = base_look(adjustments, is_raw, as_shot, render);
    let profile = table_and_amount(adjustments, is_raw, as_shot);
    auto_for_look(small, is_raw, &base, as_shot.source_peak, profile)
}

fn auto_for_look(
    small: DynamicImage,
    is_raw: bool,
    base: &BaseLook,
    source_peak: f32,
    profile: Option<(Arc<ProfileTable>, f32)>,
) -> AutoAdjustmentResults {
    auto_from_levels(&Levels::of(&show_unedited(
        small,
        is_raw,
        base,
        source_peak,
        profile,
        RawCurve::Simple,
    )))
}

fn auto_from_levels(levels: &Levels) -> AutoAdjustmentResults {
    let luma = |fraction| percentile(levels.luma.clone(), fraction);
    let peak = |fraction| percentile(levels.peak.clone(), fraction);
    let darkest = srgb_decode(luma(0.01)).max(1e-4);
    AutoAdjustmentResults {
        exposure: (1.46 - 1.28 * luma(0.4) - 0.91 * luma(0.99)).clamp(-5.0, 5.0),
        contrast: 6.0,
        highlights: (-54.7 - 34.8 * luma(0.9) + 45.1 * peak(0.25)).clamp(-100.0, 0.0),
        shadows: (57.8 - 41.5 * peak(0.1)).clamp(0.0, 100.0),
        whites: (53.2 - 52.2 * peak(0.998)).clamp(-100.0, 100.0),
        blacks: (-36.9 - 1.86 * darkest.log2()).clamp(-100.0, 0.0),
        vibrance: 15.0,
        saturation: 2.8 - 10.2 * percentile(levels.chroma.clone(), 0.35),
    }
}

#[derive(Deserialize, Debug, Clone, Copy, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum AutoAdjustMode {
    Subtle,
    #[default]
    Normal,
    Strong,
}

pub fn auto_results_to_json(
    results: &AutoAdjustmentResults,
    mode: AutoAdjustMode,
) -> serde_json::Value {
    let k = match mode {
        AutoAdjustMode::Subtle => 0.5,
        AutoAdjustMode::Normal => 1.0,
        AutoAdjustMode::Strong => 1.5,
    };
    let whole = |v: f32| (v * k).clamp(-100.0, 100.0).round() as i32;
    let hundredths = (f64::from(results.exposure * k).clamp(-5.0, 5.0) * 100.0).round();
    json!({
        "exposure": hundredths / 100.0,
        "contrast": whole(results.contrast),
        "highlights": whole(results.highlights),
        "shadows": whole(results.shadows),
        "whites": whole(results.whites),
        "blacks": whole(results.blacks),
        "vibrance": whole(results.vibrance),
        "saturation": whole(results.saturation),
        "activeTools": { "basic": true, "colorPresence": true }
    })
}

#[tauri::command]
pub async fn calculate_auto_adjustments(
    js_adjustments: serde_json::Value,
    mode: Option<AutoAdjustMode>,
    state: tauri::State<'_, AppState>,
    app_handle: tauri::AppHandle,
) -> Result<serde_json::Value, String> {
    let loaded_image = state
        .original_image
        .lock()
        .unwrap()
        .clone()
        .ok_or("No image loaded for auto adjustments")?;

    tokio::task::spawn_blocking(move || {
        let render = resolve_render_options_from_handle(&app_handle, loaded_image.is_raw);
        let results = perform_auto_analysis(
            &loaded_image.image,
            loaded_image.is_raw,
            &js_adjustments,
            loaded_image.as_shot,
            render,
        );
        auto_results_to_json(&results, mode.unwrap_or_default())
    })
    .await
    .map_err(|e| format!("Task execution failed: {}", e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::color_space::srgb_to_working;
    use image::{Rgb32FImage, imageops};

    const PLAIN: BaseLook = BaseLook {
        agx: false,
        exposure: 0.0,
        camera_match: None,
        camera_amount: 1.0,
    };

    /// Grey steps from black to `top`, encoded for display, with a coloured strip.
    fn steps(top: f32) -> DynamicImage {
        let to_working = srgb_to_working();
        DynamicImage::ImageRgb32F(Rgb32FImage::from_fn(100, 100, |x, y| {
            let grey = top * x as f32 / 99.0;
            let srgb = if y < 50 {
                Vec3::splat(grey)
            } else {
                Vec3::new(grey, grey * 0.8, grey * 0.6)
            };
            image::Rgb(
                (to_working * srgb.map(srgb_decode))
                    .map(srgb_encode)
                    .to_array(),
            )
        }))
    }

    fn auto(image: &DynamicImage) -> AutoAdjustmentResults {
        auto_for_look(image.clone(), false, &PLAIN, 1.0, None)
    }

    #[test]
    fn auto_sets_the_eight_lightroom_sliders_and_nothing_else() {
        let values = auto_results_to_json(&auto(&steps(0.7)), AutoAdjustMode::Normal);
        let mut keys: Vec<_> = values.as_object().unwrap().keys().cloned().collect();
        keys.sort();
        assert_eq!(
            keys,
            [
                "activeTools",
                "blacks",
                "contrast",
                "exposure",
                "highlights",
                "saturation",
                "shadows",
                "vibrance",
                "whites"
            ]
        );
        assert_eq!(
            values["activeTools"],
            json!({ "basic": true, "colorPresence": true })
        );
    }

    #[test]
    fn a_dark_photo_gets_more_light_than_a_bright_one() {
        let (dark, bright) = (auto(&steps(0.4)), auto(&steps(1.0)));
        assert!(dark.exposure > bright.exposure + 0.3, "{dark:?} {bright:?}");
        assert!(dark.highlights > bright.highlights);
        assert!(dark.whites > bright.whites);
        assert!(dark.shadows > 0.0 && dark.highlights < 0.0 && dark.blacks < 0.0);
    }

    #[test]
    fn auto_measures_the_photo_with_the_exposure_it_is_shown_with() {
        let raw = DynamicImage::ImageRgb32F(steps(0.4).to_rgb32f());
        let shown = |exposure| {
            let base = BaseLook { exposure, ..PLAIN };
            auto_for_look(raw.clone(), true, &base, 1.0, None).exposure
        };
        assert!(shown(0.0) > shown(1.0) + 0.1);
    }

    #[test]
    fn auto_looks_at_the_photo_through_its_camera_profile() {
        use crate::adjustments::dcp::library::{ProfileChoice, RawCamera, camera_id};
        use crate::adjustments::dcp::rapidroom_render_tests::{AS_SHOT, light, profile};
        let mut made_up = profile();
        made_up.unique_camera_model = "Auto Test Camera".into();
        let choice = ProfileChoice {
            name: made_up.profile_name.clone(),
            digest: String::new(),
        };
        crate::adjustments::dcp::library::install_for_test(vec![made_up]);
        let as_shot = AsShot {
            white_balance: AS_SHOT,
            camera: Some(RawCamera {
                id: camera_id("Auto Test Camera"),
                to_working: light(AS_SHOT).camera_to_working,
            }),
            ..AsShot::reference()
        };
        let image = DynamicImage::ImageRgb32F(Rgb32FImage::from_fn(100, 100, |x, _| {
            image::Rgb([0.5 * x as f32 / 99.0; 3])
        }));
        let edit = json!({ "cameraProfile": choice });
        let render = RenderOptions::default();
        let base = base_look(&edit, true, as_shot, render);
        let table = table_and_amount(&edit, true, as_shot);
        assert!(table.is_some());
        let through = auto_for_look(image.clone(), true, &base, 1.0, table);
        assert_ne!(
            through,
            auto_for_look(image.clone(), true, &base, 1.0, None)
        );
        let found = perform_auto_analysis(&image, true, &edit, as_shot, render);
        assert_eq!(found, through);
    }

    #[test]
    fn turning_the_photo_changes_nothing() {
        let image = steps(0.8).to_rgb32f();
        let turned = DynamicImage::ImageRgb32F(imageops::rotate90(&image));
        assert_eq!(auto(&DynamicImage::ImageRgb32F(image)), auto(&turned));
    }

    /// The scan of a colour negative: light parts of the scene are dense, so dark on the film.
    /// `gamma` over 1 makes a dark scene, under 1 a bright one.
    fn negative_of(gamma: f32) -> DynamicImage {
        let to_working = srgb_to_working();
        DynamicImage::ImageRgb32F(Rgb32FImage::from_fn(100, 100, |x, y| {
            let scene = (((x * 37 + y * 61) % 101) as f32 / 100.0).powf(gamma);
            let film = Vec3::new(0.2, 0.5, 0.7).map(|base| 10f32.powf(-base - 1.5 * scene));
            image::Rgb((to_working * film).to_array())
        }))
    }

    #[test]
    fn a_negative_is_measured_as_the_positive_it_becomes() {
        let converted = json!({
            "negativeConversionEnabled": true,
            "baselineExposure": true,
            "cameraExposureCompensation": true,
        });
        // The camera's own exposure offset is for the raw, not for the converted picture.
        let mut as_shot = AsShot::reference();
        as_shot.exposure.camera_baseline = Some(1.5);
        let exposure = |gamma| {
            let scan = negative_of(gamma);
            let render = RenderOptions::default();
            perform_auto_analysis(&scan, true, &converted, as_shot, render).exposure
        };
        let (dark, even, bright) = (exposure(3.0), exposure(1.0), exposure(1.0 / 3.0));
        assert!(dark > even + 0.2, "{dark} {even} {bright}");
        assert!(even > bright + 0.1, "{dark} {even} {bright}");
        assert!(dark > 0.0 && bright < 0.0, "{dark} {even} {bright}");
    }

    #[test]
    fn subtle_and_strong_scale_every_slider() {
        let results = auto(&steps(0.4));
        let of = |mode| {
            auto_results_to_json(&results, mode)["shadows"]
                .as_i64()
                .unwrap()
        };
        let normal = of(AutoAdjustMode::Normal);
        assert!((of(AutoAdjustMode::Subtle) * 2 - normal).abs() <= 1);
        assert!((of(AutoAdjustMode::Strong) * 2 - normal * 3).abs() <= 2);
    }
}
