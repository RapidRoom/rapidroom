//! Finds the shadows of dust on the sensor (#1100). The method, a blob search over several sizes
//! followed by tests of each spot against its own surroundings, comes from Chromaforge
//! (`emmertex/chromaforge@680e824`, GPL-3.0-or-later), with its disc size, blur ratio, colour and texture
//! rules. The other limits are measured on our own photos.
//!
//! What a dust shadow looks like: darker by the same share in all colours, round, alone, soft, and on
//! smooth ground. Its size on the sensor falls with the f-number and its depth rises with the f-number
//! squared, because the light comes from the lens opening through the filter glass the dust sits on.
//! Everything else that is small and dark stays: a missed spot costs a click, a healed bird is a loss.

use std::sync::Arc;

use image::{DynamicImage, Rgb32FImage};
use rayon::prelude::*;

use crate::render::color_space::srgb_decode;

/// Long edge the search works at. The smallest real shadows are still about 4 pixels wide there.
const SEARCH_EDGE: usize = 1760;
/// Below this f-number dust is too faint and too wide to tell from the picture.
const MIN_APERTURE: f64 = 5.5;
/// Blur radius (sigma) of a shadow on the sensor times the f-number, in millimetres.
const SHADOW_MM: (f64, f64) = (0.45, 1.4);
/// Share of the light the darkest shadow takes: this times the square of the f-number over 22, and
/// never more than the second value, because small shadows blur.
const DARKEST: (f64, f64) = (0.3, 0.2);
const SIZE_STEP: f32 = 1.3;
const MIN_SIGMA: f32 = 1.3;
/// Levels from here on may be clipped in one of the channels.
const BRIGHTEST: f32 = 0.95;
const DISC: f32 = 1.3;
const RING: (f32, f32) = (2.0, 3.2);
/// The wider surroundings, in sigmas: for unevenness and for the variation of the light.
const NEARBY: (f32, f32, f32) = (3.0, 12.0, 16.0);
const FULL_FRAME_MM: f64 = 36.0;

/// How strict the tests are. All shares are of the light around the spot.
#[derive(Clone, Copy)]
pub struct Rules {
    min_dip: f32,
    /// Response of the blob filter over the texture around it.
    contrast: f32,
    /// Texture of the surroundings over the depth of the spot.
    texture: f32,
    elongation: f32,
    slope: f32,
    /// Equally strong spots close by: one can be a second dust spot, more are a pattern.
    neighbours: usize,
    /// Share of the wider surroundings that is about as uneven as the spot: scraps of cloud, waves.
    busy: f32,
    /// How much the light varies in the wider surroundings: the horizon, roofs, branches.
    variation: f32,
    /// Width over that of the smallest shadow at this f-number. Birds are sharper than any shadow.
    width: f32,
}

/// Nothing is known but the picture.
pub const SEARCH: Rules = Rules {
    min_dip: 0.008,
    contrast: 2.0,
    texture: 0.4,
    elongation: 1.8,
    slope: 0.012,
    neighbours: 1,
    busy: 0.05,
    variation: 0.06,
    width: 1.05,
};

/// Another photo of the same camera has dust at this very place.
pub const EXPECTED: Rules = Rules {
    min_dip: 0.006,
    contrast: 1.6,
    texture: 0.5,
    elongation: 2.0,
    slope: 0.02,
    neighbours: 3,
    busy: 0.12,
    variation: 0.1,
    width: 1.0,
};

#[derive(Clone, Copy)]
pub struct Optics {
    pub aperture: f64,
    /// Long edge of the sensor in millimetres, if the photo says so.
    pub sensor_mm: Option<f64>,
}

impl Optics {
    pub fn shows_dust(&self) -> bool {
        self.aperture >= MIN_APERTURE
    }
}

/// A shadow in pixels of the decoded photo.
#[derive(Clone, Copy, Debug)]
pub struct Dust {
    pub x: f64,
    pub y: f64,
    /// From here on the shadow is no longer visible.
    pub radius: f64,
}

struct Plane {
    width: usize,
    height: usize,
    data: Vec<f32>,
}

impl Plane {
    fn at(&self, x: usize, y: usize) -> f32 {
        self.data[y * self.width + x]
    }

    fn zip(&self, other: &Self, combine: impl Fn(f32, f32) -> f32 + Sync) -> Self {
        let data = self
            .data
            .par_iter()
            .zip(&other.data)
            .map(|(&a, &b)| combine(a, b))
            .collect();
        Self { data, ..*self }
    }

    fn blurred(&self, sigma: f32) -> Self {
        let reach = (4.0 * sigma).ceil() as usize;
        let mut kernel: Vec<f32> = (0..=reach)
            .map(|i| (-0.5 * (i as f32 / sigma).powi(2)).exp())
            .collect();
        let sum = kernel[0] + 2.0 * kernel[1..].iter().sum::<f32>();
        kernel.iter_mut().for_each(|weight| *weight /= sum);
        let (width, height) = (self.width, self.height);
        let mirror = |i: isize, size: usize| {
            let last = size as isize - 1;
            (last - (last - i.abs()).abs()).clamp(0, last) as usize
        };
        let mut rows = vec![0.0; width * height];
        rows.par_chunks_mut(width).enumerate().for_each(|(y, out)| {
            let row = &self.data[y * width..(y + 1) * width];
            let padded: Vec<f32> = (-(reach as isize)..(width + reach) as isize)
                .map(|x| row[mirror(x, width)])
                .collect();
            for (x, value) in out.iter_mut().enumerate() {
                let window = &padded[x..=x + 2 * reach];
                *value = window[reach] * kernel[0]
                    + (1..=reach)
                        .map(|i| (window[reach - i] + window[reach + i]) * kernel[i])
                        .sum::<f32>();
            }
        });
        let mut data = vec![0.0; width * height];
        data.par_chunks_mut(width).enumerate().for_each(|(y, out)| {
            for i in 0..=2 * reach {
                let from = mirror(y as isize + i as isize - reach as isize, height) * width;
                let weight = kernel[i.abs_diff(reach)];
                for (value, source) in out.iter_mut().zip(&rows[from..from + width]) {
                    *value += weight * source;
                }
            }
        });
        Self { data, ..*self }
    }

    /// About a Gaussian blur, in the same time for every size.
    fn spread(&self, sigma: f32) -> Self {
        let radius = ((4.0 * sigma * sigma + 1.0).sqrt() / 2.0).round().max(1.0) as usize;
        let once = self.boxed(radius);
        once.boxed(radius).boxed(radius)
    }

    fn boxed(&self, radius: usize) -> Self {
        self.boxed_rows(radius).turned().boxed_rows(radius).turned()
    }

    fn boxed_rows(&self, radius: usize) -> Self {
        let mut data = vec![0.0; self.data.len()];
        data.par_chunks_mut(self.width)
            .zip(self.data.par_chunks(self.width))
            .for_each(|(out, row)| {
                let last = row.len() - 1;
                let mut sum: f64 = row[..radius.min(row.len())].iter().map(|&v| v as f64).sum();
                let mut count = radius.min(row.len());
                for x in 0..row.len() {
                    if x + radius <= last {
                        sum += row[x + radius] as f64;
                        count += 1;
                    }
                    if x > radius {
                        sum -= row[x - radius - 1] as f64;
                        count -= 1;
                    }
                    out[x] = (sum / count as f64) as f32;
                }
            });
        Self { data, ..*self }
    }

    fn turned(&self) -> Self {
        let mut data = vec![0.0; self.data.len()];
        data.par_chunks_mut(self.height)
            .enumerate()
            .for_each(|(x, column)| {
                for (y, value) in column.iter_mut().enumerate() {
                    *value = self.at(x, y);
                }
            });
        Self {
            width: self.height,
            height: self.width,
            data,
        }
    }
}

/// A decoded photo in linear light, made small enough for the search.
pub struct SmallPhoto {
    pub pixels: Arc<DynamicImage>,
    /// Pixels of the photo per pixel here, in both directions.
    pub factor: usize,
}

impl SmallPhoto {
    pub fn new(image: &DynamicImage, is_linear: bool) -> Self {
        let (full_width, full_height) = (image.width() as usize, image.height() as usize);
        let factor = ((full_width.max(full_height) + SEARCH_EDGE / 2) / SEARCH_EDGE).max(1);
        let (width, height) = (full_width / factor, full_height / factor);
        let owned;
        let (samples, channels): (&[f32], usize) = match image {
            DynamicImage::ImageRgb32F(image) => (image.as_raw(), 3),
            DynamicImage::ImageRgba32F(image) => (image.as_raw(), 4),
            other => {
                owned = other.to_rgb32f();
                (owned.as_raw(), 3)
            }
        };
        let share = 1.0 / (factor * factor) as f32;
        let mut small = Rgb32FImage::new(width as u32, height as u32);
        small
            .par_chunks_mut((width * 3).max(1))
            .enumerate()
            .for_each(|(y, out)| {
                for line in 0..factor {
                    let start = (y * factor + line) * full_width * channels;
                    let row = &samples[start..start + width * factor * channels];
                    for (pixel, block) in out
                        .as_chunks_mut::<3>()
                        .0
                        .iter_mut()
                        .zip(row.chunks_exact(factor * channels))
                    {
                        for sample in block.chunks_exact(channels) {
                            for (sum, &value) in pixel.iter_mut().zip(sample) {
                                let value = value.max(0.0);
                                *sum += share * if is_linear { value } else { srgb_decode(value) };
                            }
                        }
                    }
                }
            });
        Self {
            pixels: Arc::new(DynamicImage::ImageRgb32F(small)),
            factor,
        }
    }
}

struct Field {
    /// Linear colours, each channel over its mean.
    rgb: Vec<[f32; 3]>,
    luma: Plane,
    log: Plane,
    bright: Vec<bool>,
}

impl Field {
    fn new(photo: &SmallPhoto) -> Option<Self> {
        let pixels = photo.pixels.as_rgb32f()?;
        let (width, height) = (pixels.width() as usize, pixels.height() as usize);
        if width.min(height) < 64 {
            return None;
        }
        let mut rgb: Vec<[f32; 3]> = pixels.pixels().map(|pixel| pixel.0).collect();
        let bright = rgb
            .par_iter()
            .map(|pixel| pixel.iter().any(|&value| value >= BRIGHTEST))
            .collect();
        let total = rgb.iter().fold([0.0f64; 3], |sum, pixel| {
            [0, 1, 2].map(|c| sum[c] + pixel[c] as f64)
        });
        let mean = total.map(|sum| (sum / rgb.len() as f64).max(1e-6) as f32);
        rgb.par_iter_mut()
            .for_each(|pixel| *pixel = [0, 1, 2].map(|c| pixel[c] / mean[c]));
        let plane = |data| Plane {
            width,
            height,
            data,
        };
        let luma = plane(
            rgb.par_iter()
                .map(|[r, g, b]| 0.2126 * r + 0.7152 * g + 0.0722 * b)
                .collect::<Vec<f32>>(),
        );
        let log = plane(luma.data.par_iter().map(|v| v.max(1e-4).ln()).collect());
        Some(Self {
            rgb,
            luma,
            log,
            bright,
        })
    }

    /// Tests the spot at `x`, `y`. The surroundings are a plane fitted to a ring, so that the slope
    /// of a sky does not count.
    fn spot(
        &self,
        (x, y): (usize, usize),
        sigma: f32,
        max_dip: f32,
        rules: &Rules,
    ) -> Option<Spot> {
        let (width, height) = (self.luma.width, self.luma.height);
        let disc = DISC * sigma;
        let (ring_from, ring_to) = (RING.0 * disc, RING.1 * disc);
        let reach = ring_to.ceil() as usize;
        if x < reach || y < reach || x + reach >= width || y + reach >= height {
            return None;
        }
        let window: Vec<(f32, f32, f32, usize)> = (y - reach..=y + reach)
            .flat_map(|py| (x - reach..=x + reach).map(move |px| (px, py)))
            .filter_map(|(px, py)| {
                let (dx, dy) = (px as f32 - x as f32, py as f32 - y as f32);
                let distance = dx.hypot(dy);
                (distance <= ring_to).then_some((dx, dy, distance, py * width + px))
            })
            .collect();
        if window.iter().any(|&(.., i)| self.bright[i]) {
            return None;
        }
        let ring: Vec<(f32, f32, f32)> = window
            .iter()
            .filter(|(.., distance, _)| *distance >= ring_from)
            .map(|&(dx, dy, _, i)| (dx, dy, self.luma.data[i]))
            .collect();
        let residuals = |[level, across, down]: [f32; 3]| -> Vec<f32> {
            ring.iter()
                .map(|(dx, dy, value)| value - level - across * dx - down * dy)
                .collect()
        };
        let mut plane = fit_plane(&ring)?;
        let first = residuals(plane);
        let limit = (3.0 * spread(&first)).max(1e-6);
        let kept: Vec<_> = ring
            .iter()
            .zip(&first)
            .filter(|(_, residual)| residual.abs() <= limit)
            .map(|(point, _)| *point)
            .collect();
        if kept.len() > 8 {
            plane = fit_plane(&kept)?;
        }
        let [level, across, down] = plane;
        if level <= 0.0 {
            return None;
        }
        let rest = residuals(plane);
        let mean = rest.iter().sum::<f32>() / rest.len() as f32;
        let deviation =
            (rest.iter().map(|r| (r - mean).powi(2)).sum::<f32>() / rest.len() as f32).sqrt();
        let texture = spread(&rest).max(0.6 * deviation) / level;
        let slope = across.hypot(down) * disc / level;

        let expected = |dx: f32, dy: f32| (level + across * dx + down * dy).max(1e-6);
        let mut inside = ([0.0f32; 3], 0.0f32);
        let mut around = ([0.0f32; 3], 0.0f32);
        for &(dx, dy, distance, i) in &window {
            let (sums, weight) = match distance {
                d if d <= disc => (&mut inside, level / expected(dx, dy)),
                d if d >= ring_from => (&mut around, 1.0),
                _ => continue,
            };
            (0..3).for_each(|c| sums.0[c] += self.rgb[i][c] * weight);
            sums.1 += 1.0;
        }
        let dips =
            [0, 1, 2].map(|c| 1.0 - (inside.0[c] / inside.1) / (around.0[c] / around.1).max(1e-6));
        let dip = dips.iter().sum::<f32>() / 3.0;
        let tint = dips.iter().map(|d| (d - dip).abs()).fold(0.0, f32::max);
        if !(rules.min_dip..=max_dip).contains(&dip)
            || tint > 0.25 * dip + 0.004
            || texture > rules.texture * dip
            || slope > rules.slope
        {
            return None;
        }

        let darkness = |dx: f32, dy: f32, i: usize| 1.0 - self.luma.data[i] / expected(dx, dy);
        let mut moments = [0.0f64; 6];
        for &(dx, dy, distance, i) in &window {
            let weight = (darkness(dx, dy, i) - 0.25 * dip) as f64;
            if distance <= 2.0 * disc && weight > 0.0 {
                let (dx, dy) = (dx as f64, dy as f64);
                for (sum, term) in moments
                    .iter_mut()
                    .zip([1.0, dx, dy, dx * dx, dy * dy, dx * dy])
                {
                    *sum += weight * term;
                }
            }
        }
        let [weight, sx, sy, sxx, syy, sxy] = moments;
        if weight <= 0.0 {
            return None;
        }
        let (cx, cy) = (sx / weight, sy / weight);
        if cx.hypot(cy) > 0.5 * sigma as f64 {
            return None;
        }
        let (vxx, vyy) = (sxx / weight - cx * cx, syy / weight - cy * cy);
        let vxy = sxy / weight - cx * cy;
        let half = (vxx + vyy) / 2.0;
        let apart = (half * half - (vxx * vyy - vxy * vxy)).max(0.0).sqrt();
        let elongation = ((half + apart) / (half - apart).max(1e-9)).sqrt() as f32;
        if elongation > rules.elongation {
            return None;
        }

        // Rings of one pixel around the middle, until the shadow has faded.
        let mut rings = vec![(0.0f32, 0.0f32); reach + 1];
        for &(dx, dy, _, i) in &window {
            let ring = (dx - cx as f32).hypot(dy - cy as f32).round() as usize;
            if let Some((sum, count)) = rings.get_mut(ring) {
                *sum += darkness(dx, dy, i);
                *count += 1.0;
            }
        }
        let radius = rings
            .iter()
            .enumerate()
            .skip(1)
            .find(|(_, (sum, count))| *count > 0.0 && sum / count < 0.12 * dip)
            .map_or(2.0 * disc, |(ring, _)| (ring as f32).min(2.0 * disc))
            .max(disc);
        Some(Spot {
            x: x as f64 + cx,
            y: y as f64 + cy,
            sigma,
            width: half.max(0.0).sqrt() as f32,
            radius,
        })
    }

    /// Whether the spot at `x`, `y` is the only thing far and wide on even ground.
    fn is_alone(
        &self,
        response: &Plane,
        (x, y): (usize, usize),
        sigma: f32,
        rules: &Rules,
    ) -> bool {
        let (from, uneven_to, to) = (NEARBY.0 * sigma, NEARBY.1 * sigma, NEARBY.2 * sigma);
        let reach = to as usize;
        let limit = 0.35 * response.at(x, y);
        let mut uneven = (0usize, 0usize);
        let mut light = (0.0f64, 0.0f64, 0.0f64);
        for py in y.saturating_sub(reach)..=(y + reach).min(self.log.height - 1) {
            for px in x.saturating_sub(reach)..=(x + reach).min(self.log.width - 1) {
                let distance = (px as f32 - x as f32).hypot(py as f32 - y as f32);
                if !(from..=to).contains(&distance) {
                    continue;
                }
                let value = self.log.at(px, py) as f64;
                light = (light.0 + 1.0, light.1 + value, light.2 + value * value);
                if distance < uneven_to {
                    uneven.0 += usize::from(response.at(px, py).abs() > limit);
                    uneven.1 += 1;
                }
            }
        }
        let mean = light.1 / light.0;
        let variation = (light.2 / light.0 - mean * mean).max(0.0).sqrt();
        uneven.0 as f32 <= rules.busy * uneven.1 as f32 && variation <= rules.variation as f64
    }
}

struct Spot {
    x: f64,
    y: f64,
    sigma: f32,
    width: f32,
    radius: f32,
}

/// Least squares `level + across * dx + down * dy`.
fn fit_plane(points: &[(f32, f32, f32)]) -> Option<[f32; 3]> {
    let mut normal = nalgebra::Matrix3::<f64>::zeros();
    let mut right = nalgebra::Vector3::<f64>::zeros();
    for &(dx, dy, value) in points {
        let row = nalgebra::Vector3::new(1.0, dx as f64, dy as f64);
        normal += row * row.transpose();
        right += row * value as f64;
    }
    let solved = normal.lu().solve(&right)?;
    Some([solved[0] as f32, solved[1] as f32, solved[2] as f32])
}

/// Standard deviation from the median, which single outliers do not change.
fn spread(values: &[f32]) -> f32 {
    let mut sizes: Vec<f32> = values.iter().map(|v| v.abs()).collect();
    let middle = sizes.len() / 2;
    1.4826 * *sizes.select_nth_unstable_by(middle, f32::total_cmp).1
}

fn sizes(optics: &Optics, edge: usize) -> Vec<f32> {
    let narrow = optics.sensor_mm.unwrap_or(FULL_FRAME_MM);
    // Without a known sensor size, also allow for the larger shadows of an APS-C picture.
    let wide = optics.sensor_mm.unwrap_or(FULL_FRAME_MM / 1.5);
    let smallest = (SHADOW_MM.0 / optics.aperture * edge as f64 / narrow) as f32;
    let largest = (SHADOW_MM.1 / optics.aperture * edge as f64 / wide) as f32;
    std::iter::successors(Some(smallest.max(MIN_SIGMA)), |size| Some(size * SIZE_STEP))
        .take_while(|size| *size <= largest * 1.001)
        .collect()
}

/// The dust shadows in a photo, the clearest first.
pub fn find_dust(photo: &SmallPhoto, optics: &Optics, rules: &Rules) -> Vec<Dust> {
    if !optics.shows_dust() {
        return Vec::new();
    }
    let Some(field) = Field::new(photo) else {
        return Vec::new();
    };
    let (width, height) = (field.luma.width, field.luma.height);
    let max_dip = (DARKEST.0 * (optics.aperture / 22.0).powi(2)).min(DARKEST.1) as f32;
    let floor = 0.4 * rules.min_dip;
    let mut found: Vec<(f32, Spot)> = Vec::new();
    let sizes = sizes(optics, width.max(height));
    let narrowest = rules.width * sizes.first().copied().unwrap_or(MIN_SIGMA);
    for sigma in sizes {
        let near = field.log.blurred(sigma);
        let far = field.log.blurred(2.2 * sigma);
        let detail = field.log.blurred((0.5 * sigma).max(0.8));
        let response = far.zip(&near, |far, near| far - near);
        let texture = detail
            .zip(&far, |detail, far| (detail - far).powi(2).min(0.05))
            .spread(4.0 * sigma);
        let border = (3.0 * sigma).ceil() as usize + 1;
        if 2 * border >= width.min(height) {
            continue;
        }
        let peaks: Vec<(f32, usize, usize)> = (border..height - border)
            .into_par_iter()
            .flat_map_iter(|y| {
                let response = &response;
                (border..width - border).filter_map(move |x| {
                    let value = response.at(x, y);
                    let is_peak = value > floor
                        && (y - 1..=y + 1)
                            .all(|py| (x - 1..=x + 1).all(|px| response.at(px, py) <= value));
                    is_peak.then_some((value, x, y))
                })
            })
            .collect();
        let spots: Vec<(f32, Spot)> = peaks
            .par_iter()
            .filter(|&&(value, x, y)| value > rules.contrast * texture.at(x, y).max(0.0).sqrt())
            .filter_map(|&(value, x, y)| {
                let spot = field.spot((x, y), sigma, max_dip, rules)?;
                if spot.width < narrowest || !field.is_alone(&response, (x, y), sigma, rules) {
                    return None;
                }
                let neighbours = peaks
                    .iter()
                    .filter(|&&(other, px, py)| {
                        let distance = (px as f32 - x as f32).hypot(py as f32 - y as f32);
                        other >= 0.5 * value && distance > 0.0 && distance < 6.0 * sigma
                    })
                    .count();
                (neighbours <= rules.neighbours).then_some((value, spot))
            })
            .collect();
        found.extend(spots);
    }
    found.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut kept: Vec<Spot> = Vec::new();
    for (_, spot) in found {
        if kept.iter().all(|other| {
            (other.x - spot.x).hypot(other.y - spot.y) >= 2.4 * other.sigma.max(spot.sigma) as f64
        }) {
            kept.push(spot);
        }
    }
    let factor = photo.factor as f64;
    kept.into_iter()
        .map(|spot| Dust {
            x: (spot.x + 0.5) * factor,
            y: (spot.y + 0.5) * factor,
            radius: spot.radius as f64 * factor,
        })
        .collect()
}
