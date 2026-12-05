use crate::render::color_space::{OutputColorSpace, srgb_encode};
use image::GrayImage;
use rayon::prelude::*;

/// Scopes weighed by a mask: each pixel counts by its mask value (0-255) instead of once.
/// Adapted from Greycard's note 189, "The scopes weighed by a mask"
/// (from jessolmstead/greycard@01621b2525158c01f7532fd1616eff55aee6cd41, GPL-3.0-or-later).
pub type ScopeWeights = std::sync::Arc<GrayImage>;

/// The weights for `frame`, or `None` when there are none or they are not the frame's size.
fn weights_for<'a>(
    frame: &AnalyticsFrame,
    weights: Option<&'a GrayImage>,
) -> Option<&'a GrayImage> {
    weights.filter(|w| w.dimensions() == (frame.width, frame.height))
}

pub struct HistogramData {
    red: Vec<f32>,
    green: Vec<f32>,
    blue: Vec<f32>,
    luma: Vec<f32>,
}

pub enum AnalyticsPixels {
    Owned(Vec<u8>),
    Mapped(crate::render::gpu::processor::PooledReadback),
}

impl std::ops::Deref for AnalyticsPixels {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        match self {
            AnalyticsPixels::Owned(data) => data,
            AnalyticsPixels::Mapped(view) => view,
        }
    }
}

pub struct AnalyticsFrame {
    pub data: AnalyticsPixels,
    pub width: u32,
    pub height: u32,
    pub row_stride: usize,
    pub peak: f32,
    pub space: OutputColorSpace,
}

impl AnalyticsFrame {
    pub fn into_srgb(self) -> Self {
        if self.space == OutputColorSpace::Srgb {
            return self;
        }
        let to_linear_srgb = self.space.linear_srgb_decoder();
        let row_stride = self.width as usize * 4;
        let mut data = vec![0u8; row_stride * self.height as usize];
        data.par_chunks_mut(row_stride.max(1))
            .enumerate()
            .for_each(|(y, row)| {
                for (target, source) in row.as_chunks_mut::<4>().0.iter_mut().zip(self.row(y)) {
                    let [r, g, b] = to_linear_srgb([source[0], source[1], source[2]])
                        .map(|c| (srgb_encode(c.clamp(0.0, 1.0)) * 255.0).round() as u8);
                    *target = [r, g, b, source[3]];
                }
            });
        Self {
            data: AnalyticsPixels::Owned(data),
            row_stride,
            space: OutputColorSpace::Srgb,
            ..self
        }
    }

    fn row(&self, y: usize) -> &[[u8; 4]] {
        let start = y * self.row_stride;
        self.data[start..start + self.width as usize * 4]
            .as_chunks::<4>()
            .0
    }
}

pub fn calculate_histogram(
    frame: &AnalyticsFrame,
    weights: Option<&GrayImage>,
) -> Result<HistogramData, String> {
    let weights = weights_for(frame, weights);
    let width = frame.width as usize;
    // Saturating: a weighted bin can pass `u32` only on a preview over ~33 MP with one flat
    // masked colour, and the top bins are clipped to the 99th percentile when drawn anyway.
    let empty = || [[0u32; 256]; 4];
    let bins = |px: &[u8; 4]| {
        let [r, g, b] = [px[0], px[1], px[2]].map(usize::from);
        [r, g, b, ((r * 218 + g * 732 + b * 74) >> 10).min(255)]
    };

    let counts = (0..frame.height as usize)
        .into_par_iter()
        .with_min_len(16)
        .fold(empty, |mut acc, y| {
            let first = (y * width) & 1;
            match weights {
                None => {
                    for px in frame.row(y).iter().skip(first).step_by(2) {
                        for (channel, bin) in acc.iter_mut().zip(bins(px)) {
                            channel[bin] += 1;
                        }
                    }
                }
                Some(weights) => {
                    let mask = &weights.as_raw()[y * width..(y + 1) * width];
                    let row = frame.row(y);
                    for x in (first..width).step_by(2) {
                        let weight = mask[x] as u32;
                        if weight != 0 {
                            for (channel, bin) in acc.iter_mut().zip(bins(&row[x])) {
                                channel[bin] = channel[bin].saturating_add(weight);
                            }
                        }
                    }
                }
            }
            acc
        })
        .reduce(empty, |mut a, b| {
            for (a_channel, b_channel) in a.iter_mut().zip(b.iter()) {
                for (a_bin, b_bin) in a_channel.iter_mut().zip(b_channel.iter()) {
                    *a_bin = a_bin.saturating_add(*b_bin);
                }
            }
            a
        });

    let [mut red, mut green, mut blue, mut luma] =
        counts.map(|channel| channel.map(|c| c as f32).to_vec());

    let smoothing_sigma = 2.0;
    apply_gaussian_smoothing(&mut red, smoothing_sigma);
    apply_gaussian_smoothing(&mut green, smoothing_sigma);
    apply_gaussian_smoothing(&mut blue, smoothing_sigma);
    apply_gaussian_smoothing(&mut luma, smoothing_sigma);

    normalize_histogram_range(&mut red, 0.99);
    normalize_histogram_range(&mut green, 0.99);
    normalize_histogram_range(&mut blue, 0.99);
    normalize_histogram_range(&mut luma, 0.99);

    Ok(HistogramData {
        red,
        green,
        blue,
        luma,
    })
}

fn apply_gaussian_smoothing(histogram: &mut [f32], sigma: f32) {
    if sigma <= 0.0 {
        return;
    }

    let kernel_radius = (sigma * 3.0).ceil() as usize;
    if kernel_radius == 0 || kernel_radius >= histogram.len() {
        return;
    }

    let kernel_size = 2 * kernel_radius + 1;
    let mut kernel = vec![0.0; kernel_size];
    let mut kernel_sum = 0.0;

    let two_sigma_sq = 2.0 * sigma * sigma;
    for (i, kernel_val) in kernel.iter_mut().enumerate() {
        let x = (i as i32 - kernel_radius as i32) as f32;
        let val = (-x * x / two_sigma_sq).exp();
        *kernel_val = val;
        kernel_sum += val;
    }

    if kernel_sum > 0.0 {
        for val in &mut kernel {
            *val /= kernel_sum;
        }
    }

    let original = histogram.to_owned();
    let len = histogram.len();

    for (i, hist_val) in histogram.iter_mut().enumerate() {
        let mut smoothed_val = 0.0;
        for (k, &kernel_val) in kernel.iter().enumerate() {
            let offset = k as i32 - kernel_radius as i32;
            let sample_index = i as i32 + offset;
            let clamped_index = sample_index.clamp(0, len as i32 - 1) as usize;
            smoothed_val += original[clamped_index] * kernel_val;
        }
        *hist_val = smoothed_val;
    }
}

fn normalize_histogram_range(histogram: &mut [f32], percentile_clip: f32) {
    if histogram.is_empty() {
        return;
    }

    let mut sorted_data = histogram.to_owned();
    sorted_data.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));

    let clip_index = ((sorted_data.len() - 1) as f32 * percentile_clip).round() as usize;
    let max_val = sorted_data[clip_index.min(sorted_data.len() - 1)];

    if max_val > 1e-6 {
        let scale_factor = 1.0 / max_val;
        for value in histogram.iter_mut() {
            *value = (*value * scale_factor).min(1.0);
        }
    } else {
        for value in histogram.iter_mut() {
            *value = 0.0;
        }
    }
}

pub struct WaveformData {
    pub rgb: Vec<u8>,
    pub luma: Vec<u8>,
    pub parade: Vec<u8>,
    pub vectorscope: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

pub fn encode_analytics_packet(
    path: &str,
    generation: usize,
    sdr_white: f32,
    histogram: Option<&HistogramData>,
    waveform: Option<&WaveformData>,
) -> Vec<u8> {
    let put_u32 = |out: &mut Vec<u8>, v: usize| out.extend_from_slice(&(v as u32).to_le_bytes());
    let wave_len = waveform.map_or(0, |w| {
        w.rgb.len() + w.luma.len() + w.parade.len() + w.vectorscope.len()
    });
    let mut out = Vec::with_capacity(path.len() + 4 * 256 * 4 + wave_len + 40);

    put_u32(&mut out, path.len());
    out.extend_from_slice(path.as_bytes());
    out.extend_from_slice(&(generation as u64).to_le_bytes());
    out.extend_from_slice(&sdr_white.to_le_bytes());

    match histogram {
        Some(h) => {
            put_u32(&mut out, h.red.len());
            for channel in [&h.red, &h.green, &h.blue, &h.luma] {
                for v in channel.iter() {
                    out.extend_from_slice(&v.to_le_bytes());
                }
            }
        }
        None => put_u32(&mut out, 0),
    }

    match waveform {
        Some(w) => {
            put_u32(&mut out, w.width as usize);
            put_u32(&mut out, w.height as usize);
            for plane in [&w.rgb, &w.luma, &w.parade, &w.vectorscope] {
                put_u32(&mut out, plane.len());
                out.extend_from_slice(plane);
            }
        }
        None => {
            put_u32(&mut out, 0);
            put_u32(&mut out, 0);
        }
    }

    out
}

const WAVEFORM_W: usize = 256;

const WAVEFORM_H: usize = 256;

const WAVEFORM_MAX_BANDS: usize = 16;

struct WaveformBins {
    red: Vec<u32>,
    green: Vec<u32>,
    blue: Vec<u32>,
    luma: Vec<u32>,
    parade: Vec<u32>,
    vector: Vec<u32>,
}

impl WaveformBins {
    fn new(do_rgb: bool, do_luma: bool, do_parade: bool, do_vectorscope: bool) -> Self {
        let bins = |enabled: bool| {
            if enabled {
                vec![0u32; WAVEFORM_W * WAVEFORM_H]
            } else {
                vec![]
            }
        };
        Self {
            red: bins(do_rgb),
            green: bins(do_rgb),
            blue: bins(do_rgb),
            luma: bins(do_luma),
            parade: bins(do_parade),
            vector: bins(do_vectorscope),
        }
    }

    fn merge(mut self, other: Self) -> Self {
        for (a, b) in [
            (&mut self.red, &other.red),
            (&mut self.green, &other.green),
            (&mut self.blue, &other.blue),
            (&mut self.luma, &other.luma),
            (&mut self.parade, &other.parade),
            (&mut self.vector, &other.vector),
        ] {
            for (a_bin, b_bin) in a.iter_mut().zip(b.iter()) {
                *a_bin = a_bin.saturating_add(*b_bin);
            }
        }
        self
    }

    /// Brings weighted bins back to the frame's pixel mass: a bin of `n` weight steps becomes
    /// `n * pixels / weight_sum`, rounded. A selection then draws as bright as the whole frame,
    /// a mask of 255 everywhere gives exactly the unweighted bins, and an empty mask gives none.
    /// Faint feather pixels round to nothing rather than lighting a cell (Greycard note 189).
    fn normalize(&mut self, pixels: u64, weight_sum: u64) {
        for plane in [
            &mut self.red,
            &mut self.green,
            &mut self.blue,
            &mut self.luma,
            &mut self.parade,
            &mut self.vector,
        ] {
            for bin in plane.iter_mut() {
                *bin = if weight_sum == 0 {
                    0
                } else {
                    ((*bin as u64 * pixels + weight_sum / 2) / weight_sum).min(u32::MAX as u64)
                        as u32
                };
            }
        }
    }
}

/// Rows per weighted band, so a band's bins stay within `u32` even if every pixel lands
/// in one bin at full weight.
const WEIGHTED_BAND_MAX_PIXELS: usize = u32::MAX as usize / 255;

pub fn calculate_waveform(
    frame: &AnalyticsFrame,
    active_channel: Option<&str>,
    weights: Option<&GrayImage>,
) -> Result<WaveformData, String> {
    const W: usize = WAVEFORM_W;
    const H: usize = WAVEFORM_H;

    let (orig_w, orig_h) = (frame.width, frame.height);
    if orig_w == 0 || orig_h == 0 {
        return Err("Image has zero dimensions.".to_string());
    }
    let weights = weights_for(frame, weights);

    let do_rgb = active_channel.is_none() || active_channel == Some("rgb");
    let do_luma =
        active_channel.is_none() || active_channel == Some("luma") || active_channel == Some("rgb");
    let do_parade = active_channel.is_none() || active_channel == Some("parade");
    let do_vectorscope = active_channel.is_none() || active_channel == Some("vectorscope");

    let x_scale = W as f32 / orig_w as f32;
    let mut x_buckets = vec![0usize; orig_w as usize];

    let mut x_buckets_parade_r = vec![0usize; orig_w as usize];
    let mut x_buckets_parade_g = vec![0usize; orig_w as usize];
    let mut x_buckets_parade_b = vec![0usize; orig_w as usize];

    for x in 0..(orig_w as usize) {
        x_buckets[x] = ((x as f32 * x_scale) as usize).min(W - 1);
        if do_parade {
            let relative_x = x as f32 / orig_w as f32;
            x_buckets_parade_r[x] = (relative_x * 82.0) as usize % 82;
            x_buckets_parade_g[x] = 87 + (relative_x * 82.0) as usize % 82;
            x_buckets_parade_b[x] = 174 + (relative_x * 82.0) as usize % 82;
        }
    }

    let peak = frame.peak;
    // A macro rather than a closure: the closure is not inlined once it has two call sites,
    // which made the unweighted waveform about a fifth slower.
    macro_rules! process_pixel {
        ($bins:expr, $px:expr, $out_x:expr, $orig_x:expr, $w:expr) => {{
            let bins: &mut WaveformBins = $bins;
            let [r, g, b, _] = *$px;
            let (out_x, orig_x, w): (usize, usize, u32) = ($out_x, $orig_x, $w);
            if do_rgb {
                bins.red[(255 - r as usize) * W + out_x] += w;
                bins.green[(255 - g as usize) * W + out_x] += w;
                bins.blue[(255 - b as usize) * W + out_x] += w;
            }
            if do_luma {
                let l = ((r as u32 * 218 + g as u32 * 732 + b as u32 * 74) >> 10).min(255) as usize;
                bins.luma[(255 - l) * W + out_x] += w;
            }
            if do_parade {
                bins.parade[(255 - r as usize) * W + x_buckets_parade_r[orig_x]] += w;
                bins.parade[(255 - g as usize) * W + x_buckets_parade_g[orig_x]] += w;
                bins.parade[(255 - b as usize) * W + x_buckets_parade_b[orig_x]] += w;
            }
            if do_vectorscope {
                let [r_f, g_f, b_f] = [r, g, b].map(|c| (c as f32 * peak).min(255.0));

                let mut cb = (-0.1146 * r_f - 0.3854 * g_f + 0.5 * b_f) * 0.836;
                let mut cr = (0.5 * r_f - 0.4542 * g_f - 0.0458 * b_f) * 0.836;

                let dist_sq = cb * cb + cr * cr;
                if dist_sq > 16129.0 {
                    let scale = 127.0 / dist_sq.sqrt();
                    cb *= scale;
                    cr *= scale;
                }

                let vx = (cb + 128.0).clamp(0.0, 255.0) as usize;
                let vy = (128.0 - cr).clamp(0.0, 255.0) as usize;
                bins.vector[vy * W + vx] += w;
            }
        }};
    }

    let height = orig_h as usize;
    let width = orig_w as usize;
    let min_bands = if weights.is_some() {
        (width * height).div_ceil(WEIGHTED_BAND_MAX_PIXELS)
    } else {
        1
    };
    let bands = rayon::current_num_threads()
        .clamp(1, WAVEFORM_MAX_BANDS)
        .max(min_bands)
        .min(height);
    let rows_per_band = height.div_ceil(bands);
    let (bins, weight_sum) = (0..bands)
        .into_par_iter()
        .map(|band| {
            let mut bins = WaveformBins::new(do_rgb, do_luma, do_parade, do_vectorscope);
            let mut weight_sum = 0u64;
            for y in band * rows_per_band..((band + 1) * rows_per_band).min(height) {
                match weights {
                    None => {
                        for (x, px) in frame.row(y).iter().enumerate() {
                            process_pixel!(&mut bins, px, x_buckets[x], x, 1);
                        }
                    }
                    Some(weights) => {
                        let mask = &weights.as_raw()[y * width..(y + 1) * width];
                        for (x, (px, &weight)) in frame.row(y).iter().zip(mask).enumerate() {
                            if weight != 0 {
                                weight_sum += weight as u64;
                                process_pixel!(&mut bins, px, x_buckets[x], x, weight as u32);
                            }
                        }
                    }
                }
            }
            (bins, weight_sum)
        })
        .reduce_with(|(a, a_sum), (b, b_sum)| (a.merge(b), a_sum + b_sum))
        .unwrap_or_else(|| {
            (
                WaveformBins::new(do_rgb, do_luma, do_parade, do_vectorscope),
                0,
            )
        });
    let mut bins = bins;
    if weights.is_some() {
        bins.normalize((width * height) as u64, weight_sum);
    }
    let WaveformBins {
        red: red_bins,
        green: green_bins,
        blue: blue_bins,
        luma: luma_bins,
        parade: parade_bins,
        vector: vector_bins,
    } = bins;
    let build_lut = |bins: &[u32], do_calc: bool| {
        let max_val = if do_calc {
            bins.iter().copied().max().unwrap_or(0)
        } else {
            0
        };
        let scale = 255.0 / (1.0 + max_val as f32).ln();
        let log_value = move |v: u32| {
            if v == 0 {
                0
            } else {
                ((1.0 + v as f32).ln() * scale) as u8
            }
        };
        let lut: Vec<u8> = (0..=max_val.min(1023)).map(log_value).collect();
        move |v: u32| lut.get(v as usize).copied().unwrap_or_else(|| log_value(v))
    };

    let lut_r = build_lut(&red_bins, do_rgb);
    let lut_g = build_lut(&green_bins, do_rgb);
    let lut_b = build_lut(&blue_bins, do_rgb);
    let lut_l = build_lut(&luma_bins, do_luma);
    let lut_p = build_lut(&parade_bins, do_parade);
    let lut_v = build_lut(&vector_bins, do_vectorscope);

    let pixel_count = W * H;
    let byte_count = pixel_count * 4;

    let mut rgba_rgb = if do_rgb {
        vec![0u8; byte_count]
    } else {
        vec![]
    };
    let mut rgba_luma = if do_luma {
        vec![0u8; byte_count]
    } else {
        vec![]
    };
    let mut rgba_parade = if do_parade {
        vec![0u8; byte_count]
    } else {
        vec![]
    };
    let mut rgba_vector = if do_vectorscope {
        vec![0u8; byte_count]
    } else {
        vec![]
    };

    for i in 0..pixel_count {
        let x = i % W;
        let y = i / W;
        let off = i * 4;

        if do_rgb {
            let r = lut_r(red_bins[i]);
            let g = lut_g(green_bins[i]);
            let b = lut_b(blue_bins[i]);
            if r > 0 || g > 0 || b > 0 {
                rgba_rgb[off] = r;
                rgba_rgb[off + 1] = g;
                rgba_rgb[off + 2] = b;
                rgba_rgb[off + 3] = r.max(g).max(b);
            }
        }

        if do_luma && luma_bins[i] > 0 {
            let l = lut_l(luma_bins[i]);
            rgba_luma[off] = 255;
            rgba_luma[off + 1] = 255;
            rgba_luma[off + 2] = 255;
            rgba_luma[off + 3] = l;
        }

        if do_parade && parade_bins[i] > 0 {
            let bright = lut_p(parade_bins[i]);
            if x < 82 {
                rgba_parade[off] = 255;
                rgba_parade[off + 3] = bright;
            } else if (87..169).contains(&x) {
                rgba_parade[off + 1] = 255;
                rgba_parade[off + 3] = bright;
            } else if x >= 174 {
                rgba_parade[off + 2] = 255;
                rgba_parade[off + 3] = bright;
            }
        }

        if do_vectorscope {
            let val = vector_bins[i];

            let dx = x as f32 - 128.0;
            let dy = 128.0 - y as f32;
            let min_d = dx.abs().min(dy.abs());
            let dist = (dx * dx + dy * dy).sqrt();

            if val > 0 {
                let bright = lut_v(val);

                let y_mid = 128.0;
                rgba_vector[off] = (y_mid + 1.402 * (dy / 0.836)).clamp(0.0, 255.0) as u8;
                rgba_vector[off + 1] = (y_mid - 0.344136 * (dx / 0.836) - 0.714136 * (dy / 0.836))
                    .clamp(0.0, 255.0) as u8;
                rgba_vector[off + 2] = (y_mid + 1.772 * (dx / 0.836)).clamp(0.0, 255.0) as u8;
                rgba_vector[off + 3] = bright;
            } else if min_d <= 1.0 {
                let alpha = (40.0 - min_d * 30.0).clamp(0.0, 255.0) as u8;
                rgba_vector[off] = 255;
                rgba_vector[off + 1] = 255;
                rgba_vector[off + 2] = 255;
                rgba_vector[off + 3] = alpha;
            } else if (dist - 127.0).abs() < 0.8 || (dist - 64.0).abs() < 0.8 {
                rgba_vector[off] = 255;
                rgba_vector[off + 1] = 255;
                rgba_vector[off + 2] = 255;
                rgba_vector[off + 3] = 15;
            } else if dx < 0.0 && dy > 0.0 && (dy + 1.53 * dx).abs() < 1.0 {
                rgba_vector[off] = 255;
                rgba_vector[off + 1] = 200;
                rgba_vector[off + 2] = 150;
                rgba_vector[off + 3] = 120;
            }
        }
    }

    Ok(WaveformData {
        rgb: rgba_rgb,
        luma: rgba_luma,
        parade: rgba_parade,
        vectorscope: rgba_vector,
        width: W as u32,
        height: H as u32,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A horizontal ramp with a hue that changes down the frame, so every scope has spread.
    fn ramp(width: u32, height: u32) -> AnalyticsFrame {
        let mut data = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            for x in 0..width {
                let v = (x * 255 / (width - 1).max(1)) as u8;
                let t = (y * 255 / (height - 1).max(1)) as u8;
                data.extend_from_slice(&[v, t, 255 - v / 2, 255]);
            }
        }
        AnalyticsFrame {
            data: AnalyticsPixels::Owned(data),
            width,
            height,
            row_stride: width as usize * 4,
            peak: 1.0,
            space: OutputColorSpace::Srgb,
        }
    }

    fn mask(width: u32, height: u32, value: impl Fn(u32, u32) -> u8) -> GrayImage {
        GrayImage::from_fn(width, height, |x, y| image::Luma([value(x, y)]))
    }

    fn planes(w: &WaveformData) -> [&Vec<u8>; 4] {
        [&w.rgb, &w.luma, &w.parade, &w.vectorscope]
    }

    #[test]
    fn a_full_mask_gives_the_unweighted_scopes() {
        let frame = ramp(97, 61);
        let full = mask(97, 61, |_, _| 255);
        let plain = calculate_waveform(&frame, None, None).unwrap();
        let weighted = calculate_waveform(&frame, None, Some(&full)).unwrap();
        assert_eq!(planes(&plain), planes(&weighted));

        let plain = calculate_histogram(&frame, None).unwrap();
        let weighted = calculate_histogram(&frame, Some(&full)).unwrap();
        for (a, b) in [
            (&plain.red, &weighted.red),
            (&plain.green, &weighted.green),
            (&plain.blue, &weighted.blue),
            (&plain.luma, &weighted.luma),
        ] {
            for (a, b) in a.iter().zip(b) {
                assert!((a - b).abs() < 1e-5, "{a} != {b}");
            }
        }
    }

    #[test]
    fn an_empty_mask_gives_empty_scopes() {
        let frame = ramp(64, 32);
        let none = mask(64, 32, |_, _| 0);
        let waveform = calculate_waveform(&frame, None, Some(&none)).unwrap();
        // The vectorscope keeps its graticule; nothing else may be lit.
        for plane in [&waveform.rgb, &waveform.luma, &waveform.parade] {
            assert!(plane.iter().all(|&v| v == 0));
        }
        let graticule =
            |px: &[u8; 4]| px[3] == 0 || px[..3] == [255, 255, 255] || px[..3] == [255, 200, 150];
        assert!(
            waveform
                .vectorscope
                .as_chunks::<4>()
                .0
                .iter()
                .all(graticule)
        );
        let lit = calculate_waveform(&frame, None, None).unwrap();
        assert!(!lit.vectorscope.as_chunks::<4>().0.iter().all(graticule));

        let histogram = calculate_histogram(&frame, Some(&none)).unwrap();
        assert!(histogram.luma.iter().all(|&v| v == 0.0));
        assert!(histogram.red.iter().all(|&v| v == 0.0));
    }

    #[test]
    fn a_left_mask_shows_only_the_left_of_a_ramp() {
        // The ramp's red rises left to right; a mask on the left quarter must leave the
        // top of the red histogram and the right of the waveform empty.
        let frame = ramp(256, 16);
        let left = mask(256, 16, |x, _| if x < 64 { 255 } else { 0 });
        let histogram = calculate_histogram(&frame, Some(&left)).unwrap();
        assert!(histogram.red[..60].iter().any(|&v| v > 0.5));
        assert!(histogram.red[80..].iter().all(|&v| v == 0.0));

        let waveform = calculate_waveform(&frame, Some("luma"), Some(&left)).unwrap();
        let lit_columns: Vec<usize> = (0..WAVEFORM_W)
            .filter(|&x| (0..WAVEFORM_H).any(|y| waveform.luma[(y * WAVEFORM_W + x) * 4 + 3] > 0))
            .collect();
        assert_eq!(lit_columns, (0..64).collect::<Vec<_>>());
    }

    #[test]
    fn weighted_bins_keep_the_frames_mass() {
        // A fifth of a full step counts a fifth, and the normalised bins add up to the
        // frame's pixel count however small the selection.
        let mut bins = WaveformBins::new(false, true, false, false);
        bins.luma[0] = 51 * 10;
        bins.luma[1] = 255 * 10;
        bins.normalize(120, 51 * 10 + 255 * 10);
        assert_eq!(bins.luma[0], 20);
        assert_eq!(bins.luma[1], 100);

        let mut empty = WaveformBins::new(false, true, false, false);
        empty.normalize(120, 0);
        assert!(empty.luma.iter().all(|&v| v == 0));
    }

    #[test]
    fn weights_of_another_size_are_ignored() {
        let frame = ramp(40, 20);
        let other = mask(20, 10, |_, _| 0);
        let plain = calculate_waveform(&frame, None, None).unwrap();
        let weighted = calculate_waveform(&frame, None, Some(&other)).unwrap();
        assert_eq!(planes(&plain), planes(&weighted));
    }

    /// Timing on a 24 MP frame: `cargo test --release --lib scope_timing -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn scope_timing_24mp() {
        let (w, h) = (6000, 4000);
        let frame = ramp(w, h);
        let sky = mask(w, h, |_, y| {
            if y < h / 3 {
                255
            } else {
                (255 * (h - y) / h) as u8 / 4
            }
        });
        let time = |weights: Option<&GrayImage>| {
            let runs = 10;
            let start = std::time::Instant::now();
            for _ in 0..runs {
                std::hint::black_box(calculate_histogram(&frame, weights).unwrap());
                std::hint::black_box(calculate_waveform(&frame, None, weights).unwrap());
            }
            start.elapsed() / runs
        };
        time(None);
        println!("24 MP scopes, whole frame: {:?}", time(None));
        println!("24 MP scopes, weighed by a mask: {:?}", time(Some(&sky)));
    }
}
