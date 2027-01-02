//! Lightroom's Remove Chromatic Aberration (`crs:AutoLateralCA`): lateral chromatic
//! aberration measured from the photo itself, so it needs no lens data.
//!
//! The image is divided into tiles. In tiles with a strong edge across the radius,
//! red and blue are matched to green by sliding them along the radius: a coarse search
//! for the best correlation, then Lucas-Kanade steps to a fraction of a pixel. A
//! robust (Tukey-reweighted) fit of every tile's shift gives each channel's radial
//! scale relative to green as `1 + k0 + k1 r^2 + k2 r^4`. A well-supported fit
//! continues toward the corner along a damped tangent from the 80th-percentile radius.
//!
//! Adapted from RAWmakase's `crates/rawmakase-model/src/lens/auto_ca.rs`, copyright
//! 2026 RAWmakase contributors, MIT, authored by Piotr Chmolowski
//! (from pch/rawmakase@82b2f7e223fe1dd499f4865747c9b0a16ffd4dd4). Changed: the result
//! is an [`AutoCa`] polynomial that RapidRoom evaluates during raw develop or in the lens warp, the measurement
//! is cached per source file, and the tests are RapidRoom's.

use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::sync::{Mutex, OnceLock};

use super::rapidroom_ca_fits::{self as ca_fits, Recent, Stamp};

/// Red's and blue's source-radius scale relative to green: `1 + k0 + k1 r^2 + k2 r^4`
/// with `r` the radius from the image centre in half diagonals and `reach` the end of the quartic.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct AutoCa {
    pub red: [f32; 3],
    pub blue: [f32; 3],
    pub reach: f32,
}

impl AutoCa {
    /// A photo measured as showing no aberration worth correcting.
    pub const NONE: AutoCa = AutoCa {
        red: [0.0; 3],
        blue: [0.0; 3],
        reach: 1.0,
    };

    /// The scale of channel `c` (0 red, 1 blue) at radius `r`.
    pub fn scale(&self, c: usize, r: f32) -> f32 {
        let k = &[self.red, self.blue][c];
        1.0 + poly(k, r.min(self.reach)) + corner_extension(k, self.reach, r)
    }
}

/// Largest shift searched, in pixels at full resolution of a 24 MP image.
const SEARCH: i32 = 6;
/// Tiles kept for matching, the strongest edges first.
const TILES: usize = 1200;
/// Shifts smaller than this are not worth correcting, in pixels of a 6000 × 4000 image.
const MIN_SHIFT: f32 = 0.08;

/// One tile's measurement: radius from the optical centre (fraction of the half
/// diagonal), radius in pixels,
/// red and blue shift along the radius in pixels, and weight.
#[derive(Clone, Copy, Debug)]
struct Shift {
    r: f32,
    rho: f32,
    shift: [f32; 2],
    weight: [f32; 2],
}

/// Red's and blue's radial scale relative to green, or `None` when the photo shows
/// no measurable lateral chromatic aberration. `pixels` are linear camera values;
/// radii are measured from `centre`, in fractions of the image's width and height.
#[cfg_attr(not(test), allow(dead_code))]
pub fn estimate(pixels: &[[f32; 3]], width: u32, height: u32, centre: [f32; 2]) -> Option<AutoCa> {
    let (fit, largest, half, _) = fit_shifts(pixels, width, height, centre)?;
    (largest >= MIN_SHIFT * half / 3606.).then_some(fit)
}

/// The fit, the largest shift it makes in pixels, the half diagonal in pixels and
/// whether the measurements were plentiful and spread wide enough to trust a "clean"
/// result, before the threshold that skips corrections too small to matter.
fn fit_shifts(
    pixels: &[[f32; 3]],
    width: u32,
    height: u32,
    centre: [f32; 2],
) -> Option<(AutoCa, f32, f32, bool)> {
    let (w, h) = (width as usize, height as usize);
    if w < 64 || h < 64 || pixels.len() != w * h {
        return None;
    }
    let half = ((w * w + h * h) as f32).sqrt() * 0.5;
    let centre = [centre[0] * w as f32, centre[1] * h as f32];
    let shifts = measure(pixels, w, h, half, centre);
    let fit = |c: usize| fit_scale(&shifts, c);
    let (red, blue) = (fit(0)?, fit(1)?);
    // Use the quartic through the 80th-percentile radius. Keep the admission
    // threshold based on the measured fit, independent of corner extrapolation.
    let mut radii: Vec<f32> = shifts.iter().map(|s| s.r).collect();
    radii.sort_by(f32::total_cmp);
    let reach = radii[(radii.len() - 1) * 4 / 5];
    // Largest shift in pixels with the scale held beyond reach.
    let shift = |r: f32, at: f32| poly(&red, r).abs().max(poly(&blue, r).abs()) * at * half;
    let largest = (0..=16)
        .map(|i| reach * i as f32 / 16.)
        .map(|r| shift(r, r))
        .fold(shift(reach, 1.), f32::max);
    Some((
        AutoCa { red, blue, reach },
        largest,
        half,
        well_spread(&shifts),
    ))
}

/// Scale minus one at radius `r`: k0 + k1 r² + k2 r⁴.
fn poly(k: &[f32; 3], r: f32) -> f32 {
    let r2 = r * r;
    k[0] + k[1] * r2 + k[2] * r2 * r2
}

// Mirrors rapidroom/auto_ca.wgsl. Fits with thin coverage have k2 pinned to zero
// in fit_scale, so they keep the scale at reach. Cap extra scale at about 1.4 px
// of displacement at the corner of a 6000 × 4000 image.
fn corner_extension(k: &[f32; 3], reach: f32, r: f32) -> f32 {
    let r = r.min(1.0);
    if r <= reach || k[2] == 0.0 {
        return 0.0;
    }
    let slope = 2.0 * reach * (k[1] + 2.0 * reach * reach * k[2]);
    (0.75 * slope * (r - reach)).clamp(-0.0004, 0.0004)
}

fn measure(pixels: &[[f32; 3]], w: usize, h: usize, half: f32, centre: [f32; 2]) -> Vec<Shift> {
    // Tiles of about 1/90 of the long edge: 64 px on a 6000 px photo.
    let tile = (w.max(h) / 90).clamp(24, 64);
    let margin = (SEARCH as f32 * w.max(h) as f32 / 6000.).ceil() as usize + 3;
    let clip: [f32; 3] = pixels
        .par_chunks(w)
        .map(|row| {
            row.iter().fold([0f32; 3], |m, p| {
                [m[0].max(p[0]), m[1].max(p[1]), m[2].max(p[2])]
            })
        })
        .reduce(
            || [0.; 3],
            |a, b| [a[0].max(b[0]), a[1].max(b[1]), a[2].max(b[2])],
        );
    let [cx, cy] = centre;
    // A very narrow image has no room for a tile inside the search margin.
    let rows = h.saturating_sub(2 * margin) / tile;
    let columns = w.saturating_sub(2 * margin) / tile;
    let tiles: Vec<[usize; 2]> = (0..rows)
        .flat_map(|ty| (0..columns).map(move |tx| [tx, ty]))
        .map(|[tx, ty]| [margin + tx * tile, margin + ty * tile])
        .collect();
    let at = |x: usize, y: usize| pixels[y * w + x];
    // Edge strength across the radius in green, relative to the tile's brightness;
    // tiles near the centre, with clipped pixels or too dark are skipped.
    let mut scored: Vec<(f32, [usize; 2])> = tiles
        .par_iter()
        .filter_map(|&[x0, y0]| {
            let (mx, my) = (
                x0 as f32 + tile as f32 * 0.5 - cx,
                y0 as f32 + tile as f32 * 0.5 - cy,
            );
            let rho = (mx * mx + my * my).sqrt();
            if rho < 0.15 * half {
                return None;
            }
            let (ux, uy) = (mx / rho, my / rho);
            let (mut energy, mut sum) = (0f32, 0f32);
            for y in y0..y0 + tile {
                for x in x0..x0 + tile {
                    let p = at(x, y);
                    if (0..3).any(|c| p[c] >= 0.97 * clip[c]) {
                        return None;
                    }
                    let gx = at(x + 1, y)[1] - at(x - 1, y)[1];
                    let gy = at(x, y + 1)[1] - at(x, y - 1)[1];
                    let g = gx * ux + gy * uy;
                    energy += g * g;
                    sum += p[1];
                }
            }
            let mean = sum / (tile * tile) as f32;
            (mean > 1e-3).then_some((energy / (mean * mean), [x0, y0]))
        })
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    scored.truncate(TILES);
    let search = (SEARCH as f32 * w.max(h) as f32 / 6000.).ceil() as i32;
    scored
        .par_iter()
        .filter_map(|&(_, [x0, y0])| {
            let (mx, my) = (
                x0 as f32 + tile as f32 * 0.5 - cx,
                y0 as f32 + tile as f32 * 0.5 - cy,
            );
            let rho = (mx * mx + my * my).sqrt();
            let u = [mx / rho, my / rho];
            let window = Window {
                pixels,
                w,
                x0,
                y0,
                size: tile,
                u,
            };
            let [red_costs, blue_costs] = window.costs(search);
            let red = window.shift(0, &red_costs, search)?;
            let blue = window.shift(2, &blue_costs, search)?;
            Some(Shift {
                r: rho / half,
                rho,
                // Outward displacement of the channel, the opposite of the green offset
                // that matches it.
                shift: [-red.0, -blue.0],
                weight: [red.1, blue.1],
            })
        })
        .collect()
}

struct Window<'a> {
    pixels: &'a [[f32; 3]],
    w: usize,
    x0: usize,
    y0: usize,
    size: usize,
    /// Unit vector pointing away from the optical centre.
    u: [f32; 2],
}
impl Window<'_> {
    /// Green at (x, y) + s·u, bilinear.
    fn green(&self, x: usize, y: usize, s: f32) -> f32 {
        let fx = x as f32 + s * self.u[0];
        let fy = y as f32 + s * self.u[1];
        let (ix, iy) = (fx.floor(), fy.floor());
        let (tx, ty) = (fx - ix, fy - iy);
        let (ix, iy) = (ix as usize, iy as usize);
        let g = |x: usize, y: usize| self.pixels[y * self.w + x][1];
        let top = g(ix, iy) + (g(ix + 1, iy) - g(ix, iy)) * tx;
        let bottom = g(ix, iy + 1) + (g(ix + 1, iy + 1) - g(ix, iy + 1)) * tx;
        top + (bottom - top) * ty
    }
    fn points(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
        (self.y0..self.y0 + self.size)
            .flat_map(move |y| (self.x0..self.x0 + self.size).map(move |x| (x, y)))
    }
    /// Red's and blue's [`residual`](Self::residual) at each whole shift from
    /// `-search` to `search`.
    fn costs(&self, search: i32) -> [Vec<f32>; 2] {
        let (red, blue) = (-search..=search)
            .map(|s| self.residual(s as f32))
            .map(|[r, b]| (r, b))
            .unzip();
        [red, blue]
    }
    /// For red and blue, least squares of channel ≈ a·green(s) + b: the fraction
    /// of the channel's variance left unexplained. Both read the same greens.
    fn residual(&self, s: f32) -> [f32; 2] {
        let n = (self.size * self.size) as f32;
        let (mut sg, mut sgg) = (0f32, 0f32);
        let (mut sv, mut svv, mut sgv) = ([0f32; 2], [0f32; 2], [0f32; 2]);
        for (x, y) in self.points() {
            let g = self.green(x, y, s);
            let p = self.pixels[y * self.w + x];
            sg += g;
            sgg += g * g;
            for (k, v) in [p[0], p[2]].into_iter().enumerate() {
                sv[k] += v;
                svv[k] += v * v;
                sgv[k] += g * v;
            }
        }
        std::array::from_fn(|k| {
            let vg = sgg - sg * sg / n;
            let vv = svv[k] - sv[k] * sv[k] / n;
            let cov = sgv[k] - sg * sv[k] / n;
            if vg <= 0. || vv <= 0. {
                return 1.;
            }
            1. - cov * cov / (vg * vv)
        })
    }
    /// Where channel `c` is displaced along the radius relative to green, in pixels,
    /// and the measurement's weight, or `None` when the tile gives no clear answer;
    /// `costs` are its residuals at each whole shift ([`costs`](Self::costs)).
    fn shift(&self, c: usize, costs: &[f32], search: i32) -> Option<(f32, f32)> {
        let best = (0..costs.len()).min_by(|a, b| costs[*a].total_cmp(&costs[*b]))?;
        if best == 0 || best == costs.len() - 1 {
            return None;
        }
        // Parabola through the best integer shift and its neighbours.
        let (a, b, d) = (costs[best - 1], costs[best], costs[best + 1]);
        let curvature = a - 2. * b + d;
        if curvature <= 0. {
            return None;
        }
        let mut s = (best as i32 - search) as f32 + 0.5 * (a - d) / curvature;
        // Gauss–Newton on channel ≈ a·green(s) + b, where green(s + δ) ≈ green(s) +
        // δ·∂green/∂u.
        let mut weight = 0.;
        let mut fit = 1.;
        for _ in 0..3 {
            let mut m = [[0f64; 3]; 3];
            let mut rhs = [0f64; 3];
            let mut vsum = [0f64; 2];
            for (x, y) in self.points() {
                let g = self.green(x, y, s) as f64;
                let dg = (self.green(x, y, s + 0.5) - self.green(x, y, s - 0.5)) as f64;
                let v = self.pixels[y * self.w + x][c] as f64;
                let row = [g, 1., dg];
                for i in 0..3 {
                    for j in 0..3 {
                        m[i][j] += row[i] * row[j];
                    }
                    rhs[i] += row[i] * v;
                }
                vsum[0] += v;
                vsum[1] += v * v;
            }
            let [gain, offset, slope] = solve3(m, rhs)?;
            if gain <= 1e-6 {
                return None;
            }
            let step = (slope / gain) as f32;
            s += step.clamp(-0.5, 0.5);
            let n = (self.size * self.size) as f64;
            let var = vsum[1] - vsum[0] * vsum[0] / n;
            // Residual variance of the fit, from the normal equations.
            let explained = gain * rhs[0] + offset * rhs[1] + slope * rhs[2];
            let sse = (vsum[1] - explained).max(0.);
            fit = if var > 0. { (sse / var) as f32 } else { 1. };
            // Information about the shift: the gradient energy, scaled to this
            // channel's level, divided by the residual.
            weight = (m[2][2] * gain * gain / (sse / n).max(1e-12)) as f32;
        }
        if s.is_nan() || s.abs() > search as f32 || fit > 0.1 {
            return None;
        }
        Some((s, weight))
    }
}

/// Solves the 3×3 system `m · x = b`, or `None` when it is singular.
fn solve3(m: [[f64; 3]; 3], b: [f64; 3]) -> Option<[f64; 3]> {
    let det = |a: [[f64; 3]; 3]| {
        a[0][0] * (a[1][1] * a[2][2] - a[1][2] * a[2][1])
            - a[0][1] * (a[1][0] * a[2][2] - a[1][2] * a[2][0])
            + a[0][2] * (a[1][0] * a[2][1] - a[1][1] * a[2][0])
    };
    let d = det(m);
    if d.abs() < 1e-30 || !d.is_finite() {
        return None;
    }
    let mut out = [0.; 3];
    for (i, o) in out.iter_mut().enumerate() {
        let mut a = m;
        for r in 0..3 {
            a[r][i] = b[r];
        }
        *o = det(a) / d;
    }
    Some(out)
}

/// Enough measurements, over enough of the radius, to fit every term, and so to say a
/// photo is free of aberration rather than that its corners were barely sampled.
fn well_spread(shifts: &[Shift]) -> bool {
    let spread = shifts.iter().map(|s| s.r).fold(0f32, f32::max)
        - shifts.iter().map(|s| s.r).fold(1f32, f32::min);
    shifts.len() >= 150 && spread > 0.5
}

/// Robust weighted fit of channel `c`'s shifts as ρ·(k0 + k1 r² + k2 r⁴): returns the
/// coefficients, or `None` with too few measurements.
fn fit_scale(shifts: &[Shift], c: usize) -> Option<[f32; 3]> {
    if shifts.len() < 24 {
        return None;
    }
    // Fewer terms when the measurements cover the radius poorly.
    let spread = shifts.iter().map(|s| s.r).fold(0f32, f32::max)
        - shifts.iter().map(|s| s.r).fold(1f32, f32::min);
    let terms = if well_spread(shifts) {
        3
    } else if shifts.len() >= 60 && spread > 0.3 {
        2
    } else {
        1
    };
    let basis = |s: &Shift| {
        let r2 = s.r * s.r;
        [s.rho, s.rho * r2, s.rho * r2 * r2]
    };
    let mut k = [0f32; 3];
    let mut robust = vec![1f32; shifts.len()];
    for _ in 0..8 {
        let mut m = [[0f64; 3]; 3];
        let mut b = [0f64; 3];
        for (s, rw) in shifts.iter().zip(&robust) {
            let f = basis(s);
            let wt = (s.weight[c] * rw) as f64;
            for i in 0..3 {
                for j in 0..3 {
                    m[i][j] += wt * (f[i] * f[j]) as f64;
                }
                b[i] += wt * (f[i] * s.shift[c]) as f64;
            }
        }
        // Unused terms are pinned to zero.
        for i in terms..3 {
            m[i] = [0.; 3];
            for row in &mut m {
                row[i] = 0.;
            }
            m[i][i] = 1.;
            b[i] = 0.;
        }
        let x = solve3(m, b)?;
        k = x.map(|v| v as f32);
        // Tukey biweight on residuals in pixels, scaled by their median deviation.
        let residuals: Vec<f32> = shifts
            .iter()
            .map(|s| {
                let f = basis(s);
                s.shift[c] - (k[0] * f[0] + k[1] * f[1] + k[2] * f[2])
            })
            .collect();
        let mut abs: Vec<f32> = residuals.iter().map(|r| r.abs()).collect();
        abs.sort_by(f32::total_cmp);
        let scale = (abs[abs.len() / 2] * 1.4826).max(0.05) * 4.685;
        for (rw, r) in robust.iter_mut().zip(&residuals) {
            let t = r / scale;
            *rw = if t.abs() < 1. {
                (1. - t * t).powi(2)
            } else {
                0.
            };
        }
    }
    k.iter().all(|v| v.is_finite()).then_some(k)
}

type RawMeasurement = std::sync::Arc<OnceLock<Option<AutoCa>>>;
type RawCache = Mutex<Recent<std::path::PathBuf, (Stamp, RawMeasurement)>>;

fn raw_cache() -> &'static RawCache {
    static CACHE: OnceLock<RawCache> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

pub fn enabled(adjustments: &serde_json::Value) -> bool {
    adjustments["autoLateralCa"].as_bool().unwrap_or(false)
}

fn stamp(path: &std::path::Path) -> Option<Stamp> {
    let metadata = std::fs::metadata(path).ok()?;
    Some((metadata.len(), metadata.modified().ok()))
}

/// Whether [`measure_raw`] would answer for `path` without measuring.
pub fn is_measured(path: &std::path::Path) -> bool {
    let Some(stamp) = stamp(path) else {
        return false;
    };
    let in_memory = raw_cache()
        .lock()
        .unwrap()
        .get(path)
        .is_some_and(|(cached, entry)| *cached == stamp && entry.get().is_some());
    in_memory || ca_fits::load(path, stamp).is_some()
}

/// For "clear metadata cache", which deletes the stored fits.
pub fn forget_measurements() {
    *raw_cache().lock().unwrap() = Default::default();
    ca_fits::forget();
}

/// Full-size pre-NR inputs to develop, normally demosaiced camera channels
/// before colour conversion and highlight reconstruction. All recipes of the
/// same source reuse the fit, and later sessions read it back: a change that
/// gives other fits has to raise `VERSION` in `rapidroom_ca_fits`.
pub fn measure_raw(path: &std::path::Path) -> Option<AutoCa> {
    if crate::library::file_ops::is_cloud_placeholder(path) {
        return None;
    }
    let stamp = stamp(path)?;
    let entry = {
        let mut cache = raw_cache().lock().unwrap();
        if let Some((cached_stamp, entry)) = cache.get(path)
            && *cached_stamp == stamp
        {
            entry.clone()
        } else {
            let entry = RawMeasurement::default();
            cache.insert(path.to_owned(), (stamp, entry.clone()));
            entry
        }
    };
    let mut is_read = true;
    let fit = *entry.get_or_init(|| {
        if let Some(fit) = ca_fits::load(path, stamp) {
            return fit;
        }
        let Ok(bytes) = crate::library::file_ops::read_source_bytes(path) else {
            is_read = false;
            return None;
        };
        let result =
            std::panic::catch_unwind(move || crate::decode::raw_processing::develop_for_ca(&bytes));
        let image = result.ok()?.ok()?;
        let fit = verdict(fit_shifts(
            bytemuck::cast_slice(image.as_raw()),
            image.width(),
            image.height(),
            [0.5, 0.5],
        ));
        if self::stamp(path) == Some(stamp) {
            ca_fits::save(path, stamp, fit);
        }
        fit
    });
    if !is_read {
        // Not measured: the next call tries again.
        raw_cache().lock().unwrap().remove(path);
    }
    fit
}

struct Entry {
    long_edge: u32,
    fit: Option<AutoCa>,
}

fn cache() -> &'static Mutex<Recent<String, Entry>> {
    static CACHE: OnceLock<Mutex<Recent<String, Entry>>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// What the cache keeps for a measurement. Too little to correct counts as "measured
/// clean" ([`AutoCa::NONE`]) only when the measurements were plentiful and wide-spread;
/// a thin one (few corner edges) says nothing, so the lens table's CA is left alone.
fn verdict(measured: Option<(AutoCa, f32, f32, bool)>) -> Option<AutoCa> {
    let (fit, largest, half, solid) = measured?;
    if largest >= MIN_SHIFT * half / 3606. {
        Some(fit)
    } else {
        solid.then_some(AutoCa::NONE)
    }
}

/// Measures `image` for the source file `path` and keeps the result. An image no
/// larger than one already measured for the file is not measured again, and a larger
/// one replaces a measurement made on a reduced copy.
pub fn prime(path: &str, image: &image::DynamicImage) {
    let long_edge = image.width().max(image.height());
    if cache()
        .lock()
        .unwrap()
        .get(path)
        .is_some_and(|entry| entry.long_edge >= long_edge)
    {
        return;
    }
    let converted;
    let rgb = match image.as_rgb32f() {
        Some(buffer) => buffer,
        None => {
            converted = image.to_rgb32f();
            &converted
        }
    };
    let pixels: &[[f32; 3]] = bytemuck::cast_slice(rgb.as_raw());
    let (w, h) = (rgb.width(), rgb.height());
    let fit = verdict(fit_shifts(pixels, w, h, [0.5, 0.5]));
    cache()
        .lock()
        .unwrap()
        .insert(path.to_owned(), Entry { long_edge, fit });
}

/// [`prime`], when the edit asks for Remove Chromatic Aberration.
pub fn prime_for_edit(path: &str, image: &image::DynamicImage, adjustments: &serde_json::Value) {
    if enabled(adjustments) && !is_raw(path) {
        prime(path, image);
    }
}

/// The measurement [`prime`] made for `path`: [`AutoCa::NONE`] when the photo shows no
/// aberration worth correcting, `None` when it could not be measured or too thinly to
/// say it is clean.
pub fn measured(path: &str) -> Option<AutoCa> {
    cache().lock().unwrap().get(path)?.fit
}

pub fn is_raw(path: &str) -> bool {
    crate::decode::formats::is_raw_file(crate::library::sidecars::parse_virtual_path(path).0)
}

pub fn forget(path: &str) {
    cache().lock().unwrap().remove(path);
    raw_cache()
        .lock()
        .unwrap()
        .remove(&crate::library::sidecars::parse_virtual_path(path).0);
}

#[cfg(test)]
mod tests {
    use super::*;

    const CENTRE: [f32; 2] = [0.5, 0.5];

    /// A grid of soft-edged discs, with red and blue scaled about the centre.
    fn scene(w: u32, h: u32, red: f32, blue: f32) -> Vec<[f32; 3]> {
        let (cx, cy) = (w as f32 * CENTRE[0], h as f32 * CENTRE[1]);
        let value = |x: f32, y: f32| {
            let (gx, gy) = ((x / 37.).fract() - 0.5, (y / 37.).fract() - 0.5);
            let d = (gx * gx + gy * gy).sqrt() * 37.;
            0.1 + 0.6 * (1. / (1. + ((d - 11.) / 1.2).exp()))
        };
        let mut px = Vec::with_capacity((w * h) as usize);
        for y in 0..h {
            for x in 0..w {
                let (dx, dy) = (x as f32 + 0.5 - cx, y as f32 + 0.5 - cy);
                let at = |k: f32| value(cx + dx / k + 1000., cy + dy / k + 1000.);
                px.push([at(red), at(1.), at(blue)]);
            }
        }
        px
    }

    #[test]
    fn measures_a_known_scale() {
        let (w, h) = (1500, 1000);
        // Red magnified by 0.08% and blue shrunk by 0.05%: 0.72 and 0.45 px at the corner.
        let px = scene(w, h, 1.0008, 0.9995);
        let fit = estimate(&px, w, h, CENTRE).expect("aberration found");
        for r in [0.3, 0.6, 0.9] {
            assert!(
                (fit.scale(0, r) - 1.0008).abs() < 0.0001,
                "{}",
                fit.scale(0, r)
            );
            assert!(
                (fit.scale(1, r) - 0.9995).abs() < 0.0001,
                "{}",
                fit.scale(1, r)
            );
        }
    }

    #[test]
    fn extends_measured_ca_toward_the_corner() {
        let offset = |r: f32| {
            let r2 = r * r;
            0.00015 + 0.001 * r2 + 0.0004 * r2 * r2
        };
        // Sample a known radial scale on tiles with broad coverage and no
        // measurements at the corner being checked.
        let shifts: Vec<_> = (0..200)
            .map(|i| {
                let r = 0.16 + 0.66 * i as f32 / 199.0;
                let rho = 3606.0 * r;
                let shift = rho * offset(r);
                Shift {
                    r,
                    rho,
                    shift: [shift, -shift],
                    weight: [1.0; 2],
                }
            })
            .collect();
        let fit = AutoCa {
            red: fit_scale(&shifts, 0).expect("red fit"),
            blue: fit_scale(&shifts, 1).expect("blue fit"),
            reach: shifts[159].r,
        };
        let corner = 0.95;
        let expected = [1.0 + offset(corner), 1.0 - offset(corner)];
        for (channel, expected) in expected.into_iter().enumerate() {
            let held_error = (fit.scale(channel, fit.reach) - expected).abs();
            let corner_error = (fit.scale(channel, corner) - expected).abs();
            assert!(
                corner_error < held_error * 0.7,
                "{fit:?}, channel {channel}: {corner_error} vs {held_error}"
            );
        }
    }

    #[test]
    fn limits_corner_extension_for_thin_or_steep_fits() {
        let shifts: Vec<_> = (0..100)
            .map(|i| {
                let r = 0.2 + 0.5 * i as f32 / 100.0;
                let rho = 3606.0 * r;
                let shift = rho * (-0.0004 + 0.004 * r * r);
                Shift {
                    r,
                    rho,
                    shift: [shift, -shift],
                    weight: [1.0; 2],
                }
            })
            .collect();
        let fit = AutoCa {
            red: fit_scale(&shifts, 0).expect("thin red fit"),
            blue: fit_scale(&shifts, 1).expect("thin blue fit"),
            reach: shifts[79].r,
        };
        for channel in 0..2 {
            assert_eq!(fit.scale(channel, 1.0), fit.scale(channel, fit.reach));
        }

        let steep = AutoCa {
            red: [0.0, 0.0, 0.01],
            blue: [0.0, 0.0, -0.01],
            ..fit
        };
        for channel in 0..2 {
            let corner = steep.scale(channel, 1.0);
            assert!((corner - steep.scale(channel, steep.reach)).abs() < 0.000401);
            assert_eq!(corner, steep.scale(channel, 1.2));
        }
    }

    /// The warp that applies the measurement undoes the aberration it measured: what
    /// the corrected image still shows is a fraction of what the scene had.
    #[test]
    fn the_lens_warp_applies_the_measurement() {
        use crate::render::geometry::{GeometryParams, warp_image_geometry};
        let (w, h) = (1500, 1000);
        let px = scene(w, h, 1.0008, 0.9995);
        let fit = estimate(&px, w, h, CENTRE).expect("aberration found");
        let rgb: Vec<f32> = px.iter().flatten().copied().collect();
        let image =
            image::DynamicImage::ImageRgb32F(image::Rgb32FImage::from_vec(w, h, rgb).unwrap());
        let corrected = warp_image_geometry(
            &image,
            GeometryParams {
                lens_tca_auto: Some(fit),
                ..Default::default()
            },
        )
        .to_rgb32f();
        let pixels: &[[f32; 3]] = bytemuck::cast_slice(corrected.as_raw());
        if let Some(left) = estimate(pixels, w, h, CENTRE) {
            for r in [0.3, 0.6, 0.9] {
                assert!(
                    (left.scale(0, r) - 1.0).abs() < 0.00015,
                    "{}",
                    left.scale(0, r)
                );
                assert!(
                    (left.scale(1, r) - 1.0).abs() < 0.00015,
                    "{}",
                    left.scale(1, r)
                );
            }
        }
    }

    /// Prints what lateral CA is left in rendered images, as the displacement of red and
    /// blue against green at radius 0.7, in pixels (positive: outward), and the largest
    /// shift the fit would make. `AUTO_CA_IMAGES=a.tiff,b.tiff cargo test --lib
    /// measure_rendered_images -- --ignored --nocapture`.
    #[test]
    #[ignore = "measurement tool: reads the images named in AUTO_CA_IMAGES"]
    fn measure_rendered_images() {
        for path in std::env::var("AUTO_CA_IMAGES")
            .unwrap_or_default()
            .split(',')
        {
            if path.is_empty() {
                continue;
            }
            let image = image::open(path).expect("readable image").to_rgb32f();
            let (w, h) = image.dimensions();
            let pixels: &[[f32; 3]] = bytemuck::cast_slice(image.as_raw());
            match fit_shifts(pixels, w, h, CENTRE) {
                Some((fit, largest, half, _)) => {
                    for r in [0.5, 0.7, 0.9] {
                        let at = |c: usize| (fit.scale(c, r) - 1.0) * r * half;
                        println!(
                            "MEASURE {path} {w}x{h} r={r:.1} red {:+.3} px blue {:+.3} px largest {largest:.3} px",
                            at(0),
                            at(1)
                        );
                    }
                }
                None => println!("MEASURE {path} {w}x{h} no fit"),
            }
        }
    }

    /// Writes a copy of an image with a known lateral CA, for validating a measurement
    /// against what was injected: `AUTO_CA_INJECT=in.tiff,out.tiff,red,blue` scales red
    /// and blue about the centre by `1 + red` and `1 + blue`, and prints what the
    /// estimator reads back and what is left after the CPU warp applies that reading.
    #[test]
    #[ignore = "measurement tool: reads AUTO_CA_INJECT"]
    fn inject_known_ca() {
        use crate::render::geometry::{GeometryParams, warp_image_geometry};
        let spec = std::env::var("AUTO_CA_INJECT").unwrap_or_default();
        let [input, output, red, blue] = spec.split(',').collect::<Vec<_>>()[..] else {
            return;
        };
        let (red, blue): (f32, f32) = (red.parse().unwrap(), blue.parse().unwrap());
        let image = image::DynamicImage::ImageRgb32F(image::open(input).unwrap().to_rgb32f());
        let injected = warp_image_geometry(
            &image,
            GeometryParams {
                lens_tca_auto: Some(AutoCa {
                    red: [red, 0.0, 0.0],
                    blue: [blue, 0.0, 0.0],
                    reach: 10.0,
                }),
                ..Default::default()
            },
        );
        injected.to_rgb16().save(output).unwrap();
        let (w, h) = (injected.width(), injected.height());
        let half = ((w * w + h * h) as f32).sqrt() * 0.5;
        let rgb = injected.to_rgb32f();
        let pixels: &[[f32; 3]] = bytemuck::cast_slice(rgb.as_raw());
        let read = estimate(pixels, w, h, CENTRE).expect("injected CA is found");
        let px = |fit: &AutoCa, c: usize| (fit.scale(c, 0.7) - 1.0) * 0.7 * half;
        println!(
            "INJECT {input} injected red {:+.3} px blue {:+.3} px at r=0.7; read red {:+.3} blue {:+.3}",
            red * 0.7 * half,
            blue * 0.7 * half,
            px(&read, 0),
            px(&read, 1)
        );
        let corrected = warp_image_geometry(
            &injected,
            GeometryParams {
                lens_tca_auto: Some(read),
                ..Default::default()
            },
        )
        .to_rgb32f();
        let pixels: &[[f32; 3]] = bytemuck::cast_slice(corrected.as_raw());
        match fit_shifts(pixels, w, h, CENTRE) {
            Some((left, ..)) => println!(
                "INJECT {input} after CPU correction: red {:+.3} px blue {:+.3} px",
                px(&left, 0),
                px(&left, 1)
            ),
            None => println!("INJECT {input} after CPU correction: no fit"),
        }
    }

    #[test]
    fn finds_nothing_in_a_corrected_scene() {
        let (w, h) = (1500, 1000);
        assert!(estimate(&scene(w, h, 1., 1.), w, h, CENTRE).is_none());
    }

    #[test]
    fn only_a_solid_measurement_can_call_a_photo_clean() {
        let fit = AutoCa {
            red: [0.001, 0.0, 0.0],
            blue: [0.0; 3],
            reach: 0.8,
        };
        let half = 3606.;
        // Corrections of 0.5 px are kept; of 0.01 px are clean when solid, unknown when thin.
        assert_eq!(verdict(Some((fit, 0.5, half, false))), Some(fit));
        assert_eq!(verdict(Some((fit, 0.5, half, true))), Some(fit));
        assert_eq!(verdict(Some((fit, 0.01, half, true))), Some(AutoCa::NONE));
        assert_eq!(verdict(Some((fit, 0.01, half, false))), None);
        assert_eq!(verdict(None), None);
    }

    #[test]
    fn a_thin_measurement_does_not_count_as_clean() {
        let mk = |n: usize, r0: f32, r1: f32| -> Vec<Shift> {
            (0..n)
                .map(|i| Shift {
                    r: r0 + (r1 - r0) * i as f32 / n as f32,
                    rho: 1.0,
                    shift: [0.0; 2],
                    weight: [1.0; 2],
                })
                .collect()
        };
        assert!(well_spread(&mk(400, 0.1, 0.9)));
        assert!(!well_spread(&mk(100, 0.1, 0.9)), "few tiles");
        assert!(!well_spread(&mk(400, 0.6, 0.9)), "only the corners");
    }

    #[test]
    fn narrow_images_have_no_tiles() {
        let (w, h) = (30_000, 64);
        assert!(estimate(&vec![[0.5; 3]; w * h], w as u32, h as u32, CENTRE).is_none());
    }
}
