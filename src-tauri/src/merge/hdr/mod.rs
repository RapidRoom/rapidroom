#[path = "../rapidroom_hdr_deghost.rs"]
mod deghost;
mod exposure_fusion;
mod radiance;

use crate::decode::camera_match::CameraMatch;
use crate::decode::formats::is_raw_file;
use crate::merge::align::{AlignmentFeatures, estimate_transform, max_displacement, scaled, warp};
use crate::merge::dng::{camera_look, opened_look, opens_with_camera_look};
use crate::merge::flow::{FlowEstimator, FlowField, align, warp_along};
use crate::merge::output::{MergeOutput, MergePreview, Rendition, encode_jpeg_base64};
use crate::merge::raster::{
    Interpolation, Raster, Rect, crop, crop_rects, fit_size, map_pixels, median, percentile,
    resize_area, tone_gray,
};
use crate::merge::source::{SourceLoader, ensure_same_size, file_name};
use crate::merge::{MergeContext, MergeSession, parse_settings};
use crate::metadata::exif_processing::{ExposureSettings, read_exposure_settings};
use crate::render::color_space::luminance;
use deghost::{Deghost, GhostTuning, Retune};
use exposure_fusion::ExposureFusion;
use nalgebra::Matrix3;
use radiance::{Accumulator, FrameRole, PreviewFrame, exposure_ratio, ghost_masks, mix_selected};
use rayon::prelude::*;
use serde::Deserialize;
use serde_json::Value;
use std::sync::Arc;

const PREVIEW_MAX_DIMENSION: usize = 1600;
const DETECTION_MAX_DIMENSION: usize = 2000;
const IDENTITY_DISPLACEMENT: f64 = 0.3;
const CLIP_PERCENTILE: f64 = 0.999;
const MAX_RATIO_CORRECTION: f64 = 2.0;
const MIDTONE: f32 = 0.36;
const FLOW_HEADROOM: f32 = 0.9;

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HdrSettings {
    pub auto_crop: bool,
    pub deghost: Deghost,
}

impl Default for HdrSettings {
    fn default() -> Self {
        HdrSettings {
            auto_crop: true,
            deghost: Deghost::default(),
        }
    }
}

struct Frame {
    path: String,
    exposure: f64,
    iso: f64,
    transform: Matrix3<f64>,
    flow: Option<Arc<FlowField>>,
    preview: Raster,
    valid: Vec<f32>,
}

enum Merge {
    Radiance {
        clip: f32,
        masks: Vec<Option<Raster>>,
        selections: Vec<Option<Raster>>,
    },
    Fusion,
}

struct Source {
    preview: Raster,
    detection: Raster,
}

pub struct HdrSession {
    frames: Vec<Frame>,
    reference: usize,
    merge: Merge,
    rendition: Rendition,
    look: Option<CameraMatch>,
    matched: bool,
    width: usize,
    height: usize,
    unaligned: usize,
    name_source: String,
    merged_preview: Raster,
    retune: Retune,
}

struct Loaded {
    path: String,
    exif_exposure: Option<f64>,
    iso: f64,
    f_number: Option<f64>,
    preview: Raster,
    detection: Raster,
    width: usize,
    height: usize,
}

/// Shutter time by ISO, and the ISO alone.
fn exif_exposure(settings: &ExposureSettings) -> Option<(f64, f64)> {
    let time = settings.seconds? as f64;
    let iso = settings.iso.unwrap_or(100) as f64;
    (time > 0.0 && iso > 0.0).then_some((time * iso, iso))
}

/// Manual lenses leave the aperture out or report 0.
fn exif_f_number(settings: &ExposureSettings) -> Option<f64> {
    settings
        .f_number
        .filter(|n| n.is_finite() && *n > 0.0)
        .map(f64::from)
}

/// The light each aperture lets in, compared with the first photo. It counts only
/// when every photo has an aperture. The same aperture gives exactly 1.
fn aperture_light(loaded: &[Loaded]) -> Vec<f64> {
    let f_numbers: Option<Vec<f64>> = loaded.iter().map(|l| l.f_number).collect();
    f_numbers.map_or_else(
        || vec![1.0; loaded.len()],
        |n| n.iter().map(|other| (n[0] / other).powi(2)).collect(),
    )
}

fn starting_exposures(loaded: &mut [Loaded]) -> Vec<f64> {
    if loaded.iter().all(|l| l.exif_exposure.is_some()) {
        let light = aperture_light(loaded);
        loaded
            .iter()
            .zip(light)
            .filter_map(|(l, light)| l.exif_exposure.map(|exposure| exposure * light))
            .collect()
    } else {
        loaded.iter_mut().for_each(|l| l.iso = 1.0);
        loaded
            .iter()
            .map(|l| median(l.detection.data.clone()).max(1e-6) as f64)
            .collect()
    }
}

fn frame_role(frames: &[Frame], reference: usize, index: usize) -> FrameRole {
    FrameRole {
        exposure: frames[index].exposure as f32,
        light: (frames[index].exposure * frames[reference].iso / frames[index].iso) as f32,
        darkest: index == 0,
        reference: index == reference,
    }
}

fn load_frames(
    loader: &SourceLoader,
    paths: &[String],
    context: &MergeContext,
) -> Result<Vec<Loaded>, String> {
    let loaded = loader.load_all(paths, |_, path| {
        context.report(format!("Processing '{}'", file_name(path)));
        let decoded = loader.decode(path)?;
        let settings = read_exposure_settings(path, &decoded.file_bytes);
        let exif_exposure = exif_exposure(&settings);
        let image = decoded.image;
        let (width, height) = (image.width, image.height);
        let (dw, dh) = fit_size(width, height, DETECTION_MAX_DIMENSION);
        let detection = map_pixels(&resize_area(&image, dw, dh), 1, |p, o| o[0] = luminance(p));
        let (pw, ph) = fit_size(width, height, PREVIEW_MAX_DIMENSION);
        let preview = resize_area(&image, pw, ph);
        Ok(Loaded {
            path: path.to_string(),
            exif_exposure: exif_exposure.map(|(exposure, _)| exposure),
            iso: exif_exposure.map_or(1.0, |(_, iso)| iso),
            f_number: exif_f_number(&settings),
            preview,
            detection,
            width,
            height,
        })
    })?;
    ensure_same_size(loaded.iter().map(|l| (l.path.as_str(), l.width, l.height)))?;
    Ok(loaded)
}

fn local_flow(
    estimator: &FlowEstimator,
    frames: &[Frame],
    sources: &[Source],
    reference: usize,
    index: usize,
    width: usize,
) -> Option<FlowField> {
    let target = &sources[reference].detection;
    let detection = &sources[index].detection;
    let (dw, dh) = (target.width, target.height);
    let factor = width as f64 / dw as f64;
    let transform = &frames[index].transform;
    let warped = if *transform == Matrix3::identity() {
        detection.clone()
    } else {
        warp(
            detection,
            &scaled(transform, factor),
            dw,
            dh,
            Interpolation::Bilinear,
        )
        .0
    };
    let clip = |image: &Raster| percentile(image.data.clone(), CLIP_PERCENTILE);
    let scale = (frames[reference].exposure / frames[index].exposure) as f32;
    let cap = FLOW_HEADROOM * (clip(detection) * scale).min(clip(target));
    let radiance =
        |image: &Raster, gain: f32| map_pixels(image, 1, |p, o| o[0] = (p[0] * gain).min(cap));
    let anchor = radiance(target, 1.0);
    let gain = MIDTONE / median(anchor.data.clone()).max(1e-6);
    estimator.estimate(
        &tone_gray(&anchor, gain),
        &tone_gray(&radiance(&warped, scale), gain),
    )
}

fn align_frames(
    loaded: Vec<Loaded>,
    mut exposures: Vec<f64>,
) -> (Vec<Frame>, Vec<Source>, usize, usize) {
    let medians: Vec<f32> = loaded
        .iter()
        .map(|l| median(l.detection.data.clone()))
        .collect();
    let mut order: Vec<usize> = (0..loaded.len()).collect();
    order.sort_by(|&a, &b| {
        exposures[a]
            .total_cmp(&exposures[b])
            .then(medians[a].total_cmp(&medians[b]))
    });
    let mut slots: Vec<Option<Loaded>> = loaded.into_iter().map(Some).collect();
    let loaded: Vec<Loaded> = order.iter().map(|&i| slots[i].take().unwrap()).collect();
    exposures = order.iter().map(|&i| exposures[i]).collect();
    let reference = (loaded.len() - 1) / 2;
    let reference_exposure = exposures[reference];
    exposures.iter_mut().for_each(|e| *e /= reference_exposure);

    let (width, height) = (loaded[0].width, loaded[0].height);
    let detection_scale = 0.36 / medians[order[reference]].max(1e-6);
    let features: Vec<AlignmentFeatures> = loaded
        .par_iter()
        .zip(&exposures)
        .map(|(l, &e)| {
            AlignmentFeatures::detect(
                &tone_gray(&l.detection, detection_scale / e as f32),
                width,
                height,
            )
        })
        .collect();
    let mut transforms = vec![Matrix3::identity(); loaded.len()];
    let mut unaligned = 0;
    let neighbours = (0..reference)
        .rev()
        .map(|k| (k, k + 1))
        .chain((reference + 1..loaded.len()).map(|k| (k, k - 1)));
    for (k, toward) in neighbours {
        let step = estimate_transform(&features[toward], &features[k]);
        if step.is_none() {
            unaligned += 1;
        }
        transforms[k] = step.unwrap_or_else(Matrix3::identity) * transforms[toward];
    }
    drop(features);
    for t in transforms.iter_mut() {
        if max_displacement(t, width as f64, height as f64) < IDENTITY_DISPLACEMENT {
            *t = Matrix3::identity();
        }
    }

    let preview_scale = width as f64 / loaded[0].preview.width as f64;
    let (frames, sources) = loaded
        .into_par_iter()
        .zip(transforms.into_par_iter())
        .zip(exposures.into_par_iter())
        .map(|((l, transform), exposure)| {
            let local = scaled(&transform, preview_scale);
            let (preview, valid) = align(l.preview.clone(), &local, None, Interpolation::Bilinear);
            let frame = Frame {
                path: l.path,
                exposure,
                iso: l.iso,
                transform,
                flow: None,
                preview,
                valid,
            };
            let source = Source {
                preview: l.preview,
                detection: l.detection,
            };
            (frame, source)
        })
        .unzip();
    (frames, sources, reference, unaligned)
}

fn refine_exposures(clip: f32, frames: &mut [Frame], reference: usize) {
    let n = frames.len();
    let steps: Vec<f64> = (0..n - 1)
        .map(|k| {
            let nominal = frames[k + 1].exposure / frames[k].exposure;
            match exposure_ratio(
                clip,
                (&frames[k].preview, &frames[k].valid),
                (&frames[k + 1].preview, &frames[k + 1].valid),
            ) {
                Some(r) if (r / nominal).ln().abs() < MAX_RATIO_CORRECTION.ln() => r,
                _ => nominal,
            }
        })
        .collect();
    let mut refined = vec![1.0f64; n];
    for k in (0..reference).rev() {
        refined[k] = refined[k + 1] / steps[k];
    }
    for k in reference + 1..n {
        refined[k] = refined[k - 1] * steps[k - 1];
    }
    for (frame, exposure) in frames.iter_mut().zip(refined) {
        frame.exposure = exposure;
    }
}

fn merge_radiance(
    frames: &mut [Frame],
    sources: &[Source],
    reference: usize,
    width: usize,
    tuning: Option<GhostTuning>,
    known_flows: &mut Vec<Option<Arc<FlowField>>>,
) -> (Merge, Raster) {
    let clip = frames
        .iter()
        .map(|f| {
            let green: Vec<f32> = f
                .preview
                .data
                .as_chunks::<3>()
                .0
                .iter()
                .map(|p| p[1])
                .collect();
            percentile(green, CLIP_PERCENTILE)
        })
        .fold(0.0f32, f32::max)
        .max(1e-3);
    refine_exposures(clip, frames, reference);
    let estimator = tuning
        .filter(|t| t.follow)
        .and_then(|_| FlowEstimator::new());
    known_flows.resize_with(frames.len(), || None);
    let mut flows: Vec<Option<Arc<FlowField>>> = vec![None; frames.len()];
    let (masks, refined) = {
        let previews: Vec<PreviewFrame> = (0..frames.len())
            .map(|i| PreviewFrame {
                image: &frames[i].preview,
                valid: &frames[i].valid,
                role: frame_role(frames, reference, i),
            })
            .collect();
        let mut refine = |index: usize| {
            let estimator = estimator.as_ref()?;
            if known_flows[index].is_none() {
                known_flows[index] =
                    local_flow(estimator, frames, sources, reference, index, width).map(Arc::new);
            }
            let flow = known_flows[index].clone()?;
            let preview = &sources[index].preview;
            let local = scaled(
                &frames[index].transform,
                width as f64 / preview.width as f64,
            );
            let aligned = warp_along(preview, &local, &flow, Interpolation::Bilinear);
            flows[index] = Some(flow);
            Some(aligned)
        };
        ghost_masks(clip, &previews, reference, tuning, &mut refine)
    };
    let mut selections: Vec<Option<Raster>> = Vec::with_capacity(frames.len());
    for ((frame, flow), refined) in frames.iter_mut().zip(flows).zip(refined) {
        selections.push(refined.map(|refined| {
            frame.flow = flow;
            frame.preview = refined.image;
            frame.valid = refined.valid;
            refined.selection
        }));
    }
    let (pw, ph) = (frames[0].preview.width, frames[0].preview.height);
    let mut accumulator = Accumulator::new(pw, ph);
    for (i, mask) in masks.iter().enumerate() {
        let frame = &frames[i];
        let role = frame_role(frames, reference, i);
        accumulator.add(clip, role, &frame.preview, &frame.valid, mask.as_ref());
    }
    (
        Merge::Radiance {
            clip,
            masks,
            selections,
        },
        accumulator.finish(),
    )
}

fn fuse_previews(frames: &[Frame]) -> Raster {
    let (pw, ph) = (frames[0].preview.width, frames[0].preview.height);
    let weights: Vec<Vec<f32>> = frames
        .iter()
        .map(|f| exposure_fusion::weights(&f.preview, &f.valid))
        .collect();
    let total = sum_maps(&weights, pw * ph);
    let mut fusion = ExposureFusion::new(pw, ph);
    for (frame, w) in frames.iter().zip(&weights) {
        fusion.add(&frame.preview, w, &total);
    }
    fusion.finish()
}

fn sum_maps(maps: &[Vec<f32>], len: usize) -> Vec<f32> {
    let mut total = vec![0.0f32; len];
    for map in maps {
        add_into(&mut total, map);
    }
    total
}

fn add_into(total: &mut [f32], map: &[f32]) {
    total
        .par_iter_mut()
        .zip(map.par_iter())
        .for_each(|(t, &v)| *t += v);
}

pub fn build_session(paths: &[String], context: &MergeContext) -> Result<HdrSession, String> {
    let scene = paths.iter().all(is_raw_file);
    let loader = context.loader(scene);
    context.report("Loading images...");
    let mut loaded = load_frames(&loader, paths, context)?;
    let exposures = starting_exposures(&mut loaded);
    let (width, height) = (loaded[0].width, loaded[0].height);

    context.report("Aligning images...");
    let (mut frames, sources, reference, unaligned) = align_frames(loaded, exposures);

    context.report("Merging exposures...");
    let sources = if scene { sources } else { Vec::new() };
    let mut retune = Retune::new(&frames, sources);
    let (merge, merged_preview) = if scene {
        retune.merge(&mut frames, reference, width)
    } else {
        (Merge::Fusion, fuse_previews(&frames))
    };
    let look = scene
        .then(|| camera_look(&frames[reference].path))
        .flatten();
    let matched = look.is_some() && opens_with_camera_look(&frames[reference].path);
    let own = Rendition::for_sources(scene, &frames[reference].path, context.settings);
    // The camera look belongs to the tone curve its photo opens with.
    let rendition = if matched {
        own
    } else {
        own.with_agx(context.settings)
    };

    Ok(HdrSession {
        frames,
        reference,
        merge,
        rendition,
        look,
        matched,
        width,
        height,
        unaligned,
        name_source: paths[0].clone(),
        merged_preview,
        retune,
    })
}

impl HdrSession {
    fn crop_rects(&self, settings: &HdrSettings) -> (Rect, Rect) {
        let valid: Vec<&[f32]> = self.frames.iter().map(|f| f.valid.as_slice()).collect();
        crop_rects(
            &valid,
            (self.merged_preview.width, self.merged_preview.height),
            (self.width, self.height),
            settings.auto_crop,
        )
    }

    fn load_aligned(
        &self,
        loader: &SourceLoader,
        index: usize,
    ) -> Result<(Raster, Vec<f32>), String> {
        let frame = &self.frames[index];
        let image = loader.decode(&frame.path)?.image;
        let selection = match &self.merge {
            Merge::Radiance { selections, .. } => selections[index].as_ref(),
            Merge::Fusion => None,
        };
        Ok(match (&frame.flow, selection) {
            (Some(flow), Some(selection)) => {
                let (local, local_valid) =
                    warp_along(&image, &frame.transform, flow, Interpolation::Bicubic);
                let (mut aligned, mut valid) =
                    align(image, &frame.transform, None, Interpolation::Bicubic);
                mix_selected(&mut aligned, &mut valid, &local, &local_valid, selection);
                (aligned, valid)
            }
            _ => align(image, &frame.transform, None, Interpolation::Bicubic),
        })
    }

    fn render_radiance(
        &self,
        clip: f32,
        masks: &[Option<Raster>],
        loader: &SourceLoader,
        context: &MergeContext,
    ) -> Result<Raster, String> {
        let mut accumulator = Accumulator::new(self.width, self.height);
        let paths: Vec<String> = self.frames.iter().map(|f| f.path.clone()).collect();
        loader.add_in_order(
            &paths,
            |index, path| {
                context.report(format!("Merging '{}'", file_name(path)));
                self.load_aligned(loader, index)
            },
            |index, (aligned, valid)| {
                accumulator.add(
                    clip,
                    frame_role(&self.frames, self.reference, index),
                    &aligned,
                    &valid,
                    masks[index].as_ref(),
                );
                Ok(())
            },
        )?;
        Ok(accumulator.finish())
    }

    fn render_fusion(
        &self,
        loader: &SourceLoader,
        context: &MergeContext,
    ) -> Result<Raster, String> {
        let paths: Vec<String> = self.frames.iter().map(|f| f.path.clone()).collect();
        let mut total = vec![0.0f32; self.width * self.height];
        loader.add_in_order(
            &paths,
            |index, path| {
                context.report(format!("Weighting '{}'", file_name(path)));
                let (aligned, valid) = self.load_aligned(loader, index)?;
                Ok(exposure_fusion::weights(&aligned, &valid))
            },
            |_, weights| {
                add_into(&mut total, &weights);
                Ok(())
            },
        )?;
        let mut fusion = ExposureFusion::new(self.width, self.height);
        loader.add_in_order(
            &paths,
            |index, path| {
                context.report(format!("Blending '{}'", file_name(path)));
                let (aligned, valid) = self.load_aligned(loader, index)?;
                let weights = exposure_fusion::weights(&aligned, &valid);
                Ok((aligned, weights))
            },
            |_, (aligned, weights)| {
                fusion.add(&aligned, &weights, &total);
                Ok(())
            },
        )?;
        Ok(fusion.finish())
    }
}

impl MergeSession for HdrSession {
    fn preview(&mut self, settings: &Value) -> Result<MergePreview, String> {
        let settings: HdrSettings = parse_settings(settings)?;
        self.retune(settings.deghost);
        let (rect, full) = self.crop_rects(&settings);
        let display = opened_look(
            &crop(&self.merged_preview, &rect),
            self.rendition,
            self.look.as_ref().filter(|_| self.matched),
        );
        Ok(MergePreview {
            base64: encode_jpeg_base64(&display)?,
            width: full.width,
            height: full.height,
            image_count: self.frames.len(),
            unaligned_count: self.unaligned,
            overlay_base64: self.ghost_overlay(&display, &rect)?,
            can_deghost: self.can_deghost(),
            ..Default::default()
        })
    }

    fn render(&mut self, settings: &Value, context: &MergeContext) -> Result<MergeOutput, String> {
        let settings: HdrSettings = parse_settings(settings)?;
        self.retune(settings.deghost);
        let merged = match &self.merge {
            Merge::Radiance { clip, masks, .. } => {
                self.render_radiance(*clip, masks, &context.loader(true), context)?
            }
            Merge::Fusion => self.render_fusion(&context.loader(false), context)?,
        };
        let (_, rect) = self.crop_rects(&settings);
        let tone_mapper = match self.rendition {
            Rendition::Scene { agx: false, .. } if self.matched => "basic",
            _ => "agx",
        };
        Ok(MergeOutput {
            image: crop(merged, &rect).into_owned(),
            rendition: self.rendition,
            suffix: "HDR",
            name_source: self.name_source.clone(),
            metadata_source: self.frames[self.reference].path.clone(),
            keeps_lens_geometry: true,
            lens: crate::merge::rapidroom_lens::for_source(
                &self.frames[self.reference].path,
                (self.width, self.height),
                rect,
            ),
            tone_mapper: matches!(self.merge, Merge::Radiance { .. }).then_some(tone_mapper),
            camera_look: self.look,
            white_balance: crate::merge::white_balance::of_sources(
                self.frames.iter().map(|f| &f.path),
            ),
        })
    }
}

#[cfg(test)]
#[path = "../rapidroom_hdr_aperture_tests.rs"]
mod aperture_tests;

#[cfg(test)]
#[path = "../rapidroom_hdr_order_tests.rs"]
mod order_tests;
