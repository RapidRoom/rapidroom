//! Export of an edit as a CUBE LUT. The LUT takes the photo as it looks without an edit (sRGB) and
//! gives the edit (sRGB). What depends on the place in the photo can't be in a LUT.

use std::sync::atomic::AtomicBool;

use glam::{Mat3, Vec3};
use image::{DynamicImage, Rgb, Rgb32FImage};
use serde_json::{Map, Value};

use crate::adjustments::dcp::library::table_lut;
use crate::adjustments::lut_processing::{convert_colors_to_cube_lut, get_or_load_lut};
use crate::adjustments::negative_conversion::effective_is_raw;
use crate::app::state::AppState;
use crate::decode::as_shot::{AsShot, as_shot_for};
use crate::export::original::original_export_adjustments;
use crate::export::settings::OriginalExportOptions;
use crate::export::tasks::ensure_export_not_cancelled;
use crate::render::color_space::{
    OutputColorSpace, WORKING, compression_uniform, srgb_decode, srgb_encode, srgb_to_working,
};
use crate::render::gpu::context::GpuContext;
use crate::render::gpu::output::{photo_tone, process_and_get_dynamic_image_with_precision};
use crate::render::gpu::processor::{PhotoTone, RenderOutputPrecision, RenderRequest};
use crate::render::options::{RenderOptions, resolve_render_options_from_handle};
use crate::render::source::{RenderSource, fit_to_gpu, source_id};
use crate::render::uniforms::{AllAdjustments, get_all_adjustments_from_json};

pub(crate) const LUT_SIZE: u32 = 33;
/// The renderer looks at the 3x3 pixels around each one for its tone base.
const PATCH: u32 = 3;
const SOLVER_ROUNDS: usize = 48;
const SOLVER_STEP: f32 = 1.0 / 64.0;
/// Longer steps jump over the bend where the look gets flat.
const SOLVER_LONGEST_STEP: f32 = 0.1;
const SOLVER_CLOSE: f32 = 2.0 / 65535.0;
/// Encoded; about five stops above white.
const BRIGHTEST_SOURCE: f32 = 4.5;
/// A camera's look gets from here to full white over two stops, too much for one step of the grid.
const WHITEST_SHOWN: f32 = 0.996;

pub(crate) struct Photo<'a> {
    pub path: &'a str,
    pub base_image: &'a DynamicImage,
    pub base_scale: f32,
    pub is_raw: bool,
}

pub(crate) fn grid(size: u32) -> Vec<Vec3> {
    let level = |i: u32| i as f32 / (size - 1) as f32;
    (0..size)
        .flat_map(|b| (0..size).flat_map(move |g| (0..size).map(move |r| (r, g, b))))
        .map(|(r, g, b)| Vec3::new(level(r), level(g), level(b)))
        .collect()
}

fn encode(linear: Vec3) -> Vec3 {
    Vec3::from(linear.to_array().map(srgb_encode))
}

fn decode(encoded: Vec3) -> Vec3 {
    Vec3::from(encoded.to_array().map(srgb_decode))
}

/// One patch of even colour for each colour. `colors` are in the working space, sRGB encoded; a
/// raw's pixels are linear.
fn patches(colors: &[Vec3], patch: u32, is_raw: bool) -> DynamicImage {
    let columns = (colors.len() as f32).sqrt().ceil().max(1.0) as u32;
    let rows = (colors.len() as u32).div_ceil(columns);
    DynamicImage::ImageRgb32F(Rgb32FImage::from_fn(
        columns * patch,
        rows * patch,
        |x, y| {
            let index = (y / patch * columns + x / patch) as usize;
            let color = colors.get(index).copied().unwrap_or_default();
            let pixel = if is_raw { decode(color) } else { color };
            Rgb(pixel.to_array())
        },
    ))
}

fn patch_colors(image: &DynamicImage, patch: u32, count: usize) -> Vec<Vec3> {
    let columns = image.width() / patch;
    let pixels = image.to_rgb32f();
    (0..count as u32)
        .map(|i| {
            let (x, y) = (i % columns * patch, i / columns * patch);
            Vec3::from(pixels.get_pixel(x + patch / 2, y + patch / 2).0)
        })
        .collect()
}

/// Which colour the photo must have for `shown` to give each target: what the unedited look does,
/// undone. All in the working space, where no target lies at the edge of what can be shown.
/// Returns these colours and what `shown` makes of them.
fn undo_look(
    targets: &[Vec3],
    is_raw: bool,
    shown: impl Fn(&[Vec3]) -> Result<Vec<Vec3>, String>,
) -> Result<(Vec<Vec3>, Vec<Vec3>), String> {
    let mut best = targets.to_vec();
    let mut best_shown = shown(&best)?;
    if is_raw {
        // From a darker grey: there the look reacts to all three values. It is flat where a strong
        // colour leaves one of them at black, and above white, which comes from the darkest way.
        for (color, seen) in best.iter_mut().zip(&mut best_shown) {
            *color = Vec3::splat(0.7 * WORKING.luma().as_vec3().dot(*color));
            *seen = Vec3::INFINITY;
        }
    }
    let mut trial = best.clone();
    let mut slopes = vec![Mat3::IDENTITY; targets.len()];
    let mut damping = vec![1.0e-3f32; targets.len()];
    for _ in 0..SOLVER_ROUNDS {
        let open: Vec<usize> = (0..targets.len())
            .filter(|&i| (best_shown[i] - targets[i]).abs().max_element() > SOLVER_CLOSE)
            .collect();
        if open.is_empty() {
            break;
        }
        let probes: Vec<Vec3> = open
            .iter()
            .flat_map(|&i| {
                let t = trial[i];
                [
                    t,
                    t + Vec3::X * SOLVER_STEP,
                    t + Vec3::Y * SOLVER_STEP,
                    t + Vec3::Z * SOLVER_STEP,
                ]
            })
            .collect();
        for (&i, seen) in open.iter().zip(shown(&probes)?.as_chunks::<4>().0) {
            let error = |shown: Vec3| (shown - targets[i]).length_squared();
            if error(seen[0]) < error(best_shown[i]) {
                best[i] = trial[i];
                best_shown[i] = seen[0];
                slopes[i] = Mat3::from_cols(
                    (seen[1] - seen[0]) / SOLVER_STEP,
                    (seen[2] - seen[0]) / SOLVER_STEP,
                    (seen[3] - seen[0]) / SOLVER_STEP,
                );
                damping[i] = (damping[i] * 0.25).max(1.0e-6);
            } else {
                damping[i] = (damping[i] * 8.0).min(1.0e3);
            }
            let (slope, missing) = (slopes[i], targets[i] - best_shown[i]);
            let normal = slope.transpose() * slope + Mat3::from_diagonal(Vec3::splat(damping[i]));
            let step = (normal.inverse() * (slope.transpose() * missing))
                .clamp_length_max(SOLVER_LONGEST_STEP);
            trial[i] = (best[i] + step).clamp(Vec3::ZERO, Vec3::splat(BRIGHTEST_SOURCE));
        }
    }
    Ok((best, best_shown))
}

/// Leaves out what belongs to a place in the photo or needs its neighbours.
fn without_places(mut adjustments: AllAdjustments) -> AllAdjustments {
    let global = &mut adjustments.global;
    global.show_clipping = 0;
    // Strong colours are made to fit after the app's LUT step, so not in the LUT as well.
    global.gamut_compression = compression_uniform(&[None; 3]);
    global.vignette_amount = 0.0;
    global.grain_amount = 0.0;
    global.grain_softness = 0.0;
    global.sharpness = 0.0;
    global.clarity = 0.0;
    global.dehaze = 0.0;
    global.structure = 0.0;
    global.centré = 0.0;
    global.glow_amount = 0.0;
    global.pixelate = 0.0;
    global.halation_amount = 0.0;
    global.flare_amount = 0.0;
    global.luma_noise_reduction = 0.0;
    global.color_noise_reduction = 0.0;
    global.chromatic_aberration_red_cyan = 0.0;
    global.chromatic_aberration_blue_yellow = 0.0;
    adjustments.mask_count = 0;
    adjustments
}

/// The same photo before the edit. A negative stays converted: only then is it a picture.
fn unedited(js_adjustments: &Value) -> Value {
    let mut unedited = original_export_adjustments(
        js_adjustments,
        &OriginalExportOptions {
            crop: false,
            keep_exposure: false,
        },
    );
    if let (Some(target), Some(source)) = (unedited.as_object_mut(), js_adjustments.as_object()) {
        let negative = |(key, _): &(&String, &Value)| {
            key.starts_with("negative")
                || ["activeTools", "sectionVisibility"].contains(&key.as_str())
        };
        target.extend(
            source
                .iter()
                .filter(negative)
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect::<Map<_, _>>(),
        );
    }
    unedited
}

pub(crate) fn lut_colors(
    js_adjustments: &Value,
    is_raw: bool,
    as_shot: AsShot,
    options: RenderOptions,
    tone: PhotoTone,
    render: impl Fn(&Value, &RenderSource, AllAdjustments) -> Result<DynamicImage, String>,
) -> Result<Vec<Vec3>, String> {
    let shown_with = |json: &Value,
                      colors: &[Vec3],
                      (is_raw, as_shot): (bool, AsShot),
                      patch: u32,
                      output_space: OutputColorSpace|
     -> Result<Vec<Vec3>, String> {
        let options = RenderOptions {
            output_space,
            tonemapper_override: match is_raw {
                true => options.tonemapper_override,
                false => options.non_raw_tonemapper_override,
            },
            ..options
        };
        let image = patches(colors, patch, effective_is_raw(is_raw, json));
        let adjustments = get_all_adjustments_from_json(json, is_raw, as_shot, options);
        let source = RenderSource::plain(&image).with_even_tone(tone);
        let shown = render(json, &source, without_places(adjustments))?;
        Ok(patch_colors(&shown, patch, colors.len()))
    };

    let in_working_space = |color: Vec3| encode(srgb_to_working() * decode(color));
    let wanted = grid(LUT_SIZE);
    let targets: Vec<Vec3> = wanted
        .iter()
        .map(|color| in_working_space(color.min(Vec3::splat(WHITEST_SHOWN))))
        .collect();
    let photo = (is_raw, as_shot);
    let before = unedited(js_adjustments);
    let linear = effective_is_raw(is_raw, js_adjustments);
    let (colors, shown) = undo_look(&targets, linear, |colors| {
        let curve = OutputColorSpace::Rec2020.curve();
        let shown = shown_with(&before, colors, photo, 1, OutputColorSpace::Rec2020)?;
        Ok(shown
            .into_iter()
            .map(|color| encode(Vec3::from(color.to_array().map(|v| curve.decode(v)))))
            .collect())
    })?;
    let mut edited = shown_with(
        js_adjustments,
        &colors,
        photo,
        PATCH,
        OutputColorSpace::Srgb,
    )?;

    // The photo's look never gives some colours, a pure black for example. `edited` holds the edit
    // of a close one. What the same edit makes of the difference in a finished picture is added.
    let finished = AsShot {
        white_balance: as_shot.white_balance,
        ..AsShot::reference()
    };
    let pairs: Vec<Vec3> = wanted
        .into_iter()
        .map(in_working_space)
        .chain(shown)
        .collect();
    let pairs = shown_with(
        js_adjustments,
        &pairs,
        (false, finished),
        PATCH,
        OutputColorSpace::Srgb,
    )?;
    let (wanted, shown) = pairs.split_at(edited.len());
    for ((edited, wanted), shown) in edited.iter_mut().zip(wanted).zip(shown) {
        *edited = (*edited + *wanted - *shown).clamp(Vec3::ZERO, Vec3::ONE);
    }
    Ok(edited)
}

pub(crate) fn export_adjustments_as_lut(
    photo: &Photo,
    js_adjustments: &Value,
    context: &GpuContext,
    state: &tauri::State<AppState>,
    app_handle: &tauri::AppHandle,
    cancellation_token: &AtomicBool,
) -> Result<Vec<u8>, String> {
    ensure_export_not_cancelled(cancellation_token)?;
    let &Photo { path, is_raw, .. } = photo;
    let anchored = crate::masks::anchor::anchored(
        js_adjustments,
        path,
        crate::masks::anchor::original_dims(photo.base_image, photo.base_scale),
    );
    let js_adjustments = &*anchored;
    let (fitted, fit_scale) = fit_to_gpu(context, photo.base_image);
    let scale = fit_scale * photo.base_scale;
    let id = source_id("export", path, js_adjustments);
    let source = RenderSource::edited(&fitted, id, path, js_adjustments).scaled(scale);
    let crop_offset = source.crop_offset();
    let source = source.retouched(scale, crop_offset, is_raw);
    let tone = photo_tone(
        context,
        state,
        &source,
        effective_is_raw(is_raw, js_adjustments),
    )?;
    ensure_export_not_cancelled(cancellation_token)?;

    let as_shot = as_shot_for(path, js_adjustments);
    let options = resolve_render_options_from_handle(app_handle, is_raw);
    let colors = lut_colors(
        js_adjustments,
        is_raw,
        as_shot,
        options,
        tone,
        |json, source, adjustments| {
            ensure_export_not_cancelled(cancellation_token)?;
            process_and_get_dynamic_image_with_precision(
                context,
                state,
                source,
                RenderRequest {
                    adjustments,
                    mask_bitmaps: &[],
                    mask_cache_key: None,
                    lut: json["lutPath"]
                        .as_str()
                        .and_then(|path| get_or_load_lut(state, path).ok()),
                    camera_profile: table_lut(json, is_raw, as_shot),
                    roi: None,
                    hsl_probe: false,
                    motion_blur: Default::default(),
                },
                "export_lut",
                RenderOutputPrecision::SixteenBit,
            )
        },
    )?;
    ensure_export_not_cancelled(cancellation_token)?;
    Ok(convert_colors_to_cube_lut(&colors, LUT_SIZE))
}

#[cfg(test)]
#[path = "rapidroom_lut_tests.rs"]
mod tests;
