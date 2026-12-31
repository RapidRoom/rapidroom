//! AI denoise per mask (#314): a mask's `aiDenoiseMix` (-100 to 100) is added to the photo's
//! AI Denoise amount inside the mask. The masks are drawn in the uncropped frame and carried
//! back to the decoded pixels, where the cached denoised picture is mixed in.
use crate::masks::generation::{
    MaskContent, MaskDefinition, build_mask_source, generate_mask_bitmap, hash_mask_definition,
};
use crate::masks::rapidroom_refine_edge::RefineFrame;
use crate::masks::rapidroom_unwarped::Unwarped;
use crate::masks::source::MaskSource;
use crate::masks::transform::Remap;
use crate::render::adjustment_utils::is_tool_active;
use crate::render::cache_utils::GEOMETRY_KEYS;
use crate::render::color_space::working_luma;
use crate::render::geometry::{WarpModel, get_geometry_params_from_json, is_geometry_identity};
use crate::render::source::{Affine, Frame, apply, inverse};
use image::{DynamicImage, GrayImage};
use rayon::prelude::*;
use serde_json::Value;
use std::borrow::Cow;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

pub const MIX_KEY: &str = "aiDenoiseMix";

/// Longest side of the drawn masks, sharp and feathered. Every change to a mask draws it again for
/// the whole photo, and a feather's cost climbs steeply with the size: at full size it takes
/// seconds. The two pictures blended here differ only in noise.
const MASK_SIDE: [f32; 2] = [3600.0, 1800.0];

fn mix_of(mask: &Value) -> f32 {
    let adjustments = &mask["adjustments"];
    if mask["visible"] == false || !is_tool_active(adjustments, "noiseReduction") {
        return 0.0;
    }
    (adjustments[MIX_KEY].as_f64().unwrap_or(0.0) as f32 / 100.0).clamp(-1.0, 1.0)
}

fn mixing_masks(adjustments: &Value) -> impl Iterator<Item = (f32, &Value)> {
    adjustments["masks"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|mask| (mix_of(mask), mask))
        .filter(|(mix, _)| *mix != 0.0)
}

fn definitions(adjustments: &Value) -> Vec<(f32, MaskDefinition)> {
    mixing_masks(adjustments)
        .filter_map(|(mix, mask)| Some((mix, serde_json::from_value(mask.clone()).ok()?)))
        .collect()
}

/// Whether some mask can raise the amount, so the denoised picture is needed even at Amount 0.
pub fn adds(adjustments: &Value) -> bool {
    mixing_masks(adjustments).any(|(mix, _)| mix > 0.0)
}

/// `adjustments` as the AI masks see the photo: without the masks if one mixes. Changing such a
/// mask then keeps what the AI has already worked out about the photo.
pub fn unmixed(adjustments: &Value) -> Cow<'_, Value> {
    match (mixing_masks(adjustments).next(), adjustments.as_object()) {
        (Some(_), Some(entries)) => Cow::Owned(Value::Object(
            entries
                .iter()
                .filter(|(key, _)| *key != "masks")
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect(),
        )),
        _ => Cow::Borrowed(adjustments),
    }
}

/// Adds nothing to `hasher` unless a mask mixes, so existing edits keep their cache keys.
pub fn hash(adjustments: &Value, hasher: &mut impl Hasher) {
    let definitions = definitions(adjustments);
    if definitions.is_empty() {
        return;
    }
    crate::masks::anchor::snapshot(adjustments)
        .to_string()
        .hash(hasher);
    for (mix, definition) in &definitions {
        mix.to_bits().hash(hasher);
        hash_mask_definition(definition, hasher);
    }
    // The picture a mask is measured on also has its vignette and fringes corrected.
    if definitions
        .iter()
        .any(|(_, definition)| definition.requires_warped_image())
    {
        for key in GEOMETRY_KEYS {
            adjustments[*key].to_string().hash(hasher);
        }
    }
}

struct Layer {
    mix: f32,
    mask: GrayImage,
    /// Mask pixels per decoded pixel.
    drawn: f32,
}

pub struct Mix {
    size: (u32, u32),
    amount: f32,
    layers: Vec<Layer>,
    remap: Option<Remap>,
    /// Decoded (unwarped) pixel to mask pixel; `None` when they are the same.
    unframe: Option<Affine>,
}

impl Mix {
    /// `denoised` is the full-strength picture at the size of the decoded one, whose original
    /// is `original_width` wide. Colour and luminance masks are measured on it, not on the noise.
    pub fn new(
        denoised: impl FnOnce() -> DynamicImage,
        size: (u32, u32),
        original: (u32, u32),
        path: &str,
        adjustments: &Value,
        amount: f32,
    ) -> Option<Self> {
        mixing_masks(adjustments).next()?;
        let anchored = crate::masks::anchor::anchored(adjustments, path, original);
        let adjustments = &*anchored;
        let definitions = definitions(adjustments);
        let frame = Frame::from_adjustments(adjustments);
        let (width, height) = frame.oriented_size(size);
        let scale = size.0 as f32 / original.0.max(1) as f32;

        let source = definitions
            .iter()
            .any(|(_, definition)| definition.requires_warped_image())
            .then(|| {
                let is_raw = crate::decode::formats::is_raw_file(path);
                let positive = crate::adjustments::negative_conversion::apply_negative_conversion(
                    Cow::Owned(denoised()),
                    is_raw,
                    adjustments,
                );
                let decoded = crate::adjustments::rapidroom_lateral_ca::decoded(path, adjustments);
                let ranges = definitions.iter().any(|(_, mask)| mask.has_range_v2());
                // No larger than the masks are drawn: less time and memory for the same mask.
                let shrink = (width.max(height) as f32 / MASK_SIDE[0]).max(1.0);
                let image =
                    build_mask_source(&positive, shrink, is_raw, path, adjustments, decoded);
                let units = scale * image.width() as f32 / size.0 as f32;
                let unwarped = ranges.then(|| {
                    Unwarped::build(&positive, shrink, units, is_raw, path, adjustments, decoded)
                });
                MaskSource::scaled(Arc::new(image), units).with_unwarped(unwarped.flatten())
            });
        // Retouching moves pixels after this step, so the masks must not follow it here. Refine
        // Edge leaves out the photo's exposure, or every step of that slider would mix again.
        let content = MaskContent {
            image: source.as_ref(),
            patches: &[],
            frame: Some(RefineFrame {
                exposure: 0.0,
                ..RefineFrame::from_adjustments(adjustments)
            }),
        };
        let layers: Vec<_> = definitions
            .iter()
            .filter_map(|(mix, definition)| {
                let soft = definition
                    .sub_masks
                    .iter()
                    .any(|sub_mask| sub_mask.parameters["feather"].as_f64().unwrap_or(0.0) > 0.0);
                let side = MASK_SIDE[usize::from(soft)];
                let drawn = (side / width.max(height) as f32).min(1.0);
                let [w, h] = [width, height].map(|side| (side as f32 * drawn).ceil() as u32);
                let mask =
                    generate_mask_bitmap(definition, w, h, scale * drawn, (0.0, 0.0), content)?;
                Some(Layer {
                    mix: *mix,
                    mask,
                    drawn,
                })
            })
            .collect();
        if layers.is_empty() {
            return None;
        }

        let geometry = get_geometry_params_from_json(path, adjustments);
        let remap = (!is_geometry_identity(&geometry)).then(|| {
            let model = WarpModel::new(&geometry, size.0, size.1);
            Remap::new(Some(&model), None, size)
        });
        let framed = frame.orientation != 0
            || frame.flip_horizontal
            || frame.flip_vertical
            || frame.rotates();
        Some(Self {
            size,
            amount,
            layers,
            remap,
            unframe: framed.then(|| inverse(&frame.to_working(size))),
        })
    }

    /// The amount at a position of the decoded picture, in pixels from its top left corner.
    fn amount_at(&self, x: f32, y: f32) -> f32 {
        let (x, y) = match &self.remap {
            Some(remap) => remap.apply((x, y)),
            None => (x, y),
        };
        let (x, y) = match &self.unframe {
            Some(map) => {
                let (x, y) = apply(map, (x as f64 - 0.5, y as f64 - 0.5));
                (x as f32 + 0.5, y as f32 + 0.5)
            }
            None => (x, y),
        };
        let added: f32 = self
            .layers
            .iter()
            .map(|Layer { mix, mask, drawn }| {
                mix * coverage(mask, x * drawn - 0.5, y * drawn - 0.5)
            })
            .sum();
        (self.amount + added).clamp(0.0, 1.0)
    }

    /// `denoise::blend_into` with an amount per pixel. `width` is `out`'s, which may be a
    /// multiple of the decoded picture's (AI upscale).
    pub fn blend_into(&self, out: &mut [f32], denoised: &[half::f16], width: u32, detail: f32) {
        let [luma_r, luma_g, luma_b] = working_luma();
        let step = self.size.0 as f32 / width as f32;
        let stride = width as usize * 3;
        out.par_chunks_mut(stride)
            .zip(denoised.par_chunks(stride))
            .enumerate()
            .for_each(|(row, (out, denoised))| {
                let y = (row as f32 + 0.5) * step;
                let pixels = out.as_chunks_mut::<3>().0.iter_mut();
                for (column, (px, dn)) in pixels.zip(denoised.as_chunks::<3>().0).enumerate() {
                    let amount = self.amount_at((column as f32 + 0.5) * step, y);
                    if amount <= 0.0 {
                        continue;
                    }
                    let dn = dn.map(half::f16::to_f32);
                    let r = [px[0] - dn[0], px[1] - dn[1], px[2] - dn[2]];
                    let r_luma = luma_r * r[0] + luma_g * r[1] + luma_b * r[2];
                    let luma_keep = 1.0 - amount * (1.0 - detail);
                    for c in 0..3 {
                        px[c] = dn[c] + (1.0 - amount) * (r[c] - r_luma) + luma_keep * r_luma;
                    }
                }
            });
    }
}

fn coverage(mask: &GrayImage, x: f32, y: f32) -> f32 {
    let (w, h) = mask.dimensions();
    let (x, y) = (x.clamp(0.0, (w - 1) as f32), y.clamp(0.0, (h - 1) as f32));
    let (x0, y0) = (x as u32, y as u32);
    let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
    let (fx, fy) = (x - x0 as f32, y - y0 as f32);
    let raw = mask.as_raw();
    let at = |x: u32, y: u32| f32::from(raw[y as usize * w as usize + x as usize]);
    let top = at(x0, y0) + (at(x1, y0) - at(x0, y0)) * fx;
    let bottom = at(x0, y1) + (at(x1, y1) - at(x0, y1)) * fx;
    (top + (bottom - top) * fy) / 255.0
}

#[cfg(test)]
#[path = "rapidroom_selective_denoise_tests.rs"]
mod tests;
