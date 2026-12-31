//! A mask's Refine edge: the combined mask's edge fitted to the photo's.
//!
//! Adapted from Greycard (`crates/greycard-core/src/develop/refine_edge.rs`
//! and `crates/greycard-render/src/refine.rs` at 787755d9a8, GPL-3.0-or-later;
//! see CREDITS.md). The colour guided filter of He, Sun and Tang ("Guided
//! Image Filtering", TPAMI 2013) with the mask as the input and the photo in
//! Oklab as the guide, in the fast form of He and Sun ("Fast Guided Filter",
//! 2015): the linear model is made on blocks about a quarter of the window's
//! radius across, read back bilinearly and applied to the guide at the mask's
//! own size. Where the photo has an edge inside the window the mask follows
//! it; where the photo is flat a hard edge becomes a ramp about the window
//! wide. The guide is Oklab so that a red coat against green leaves of the
//! same lightness is still an edge.

use std::hash::{Hash, Hasher};

use image::GrayImage;
use rayon::prelude::*;
use serde_json::Value;

use crate::masks::source::MaskSource;
use crate::masks::transform::{TransformParams, output_to_source};

/// Window radius at Refine edge 100, in texels of a 2048-texel grid across
/// the photo's long side: about 1.5 % of it each way.
const MOST_RADIUS: f32 = 32.0;
/// Window radius at the least amount that does anything.
const LEAST_RADIUS: f32 = 2.0;
const GRID: f32 = 2048.0;
/// Regularizer in Oklab units squared: a window whose photo varies by less
/// than about 0.03 in every channel reads as flat (a just noticeable
/// difference in Oklab is about 0.02).
const EPS: f32 = 9e-4;
const RADIUS_PER_BLOCK: f32 = 4.0;

/// What the guide is read through: the current frame (the mask source is the
/// warped photo before rotation, flips and orientation) and the exposure,
/// since the mask source is made without it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RefineFrame {
    pub rotation: f32,
    pub flip_horizontal: bool,
    pub flip_vertical: bool,
    pub orientation: u8,
    pub exposure: f32,
}

impl RefineFrame {
    pub fn from_adjustments(adjustments: &Value) -> Self {
        let frame = crate::render::source::Frame::from_adjustments(adjustments);
        Self {
            rotation: frame.rotation,
            flip_horizontal: frame.flip_horizontal,
            flip_vertical: frame.flip_vertical,
            orientation: frame.orientation,
            exposure: adjustments["exposure"].as_f64().unwrap_or(0.0) as f32,
        }
    }

    pub fn hash_into(&self, hasher: &mut impl Hasher) {
        (
            self.rotation.to_bits(),
            self.flip_horizontal,
            self.flip_vertical,
            self.orientation,
            self.exposure.to_bits(),
        )
            .hash(hasher);
    }
}

/// The mask's slider (0 to 100) as a window radius in grid texels; `None` at 0.
fn radius_texels(amount: f32) -> Option<f32> {
    (amount > 0.0).then(|| LEAST_RADIUS + (MOST_RADIUS - LEAST_RADIUS) * (amount / 100.0).min(1.0))
}

/// Refines `mask` in place when `amount` is above 0. `scale` and `crop_offset`
/// place the mask on the photo as for every other mask; `source` is the mask
/// source colour and luminance masks read.
pub fn refine_mask(
    mask: &mut GrayImage,
    amount: f32,
    source: &MaskSource,
    frame: RefineFrame,
    scale: f32,
    crop_offset: (f32, f32),
) {
    let Some(radius) = radius_texels(amount) else {
        return;
    };
    let (w, h) = (mask.width() as usize, mask.height() as usize);
    let (source_w, source_h) = source.dimensions();
    if w == 0 || h == 0 || source_w == 0 || source_h == 0 {
        return;
    }
    let to_source = scale / source.units();
    // Grid texels in mask pixels: the radius is a share of the photo, so the
    // preview and an export of any size refine alike. The window is a whole
    // number of blocks each way: the block size (a quarter to a third of the
    // reach) is the one whose whole blocks come closest to the reach, so
    // rounding does not change the reach from one mask size to the next.
    let texel = source_w.max(source_h) as f32 * to_source / GRID;
    let reach = (radius * texel).max(1.0);
    let blocks = |s: usize| (reach / s as f32).round().max(1.0);
    let miss = |s: usize| (blocks(s) * s as f32 - reach).abs();
    // Never smaller than a quarter of the reach: the block grid stays small.
    let least = ((reach / RADIUS_PER_BLOCK).round() as usize).max(1);
    let most = ((reach / 3.0).ceil() as usize).max(least);
    let s = (least..=most)
        .min_by(|a, b| miss(*a).total_cmp(&miss(*b)).then(b.cmp(a)))
        .unwrap_or(1);
    let r = blocks(s) as usize * s;
    // The guide is sampled a row at a time where it is read, never held whole
    // (12 bytes a pixel, 0.7 GB at 61 MP).
    let guide = guide_rows(source, frame, (w, h), to_source, crop_offset);
    let eps = EPS * (-2.0 * frame.exposure / 3.0).exp2();
    let raw = mask.as_raw();
    let coefficients = fast_model(&guide, &|i| raw[i] as f32 / 255.0, w, h, r, eps, s);
    apply_model(&guide, &coefficients, w, h, s, mask, |v| {
        (v * 255.0).round() as u8
    });
}

pub(super) fn srgb_to_linear(v: u8) -> f32 {
    let c = v as f32 / 255.0;
    if c <= 0.040_45 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

pub(super) fn linear_to_oklab([r, g, b]: [f32; 3]) -> [f32; 3] {
    let l = (0.412_221_5 * r + 0.536_332_5 * g + 0.051_446 * b).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_397 * b).cbrt();
    let s = (0.088_302_5 * r + 0.281_718_8 * g + 0.629_978_7 * b).cbrt();
    [
        0.210_454_3 * l + 0.793_617_8 * m - 0.004_072 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904 * l + 0.782_771_8 * m - 0.808_675_8 * s,
    ]
}

/// The mask source read at a mask row's pixel centres, bilinearly and
/// clamped to its edges, in Oklab.
fn guide_rows<'a>(
    source: &'a MaskSource,
    frame: RefineFrame,
    (w, h): (usize, usize),
    to_source: f32,
    crop_offset: (f32, f32),
) -> impl Fn(usize, &mut [[f32; 3]]) + Sync + 'a {
    let (source_w, source_h) = source.dimensions();
    let linear: Vec<f32> = (0..=255u8).map(srgb_to_linear).collect();
    let transform = TransformParams {
        rotation: frame.rotation,
        flip_horizontal: frame.flip_horizontal,
        flip_vertical: frame.flip_vertical,
        orientation_steps: frame.orientation,
        width: w as u32,
        height: h as u32,
        scale: to_source,
        crop_offset,
    };
    let (max_x, max_y) = (source_w as f32 - 1.0, source_h as f32 - 1.0);
    move |y, row| {
        let map = output_to_source(&transform, source_w, source_h);
        for (x, out) in row.iter_mut().enumerate() {
            let (sx, sy) = map(x as f32 + 0.5, y as f32 + 0.5);
            let fx = (sx - 0.5).clamp(0.0, max_x);
            let fy = (sy - 0.5).clamp(0.0, max_y);
            let (x0, y0) = (fx as u32, fy as u32);
            let (x1, y1) = ((x0 + 1).min(source_w - 1), (y0 + 1).min(source_h - 1));
            let (tx, ty) = (fx - x0 as f32, fy - y0 as f32);
            let texel = |x: u32, y: u32| source.rgb8(x, y).map(|c| linear[c as usize]);
            let (a, b, c, d) = (texel(x0, y0), texel(x1, y0), texel(x0, y1), texel(x1, y1));
            let rgb: [f32; 3] = std::array::from_fn(|k| {
                let top = a[k] + (b[k] - a[k]) * tx;
                let bottom = c[k] + (d[k] - c[k]) * tx;
                top + (bottom - top) * ty
            });
            *out = linear_to_oklab(rgb);
        }
    }
}

/// `mask` (`w` by `h`, 0 to 1) filtered against the three-channel `guide`
/// with a window of radius `r` pixels and regularizer `eps`, its model made on
/// blocks of `s` by `s` pixels, held to 0 to 1. Greycard's
/// `refine_edge_fast`, unchanged but for names and for reading the guide a
/// row at a time ([`fast_model`], [`apply_model`]).
#[cfg(test)]
pub(crate) fn refine_edge_fast(
    guide: &[[f32; 3]],
    mask: &[f32],
    w: usize,
    h: usize,
    r: usize,
    eps: f32,
    s: usize,
) -> Vec<f32> {
    assert_eq!(guide.len(), w * h);
    assert_eq!(mask.len(), w * h);
    if r == 0 {
        return mask.to_vec();
    }
    let rows = |y: usize, row: &mut [[f32; 3]]| row.copy_from_slice(&guide[y * w..(y + 1) * w]);
    let coefficients = fast_model(&rows, &|i| mask[i], w, h, r, eps, s);
    let mut out = vec![0.0f32; w * h];
    apply_model(&rows, &coefficients, w, h, s, &mut out, |v| v);
    out
}

/// The window's model `[a_r, a_g, a_b, b]` on blocks of `s` by `s` pixels
/// (`w.div_ceil(s)` by `h.div_ceil(s)` of them), from the guide's rows and the
/// mask's pixels.
fn fast_model(
    guide: &(impl Fn(usize, &mut [[f32; 3]]) + Sync),
    mask: &(impl Fn(usize) -> f32 + Sync),
    w: usize,
    h: usize,
    r: usize,
    eps: f32,
    s: usize,
) -> Vec<[f32; 4]> {
    let s = s.max(1);
    let (sw, sh) = (w.div_ceil(s), h.div_ceil(s));
    let rs = (r / s).max(1);
    // Block means of the guide and the mask, short blocks at the right and
    // the bottom by their own count, and the products the model reads:
    // [I, p, I_r I, I_g (g, b), I_b b, I p].
    let mut small = vec![[0.0f32; 13]; sw * sh];
    small.par_chunks_mut(sw).enumerate().for_each(|(by, out)| {
        let (y0, y1) = (by * s, ((by + 1) * s).min(h));
        let mut row = vec![[0.0f32; 3]; w];
        let mut sums = vec![([0.0f32; 3], 0.0f32); sw];
        for y in y0..y1 {
            guide(y, &mut row);
            for (bx, (g, m)) in sums.iter_mut().enumerate() {
                let (x0, x1) = (bx * s, ((bx + 1) * s).min(w));
                for (x, v) in (x0..).zip(&row[x0..x1]) {
                    g[0] += v[0];
                    g[1] += v[1];
                    g[2] += v[2];
                    *m += mask(y * w + x);
                }
            }
        }
        for (bx, (o, (g, m))) in out.iter_mut().zip(sums).enumerate() {
            let (x0, x1) = (bx * s, ((bx + 1) * s).min(w));
            let n = ((x1 - x0) * (y1 - y0)) as f32;
            let (g, p) = (g.map(|v| v / n), m / n);
            *o = [
                g[0],
                g[1],
                g[2],
                p,
                g[0] * g[0],
                g[0] * g[1],
                g[0] * g[2],
                g[1] * g[1],
                g[1] * g[2],
                g[2] * g[2],
                g[0] * p,
                g[1] * p,
                g[2] * p,
            ];
        }
    });
    let means = box_direct(&small, sw, sh, rs);
    drop(small);
    let model: Vec<[f32; 4]> = means
        .par_iter()
        .map(|v| {
            let [m0, m1, m2, p, rr, rg, rb, gg, gb, bb, rp, gp, bp] = *v;
            linear_model([m0, m1, m2], p, [rr, rg, rb, gg, gb, bb], [rp, gp, bp], eps)
        })
        .collect();
    drop(means);
    box_direct(&model, sw, sh, rs)
}

/// The model read back at every pixel, bilinear between block centres and
/// clamped at the edges, applied to the guide and held to 0 to 1.
fn apply_model<T: Send>(
    guide: &(impl Fn(usize, &mut [[f32; 3]]) + Sync),
    coefficients: &[[f32; 4]],
    w: usize,
    h: usize,
    s: usize,
    out: &mut [T],
    store: impl Fn(f32) -> T + Sync,
) {
    let s = s.max(1);
    let (sw, sh) = (w.div_ceil(s), h.div_ceil(s));
    let tap = |v: usize, len: usize| {
        let c = ((v as f32 + 0.5) / s as f32 - 0.5).max(0.0);
        let i0 = (c.floor() as usize).min(len - 1);
        let i1 = (i0 + 1).min(len - 1);
        (i0, i1, c - i0 as f32)
    };
    let across: Vec<(usize, usize, f32)> = (0..w).map(|x| tap(x, sw)).collect();
    out.par_chunks_mut(w).enumerate().for_each_init(
        || vec![[0.0f32; 3]; w],
        |row, (y, line)| {
            let (y0, y1, fy) = tap(y, sh);
            let (top, bottom) = (&coefficients[y0 * sw..], &coefficients[y1 * sw..]);
            guide(y, row);
            for (x, o) in line.iter_mut().enumerate() {
                let (x0, x1, fx) = across[x];
                let c: [f32; 4] = std::array::from_fn(|k| {
                    let t = top[x0][k] + (top[x1][k] - top[x0][k]) * fx;
                    let b = bottom[x0][k] + (bottom[x1][k] - bottom[x0][k]) * fx;
                    t + (b - t) * fy
                });
                let g = row[x];
                *o = store((c[0] * g[0] + c[1] * g[1] + c[2] * g[2] + c[3]).clamp(0.0, 1.0));
            }
        },
    );
}

/// One window's linear model from its means: the guide's `m`, the mask's `p`,
/// the guide's second moments `[rr, rg, rb, gg, gb, bb]` and its products with
/// the mask `[rp, gp, bp]`. `[a_r, a_g, a_b, b]` with a = Σ⁻¹ cov(I, p) and
/// b = p̄ - a·Ī, by the adjugate (Σ with `eps` on its diagonal is positive
/// definite).
fn linear_model(m: [f32; 3], p: f32, second: [f32; 6], with_p: [f32; 3], eps: f32) -> [f32; 4] {
    let [rr, rg, rb, gg, gb, bb] = second;
    let s00 = rr - m[0] * m[0] + eps;
    let s01 = rg - m[0] * m[1];
    let s02 = rb - m[0] * m[2];
    let s11 = gg - m[1] * m[1] + eps;
    let s12 = gb - m[1] * m[2];
    let s22 = bb - m[2] * m[2] + eps;
    let cov = [
        with_p[0] - m[0] * p,
        with_p[1] - m[1] * p,
        with_p[2] - m[2] * p,
    ];
    let i00 = s11 * s22 - s12 * s12;
    let i01 = s02 * s12 - s01 * s22;
    let i02 = s01 * s12 - s02 * s11;
    let i11 = s00 * s22 - s02 * s02;
    let i12 = s01 * s02 - s00 * s12;
    let i22 = s00 * s11 - s01 * s01;
    let det = s00 * i00 + s01 * i01 + s02 * i02;
    let a = [
        (i00 * cov[0] + i01 * cov[1] + i02 * cov[2]) / det,
        (i01 * cov[0] + i11 * cov[1] + i12 * cov[2]) / det,
        (i02 * cov[0] + i12 * cov[1] + i22 * cov[2]) / det,
    ];
    [
        a[0],
        a[1],
        a[2],
        p - a[0] * m[0] - a[1] * m[1] - a[2] * m[2],
    ]
}

/// The mean over a (2r+1)² window clamped to the plane, every channel at
/// once, by direct sums along the rows and then down the columns.
pub(super) fn box_direct<const N: usize>(
    src: &[[f32; N]],
    w: usize,
    h: usize,
    r: usize,
) -> Vec<[f32; N]> {
    let mut rows = vec![[0.0f32; N]; w * h];
    rows.par_chunks_mut(w)
        .zip(src.par_chunks(w))
        .for_each(|(out, row)| {
            for (x, o) in out.iter_mut().enumerate() {
                let (a, b) = (x.saturating_sub(r), (x + r + 1).min(w));
                let mut acc = [0.0f32; N];
                for v in &row[a..b] {
                    for k in 0..N {
                        acc[k] += v[k];
                    }
                }
                let n = (b - a) as f32;
                *o = acc.map(|v| v / n);
            }
        });
    let mut out = vec![[0.0f32; N]; w * h];
    out.par_chunks_mut(w).enumerate().for_each(|(y, line)| {
        let (a, b) = (y.saturating_sub(r), (y + r + 1).min(h));
        let n = (b - a) as f32;
        for (x, o) in line.iter_mut().enumerate() {
            let mut acc = [0.0f32; N];
            for yy in a..b {
                let v = &rows[yy * w + x];
                for k in 0..N {
                    acc[k] += v[k];
                }
            }
            *o = acc.map(|v| v / n);
        }
    });
    out
}

#[cfg(test)]
#[path = "rapidroom_refine_edge_tests.rs"]
mod tests;
