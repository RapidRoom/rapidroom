use super::{
    GeometryParams, NaMatrix3, NaVector3, build_transform_matrices, interpolate_camera_pixel,
    interpolate_pixel, user_geometry_params,
};
use image::{DynamicImage, Rgb32FImage};
use rayon::prelude::*;

pub(super) struct TcaContext<'a> {
    pub(super) src_raw: &'a [f32],
    pub(super) src_width: usize,
    pub(super) src_height: usize,
    pub(super) cx: f32,
    pub(super) cy: f32,
    pub(super) polynomial: Option<&'a crate::lens_correction::TcaPolynomial>,
    pub(super) radius_norm: f64,
    pub(super) amount: f32,
}

impl TcaContext<'_> {
    pub(super) fn channel_scales(&self, x: f32, y: f32, vr: f32, vb: f32) -> (f32, f32) {
        let Some(p) = self.polynomial else {
            return (vr, vb);
        };
        let dx = (x - self.cx) as f64 * self.radius_norm;
        let dy = (y - self.cy) as f64 * self.radius_norm;
        let r2 = dx * dx + dy * dy;
        let r = if p.cr != 0.0 || p.cb != 0.0 {
            r2.sqrt()
        } else {
            0.0
        };
        (
            vr + (self.amount as f64 * (p.cr * r + p.br * r2)) as f32,
            vb + (self.amount as f64 * (p.cb * r + p.bb * r2)) as f32,
        )
    }
}

#[inline(always)]
fn interpolate_pixel_with_tca(
    tca: &TcaContext,
    base_x: f32,
    base_y: f32,
    vr: f32,
    vb: f32,
    pixel_out: &mut [f32],
) {
    let src_raw = tca.src_raw;
    let src_width = tca.src_width;
    let src_height = tca.src_height;
    let cx = tca.cx;
    let cy = tca.cy;
    let gx = base_x;
    let gy = base_y;

    let (vr, vb) = tca.channel_scales(base_x, base_y, vr, vb);
    let rx = cx + (base_x - cx) * vr;
    let ry = cy + (base_y - cy) * vr;

    let bx = cx + (base_x - cx) * vb;
    let by = cy + (base_y - cy) * vb;

    let sample_channel = |target_x: f32, target_y: f32, channel_idx: usize| -> f32 {
        if target_x.is_nan() || target_y.is_nan() {
            return 0.0;
        }

        let x_clamped = target_x.clamp(0.0, src_width as f32 - 1.0);
        let y_clamped = target_y.clamp(0.0, src_height as f32 - 1.0);

        let mut x0 = x_clamped.floor() as usize;
        let mut y0 = y_clamped.floor() as usize;

        if x0 >= src_width - 1 {
            x0 = src_width.saturating_sub(2);
        }
        if y0 >= src_height - 1 {
            y0 = src_height.saturating_sub(2);
        }

        let wx = x_clamped - x0 as f32;
        let wy = y_clamped - y0 as f32;
        let one_minus_wx = 1.0 - wx;
        let one_minus_wy = 1.0 - wy;

        let stride = src_width * 3;
        let idx_row0 = y0 * stride;
        let idx_row1 = (y0 + 1).min(src_height - 1) * stride;
        let x1 = (x0 + 1).min(src_width - 1);

        let idx_p00 = idx_row0 + x0 * 3 + channel_idx;

        unsafe {
            let p00 = *src_raw.get_unchecked(idx_p00);
            let p10 = *src_raw.get_unchecked(idx_row0 + x1 * 3 + channel_idx);
            let p01 = *src_raw.get_unchecked(idx_row1 + x0 * 3 + channel_idx);
            let p11 = *src_raw.get_unchecked(idx_row1 + x1 * 3 + channel_idx);

            let top = p00 * one_minus_wx + p10 * wx;
            let bot = p01 * one_minus_wx + p11 * wx;
            top * one_minus_wy + bot * wy
        }
    };

    pixel_out[0] = sample_channel(rx, ry, 0);
    pixel_out[1] = sample_channel(gx, gy, 1);
    pixel_out[2] = sample_channel(bx, by, 2);
}

fn solve_generic_distortion_inv(r_target: f64, k_scaled: f64) -> f64 {
    if k_scaled.abs() < 1e-9 {
        return r_target;
    }

    let mut r = r_target;
    for _ in 0..10 {
        let r2 = r * r;
        let val = k_scaled * r2 * r + r - r_target;
        let slope = 3.0 * k_scaled * r2 + 1.0;

        if slope.abs() < 1e-9 {
            break;
        }
        let delta = val / slope;
        r -= delta;
        if delta.abs() < 1e-6 {
            break;
        }
    }
    r
}

/// Distortion values of a Lensfun profile, read from `lensDistortionParams`.
pub(super) struct LensDistortion {
    camera: Option<[i16; crate::camera_lens::SONY_KNOTS]>,
    k1: f64,
    k2: f64,
    k3: f64,
    is_ptlens: bool,
    /// 0.0 marks values from an older sidecar file.
    radius_scale: f64,
    amount: f64,
    pub(super) enabled: bool,
}

impl LensDistortion {
    pub(super) fn new(params: &GeometryParams) -> Self {
        let camera = params.camera_data.as_ref().and_then(|data| data.distortion);
        let k1 = params.lens_dist_k1 as f64;
        let k2 = params.lens_dist_k2 as f64;
        let k3 = params.lens_dist_k3 as f64;
        let radius_scale = params.lens_radius_scale as f64;
        let amount = if camera.is_some() || radius_scale > 0.0 {
            params.lens_distortion_amount as f64
        } else {
            // Values from an older sidecar file keep the old behaviour, so
            // that an existing edit does not change.
            (params.lens_distortion_amount as f64) * 2.5
        };
        Self {
            camera,
            k1,
            k2,
            k3,
            is_ptlens: params.lens_model == 1,
            radius_scale,
            amount,
            enabled: params.lens_distortion_enabled
                && if let Some(table) = camera {
                    table.iter().any(|sample| *sample != 0)
                } else {
                    k1.abs() > 1e-6 || k2.abs() > 1e-6 || k3.abs() > 1e-6
                },
        }
    }

    /// Factor from the output radius to the source radius, with the amount
    /// applied. The radius is normalized to the half diagonal.
    pub(super) fn scale(&self, ru_norm: f64) -> f64 {
        let rd_norm = ru_norm * self.factor_and_slope(ru_norm).0;
        let effective_r_norm = ru_norm + (rd_norm - ru_norm) * self.amount;
        effective_r_norm / ru_norm
    }

    /// The ratio and the derivative of the distorted radius.
    pub(super) fn factor_and_slope(&self, ru_norm: f64) -> (f64, f64) {
        if let Some(table) = self.camera.as_ref() {
            return crate::camera_lens::SonyCameraData::distortion_factor_and_slope(table, ru_norm);
        }
        let (k1, k2, k3) = (self.k1, self.k2, self.k3);
        if self.radius_scale > 0.0 {
            // Lensfun defines r = 1 at the middle of the long edge. The
            // scale also carries the crop factor of the calibration.
            let t = ru_norm * self.radius_scale;
            if self.is_ptlens {
                let factor = 1.0 + k1 * t + k2 * t * t + k3 * t * t * t;
                let slope = 1.0 + 2.0 * k1 * t + 3.0 * k2 * t * t + 4.0 * k3 * t * t * t;
                (factor, slope)
            } else {
                let t2 = t * t;
                let factor = 1.0 + k1 * t2 + k2 * (t2 * t2);
                let slope = 1.0 + 3.0 * k1 * t2 + 5.0 * k2 * (t2 * t2);
                (factor, slope)
            }
        } else {
            // Values from an older sidecar file, evaluated the old way.
            let ru_norm2 = ru_norm * ru_norm;
            if self.is_ptlens {
                let (a, b, c) = (k1, k2, k3);
                let d = 1.0 - a - b - c;
                let factor = a * ru_norm2 * ru_norm + b * ru_norm2 + c * ru_norm + d;
                let slope =
                    4.0 * a * ru_norm2 * ru_norm + 3.0 * b * ru_norm2 + 2.0 * c * ru_norm + d;
                (factor, slope)
            } else {
                let factor = 1.0
                    + k1 * ru_norm2
                    + k2 * (ru_norm2 * ru_norm2)
                    + k3 * (ru_norm2 * ru_norm2 * ru_norm2);
                let factor_prime = 2.0 * k1 * ru_norm
                    + 4.0 * k2 * ru_norm2 * ru_norm
                    + 6.0 * k3 * (ru_norm2 * ru_norm2) * ru_norm;
                (factor, factor + ru_norm * factor_prime)
            }
        }
    }
}

/// Darkening of the Lensfun model "pa" at a radius normalized to the half
/// diagonal.
pub(super) fn lens_vignetting_factor(vk1: f64, vk2: f64, vk3: f64, ru_norm: f64) -> f64 {
    let ru_norm2 = ru_norm * ru_norm;
    1.0 + vk1 * ru_norm2 + vk2 * (ru_norm2 * ru_norm2) + vk3 * (ru_norm2 * ru_norm2 * ru_norm2)
}

fn compute_lens_auto_crop_scale(params: &GeometryParams, width: f32, height: f32) -> f64 {
    if params.distortion == 0.0
        && params.lens_distortion_enabled
        && let Some(table) = params
            .camera_data
            .as_ref()
            .and_then(|data| data.distortion.as_ref())
    {
        // darktable metadata-v1 samples the outer half of the image radius.
        // Keep the existing Lensfun/legacy auto-crop calculation below intact.
        return (0..200)
            .map(|i| {
                let radius = 0.5 + 0.5 * f64::from(i) / 199.0;
                let factor =
                    crate::camera_lens::SonyCameraData::distortion_factor_and_slope(table, radius)
                        .0;
                1.0 + f64::from(params.lens_distortion_amount) * (factor - 1.0)
            })
            .fold(0.0, f64::max)
            .max(f64::EPSILON);
    }
    let cx = (width / 2.0) as f64;
    let cy = (height / 2.0) as f64;
    let half_diagonal = (cx * cx + cy * cy).sqrt();
    let max_radius_sq_inv = 1.0 / (cx * cx + cy * cy);

    let lens = LensDistortion::new(params);

    let k_distortion = (params.distortion as f64 / 100.0) * 2.5;

    let has_lens_correction = lens.enabled;

    let sample_points: [(f64, f64); 8] = [
        (cx, 0.0),
        (cx, height as f64),
        (0.0, cy),
        (width as f64, cy),
        (0.0, 0.0),
        (width as f64, 0.0),
        (0.0, height as f64),
        (width as f64, height as f64),
    ];

    let mut max_scale: f64 = 1.0;

    for &(px, py) in &sample_points {
        let dx = px - cx;
        let dy = py - cy;
        let ru = (dx * dx + dy * dy).sqrt();
        if ru < 1e-6 {
            continue;
        }

        let mut mapped_dx = dx;
        let mut mapped_dy = dy;

        if has_lens_correction {
            let scale = lens.scale(ru / half_diagonal);

            mapped_dx *= scale;
            mapped_dy *= scale;
        }

        if k_distortion.abs() > 1e-5 {
            let r2_norm = (mapped_dx * mapped_dx + mapped_dy * mapped_dy) * max_radius_sq_inv;
            let f = 1.0 + k_distortion * r2_norm;
            mapped_dx *= f;
            mapped_dy *= f;
        }

        let mapped_ru = (mapped_dx * mapped_dx + mapped_dy * mapped_dy).sqrt();
        let scale = mapped_ru / ru;

        if scale > max_scale {
            max_scale = scale;
        }
    }

    if max_scale > 1.0 {
        max_scale * 1.002
    } else {
        max_scale
    }
}

pub(super) fn warp_image_geometry(image: &DynamicImage, params: GeometryParams) -> DynamicImage {
    let mut src_img = image.to_rgb32f();
    let (width, height) = src_img.dimensions();
    if params.lens_vignette_enabled
        && params.lens_vignette_amount > 0.0
        && let Some(table) = params
            .camera_data
            .as_ref()
            .and_then(|data| data.vignetting.as_ref())
    {
        let cx = f64::from(width) / 2.0;
        let cy = f64::from(height) / 2.0;
        let diagonal = cx.hypot(cy).max(1.0);
        src_img
            .as_mut()
            .par_chunks_exact_mut(3)
            .enumerate()
            .for_each(|(i, pixel)| {
                let x = (i % width as usize) as f64;
                let y = (i / width as usize) as f64;
                let radius = (x - cx).hypot(y - cy) / diagonal;
                let attenuation = crate::camera_lens::SonyCameraData::vignette_attenuation(
                    table,
                    radius,
                    f64::from(params.lens_vignette_amount),
                );
                for channel in pixel {
                    *channel /= attenuation.max(1e-4) as f32;
                }
            });
        let mut geometry_only = params.clone();
        geometry_only.lens_vignette_enabled = false;
        if is_geometry_identity(&geometry_only) {
            // A brightness-only correction needs no resampling, including at
            // the last row/column where the bilinear sampler has no neighbour.
            return DynamicImage::ImageRgb32F(src_img);
        }
    }
    let mut out_buffer = vec![0.0f32; (width * height * 3) as usize];

    let (forward_transform, cx, cy, half_diagonal) =
        build_transform_matrices(&params, width as f32, height as f32);
    let inv = forward_transform
        .try_inverse()
        .unwrap_or(NaMatrix3::identity());

    let step_vec_x = NaVector3::new(inv[(0, 0)], inv[(1, 0)], inv[(2, 0)]);
    let step_vec_y = NaVector3::new(inv[(0, 1)], inv[(1, 1)], inv[(2, 1)]);
    let origin_vec = NaVector3::new(inv[(0, 2)], inv[(1, 2)], inv[(2, 2)]);

    let max_radius_sq_inv = 1.0 / ((cx * cx + cy * cy) as f64);
    let hd = half_diagonal;

    let k_distortion = (params.distortion as f64 / 100.0) * 2.5;
    let lens = LensDistortion::new(&params);

    let has_lens_correction = lens.enabled;
    let clamp_camera_edges = lens.camera.is_some() && is_manual_geometry_identity(&params);

    let auto_crop_scale = if has_lens_correction || k_distortion.abs() > 1e-5 {
        compute_lens_auto_crop_scale(&params, width as f32, height as f32) as f32
    } else {
        1.0
    };

    let polynomial = params.tca_poly3.as_ref();
    let vr = if params.tca_vr != 1.0 {
        params.tca_vr + (1.0 - params.tca_vr) * (1.0 - params.lens_tca_amount)
    } else {
        1.0
    };
    let vb = if params.tca_vb != 1.0 {
        params.tca_vb + (1.0 - params.tca_vb) * (1.0 - params.lens_tca_amount)
    } else {
        1.0
    };
    let has_tca = params.lens_tca_enabled
        && if let Some(p) = polynomial {
            params.lens_tca_amount != 0.0
                && (params.tca_vr != 1.0
                    || params.tca_vb != 1.0
                    || p.cr != 0.0
                    || p.cb != 0.0
                    || p.br != 0.0
                    || p.bb != 0.0)
        } else {
            params.lens_tca_amount != 0.0 && (vr != 1.0 || vb != 1.0)
        };

    let vk1 = params.vig_k1 as f64;
    let vk2 = params.vig_k2 as f64;
    let vk3 = params.vig_k3 as f64;
    let lens_vig_amt = (params.lens_vignette_amount as f64) * 0.8;
    let has_vignetting = params.lens_vignette_enabled
        && params
            .camera_data
            .as_ref()
            .is_none_or(|data| data.vignetting.is_none())
        && (vk1.abs() > 1e-6 || vk2.abs() > 1e-6 || vk3.abs() > 1e-6)
        && lens_vig_amt > 0.01;

    let src_raw = src_img.as_raw();
    let width_usize = width as usize;
    let height_usize = height as usize;
    // New calibrated TCA uses pixel centres, matching Lensfun's (size - 1)
    // convention. Saved constant-scale edits retain their original centre.
    let (tca_cx, tca_cy) = if polynomial.is_some() {
        (
            width.saturating_sub(1) as f32 / 2.0,
            height.saturating_sub(1) as f32 / 2.0,
        )
    } else {
        (cx, cy)
    };
    let tca_ctx = TcaContext {
        src_raw,
        src_width: width_usize,
        src_height: height_usize,
        cx: tca_cx,
        cy: tca_cy,
        polynomial,
        radius_norm: polynomial.map_or(0.0, |p| {
            p.radius_scale / (tca_cx as f64).hypot(tca_cy as f64).max(1.0)
        }),
        amount: params.lens_tca_amount,
    };

    out_buffer
        .par_chunks_exact_mut(width_usize * 3)
        .enumerate()
        .for_each(|(y, row_pixel_data)| {
            let y_f = y as f32;
            let mut current_vec = origin_vec + (step_vec_y * y_f);

            for pixel in row_pixel_data.as_chunks_mut::<3>().0.iter_mut() {
                if current_vec.z.abs() > 1e-6 {
                    let inv_z = 1.0 / current_vec.z;
                    let mut src_x = current_vec.x * inv_z;
                    let mut src_y = current_vec.y * inv_z;

                    if auto_crop_scale > 1.0 && lens.camera.is_none() {
                        src_x = cx + (src_x - cx) / auto_crop_scale;
                        src_y = cy + (src_y - cy) / auto_crop_scale;
                    }

                    if has_lens_correction {
                        let dx = (src_x - cx) as f64;
                        let dy = (src_y - cy) as f64;
                        let ru = (dx * dx + dy * dy).sqrt();

                        if ru > 1e-6 {
                            let scale = if lens.camera.is_some() {
                                // md-v1 divides the sampled factor by auto-scale;
                                // it does not change the lookup radius.
                                lens.scale(ru / hd) / f64::from(auto_crop_scale)
                            } else {
                                lens.scale(ru / hd)
                            };

                            src_x = cx + (dx * scale) as f32;
                            src_y = cy + (dy * scale) as f32;
                        }
                    }

                    if k_distortion.abs() > 1e-5 {
                        let dx = (src_x - cx) as f64;
                        let dy = (src_y - cy) as f64;
                        let r2_norm = (dx * dx + dy * dy) * max_radius_sq_inv;
                        let f = 1.0 + k_distortion * r2_norm;

                        src_x = cx + (dx * f) as f32;
                        src_y = cy + (dy * f) as f32;
                    }

                    if has_tca {
                        interpolate_pixel_with_tca(&tca_ctx, src_x, src_y, vr, vb, pixel);
                    } else if clamp_camera_edges {
                        interpolate_camera_pixel(
                            src_raw,
                            width_usize,
                            height_usize,
                            src_x,
                            src_y,
                            pixel,
                        );
                    } else {
                        interpolate_pixel(src_raw, width_usize, height_usize, src_x, src_y, pixel);
                    }

                    if has_vignetting {
                        let dx = (src_x - cx) as f64;
                        let dy = (src_y - cy) as f64;
                        let ru = (dx * dx + dy * dy).sqrt();
                        let v_factor = lens_vignetting_factor(vk1, vk2, vk3, ru / hd);

                        if v_factor > 1e-6 {
                            let correction_gain = 1.0 / v_factor;
                            let final_gain = 1.0 + (correction_gain - 1.0) * lens_vig_amt;

                            pixel[0] *= final_gain as f32;
                            pixel[1] *= final_gain as f32;
                            pixel[2] *= final_gain as f32;
                        }
                    }
                }
                current_vec += step_vec_x;
            }
        });

    let out_img = Rgb32FImage::from_vec(width, height, out_buffer).unwrap();
    DynamicImage::ImageRgb32F(out_img)
}

pub(super) fn unwarp_image_geometry(
    warped_image: &DynamicImage,
    params: GeometryParams,
) -> DynamicImage {
    let converted;
    let src_img = match warped_image.as_rgb32f() {
        Some(buffer) => buffer,
        None => {
            converted = warped_image.to_rgb32f();
            &converted
        }
    };
    let (width, height) = src_img.dimensions();
    let mut out_buffer = vec![0.0f32; (width * height * 3) as usize];

    let (forward_transform, cx, cy, half_diagonal) =
        build_transform_matrices(&params, width as f32, height as f32);
    let max_radius_sq_inv = 1.0 / ((cx * cx + cy * cy) as f64);
    let hd = half_diagonal;

    let k_distortion = (params.distortion as f64 / 100.0) * 2.5;
    let lens = LensDistortion::new(&params);

    let has_lens_correction = lens.enabled;

    let auto_crop_scale = if has_lens_correction || k_distortion.abs() > 1e-5 {
        compute_lens_auto_crop_scale(&params, width as f32, height as f32) as f32
    } else {
        1.0
    };

    let src_raw = src_img.as_raw();
    let width_usize = width as usize;
    let height_usize = height as usize;

    out_buffer
        .par_chunks_exact_mut(width_usize * 3)
        .enumerate()
        .for_each(|(y, row_pixel_data)| {
            let y_f = y as f32;

            for (x, pixel) in row_pixel_data.as_chunks_mut::<3>().0.iter_mut().enumerate() {
                let x_f = x as f32;
                let mut current_x = x_f;
                let mut current_y = y_f;

                if k_distortion.abs() > 1e-5 {
                    let dx = (current_x - cx) as f64;
                    let dy = (current_y - cy) as f64;
                    let r_distorted = (dx * dx + dy * dy).sqrt();

                    if r_distorted > 1e-6 {
                        let k_effective = k_distortion * max_radius_sq_inv;
                        let r_straight = solve_generic_distortion_inv(r_distorted, k_effective);

                        let scale = r_straight / r_distorted;
                        current_x = cx + (dx * scale) as f32;
                        current_y = cy + (dy * scale) as f32;
                    }
                }

                if has_lens_correction {
                    let dx = (current_x - cx) as f64;
                    let dy = (current_y - cy) as f64;
                    let observed_rd = (dx * dx + dy * dy).sqrt();
                    let rd = if lens.camera.is_some() {
                        observed_rd * f64::from(auto_crop_scale)
                    } else {
                        observed_rd
                    };

                    if observed_rd > 1e-6 {
                        let mut ru = rd;

                        for _ in 0..8 {
                            let ru_norm = ru / hd;
                            let (factor, f_prime) = lens.factor_and_slope(ru_norm);
                            let f_val = ru * factor;

                            let g_val = ru + (f_val - ru) * lens.amount - rd;
                            let g_prime = 1.0 + (f_prime - 1.0) * lens.amount;

                            if g_prime.abs() < 1e-7 {
                                break;
                            }
                            let delta = g_val / g_prime;
                            ru -= delta;
                            if delta.abs() < 1e-4 {
                                break;
                            }
                        }

                        let scale = ru / observed_rd;
                        current_x = cx + (dx * scale) as f32;
                        current_y = cy + (dy * scale) as f32;
                    }
                }

                if auto_crop_scale > 1.0 && lens.camera.is_none() {
                    current_x = cx + (current_x - cx) * auto_crop_scale;
                    current_y = cy + (current_y - cy) * auto_crop_scale;
                }

                let target_vec = forward_transform * NaVector3::new(current_x, current_y, 1.0);

                if target_vec.z.abs() > 1e-6 {
                    let inv_z = 1.0 / target_vec.z;

                    let src_x = target_vec.x * inv_z;
                    let src_y = target_vec.y * inv_z;

                    interpolate_pixel(src_raw, width_usize, height_usize, src_x, src_y, pixel);
                }
            }
        });

    let out_img = Rgb32FImage::from_vec(width, height, out_buffer).unwrap();
    DynamicImage::ImageRgb32F(out_img)
}

pub(super) fn inverse_transform_point(
    mut x: f64,
    mut y: f64,
    mut curr_w: f64,
    mut curr_h: f64,
    adjustments: &serde_json::Value,
) -> (f64, f64) {
    let rotation_degrees = adjustments
        .get("rotation")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    if rotation_degrees.abs() > 1e-5 {
        let cx = curr_w / 2.0;
        let cy = curr_h / 2.0;
        let theta_rad = -rotation_degrees * std::f64::consts::PI / 180.0;
        let cos_t = theta_rad.cos();
        let sin_t = theta_rad.sin();

        let dx = x - cx;
        let dy = y - cy;
        x = cx + dx * cos_t - dy * sin_t;
        y = cy + dx * sin_t + dy * cos_t;
    }

    let flip_h = adjustments
        .get("flipHorizontal")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let flip_v = adjustments
        .get("flipVertical")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if flip_h {
        x = curr_w - x;
    }
    if flip_v {
        y = curr_h - y;
    }

    let steps = adjustments
        .get("orientationSteps")
        .and_then(|v| v.as_u64())
        .unwrap_or(0) as u8;
    let inverse_steps = (4 - (steps % 4)) % 4;
    for _ in 0..inverse_steps {
        let new_x = curr_h - y;
        let new_y = x;
        x = new_x;
        y = new_y;
        std::mem::swap(&mut curr_w, &mut curr_h);
    }

    let params = user_geometry_params(adjustments);
    let width = curr_w as f32;
    let height = curr_h as f32;

    let (forward_transform, cx_f32, cy_f32, hd) = build_transform_matrices(&params, width, height);
    let cx = cx_f32 as f64;
    let cy = cy_f32 as f64;
    let inv = forward_transform
        .try_inverse()
        .unwrap_or(nalgebra::Matrix3::identity());

    let vec = inv * nalgebra::Vector3::new(x as f32, y as f32, 1.0);
    if vec.z.abs() > 1e-6 {
        let inv_z = 1.0 / (vec.z as f64);
        let mut src_x = (vec.x as f64) * inv_z;
        let mut src_y = (vec.y as f64) * inv_z;

        let k_distortion = (params.distortion as f64 / 100.0) * 2.5;
        let lens = LensDistortion::new(&params);

        let has_lens_correction = lens.enabled;

        let auto_crop_scale = if has_lens_correction || k_distortion.abs() > 1e-5 {
            compute_lens_auto_crop_scale(&params, width, height)
        } else {
            1.0
        };

        if auto_crop_scale > 1.0 && lens.camera.is_none() {
            src_x = cx + (src_x - cx) / auto_crop_scale;
            src_y = cy + (src_y - cy) / auto_crop_scale;
        }

        if has_lens_correction {
            let dx = src_x - cx;
            let dy = src_y - cy;
            let ru = (dx * dx + dy * dy).sqrt();

            if ru > 1e-6 {
                let scale = if lens.camera.is_some() {
                    lens.scale(ru / hd) / auto_crop_scale
                } else {
                    lens.scale(ru / hd)
                };

                src_x = cx + (dx * scale);
                src_y = cy + (dy * scale);
            }
        }

        if k_distortion.abs() > 1e-5 {
            let max_radius_sq_inv = 1.0 / (cx * cx + cy * cy);
            let dx = src_x - cx;
            let dy = src_y - cy;
            let r2_norm = (dx * dx + dy * dy) * max_radius_sq_inv;
            let f = 1.0 + k_distortion * r2_norm;

            src_x = cx + (dx * f);
            src_y = cy + (dy * f);
        }

        return (src_x, src_y);
    }

    (x, y)
}

fn is_manual_geometry_identity(params: &GeometryParams) -> bool {
    !(params.guided_perspective_enabled && params.guided_lines.len() >= 2)
        && params.distortion == 0.0
        && params.vertical == 0.0
        && params.horizontal == 0.0
        && params.rotate == 0.0
        && params.aspect == 0.0
        && params.scale == 100.0
        && params.x_offset == 0.0
        && params.y_offset == 0.0
}

pub(super) fn is_geometry_identity(params: &GeometryParams) -> bool {
    if !is_manual_geometry_identity(params) {
        return false;
    }

    let dist_identity = !params.lens_distortion_enabled
        || if let Some(table) = params
            .camera_data
            .as_ref()
            .and_then(|data| data.distortion.as_ref())
        {
            params.lens_distortion_amount == 0.0 || table.iter().all(|sample| *sample == 0)
        } else {
            params.lens_distortion_amount == 0.0
                || ((params.lens_distortion_amount - 1.0).abs() < 1e-4
                    && params.lens_dist_k1.abs() < 1e-6
                    && params.lens_dist_k2.abs() < 1e-6
                    && params.lens_dist_k3.abs() < 1e-6)
        };

    let tca_identity = !params.lens_tca_enabled
        || params.lens_tca_amount == 0.0
        || if let Some(p) = &params.tca_poly3 {
            params.lens_tca_amount == 0.0
                || (params.tca_vr == 1.0
                    && params.tca_vb == 1.0
                    && p.cr == 0.0
                    && p.cb == 0.0
                    && p.br == 0.0
                    && p.bb == 0.0)
        } else {
            (params.lens_tca_amount - 1.0).abs() < 1e-4
                && params.tca_vr == 1.0
                && params.tca_vb == 1.0
        };

    let vig_identity = !params.lens_vignette_enabled
        || if let Some(table) = params
            .camera_data
            .as_ref()
            .and_then(|data| data.vignetting.as_ref())
        {
            params.lens_vignette_amount == 0.0 || table.iter().all(|sample| *sample == 0)
        } else {
            params.lens_vignette_amount == 0.0
                || ((params.lens_vignette_amount - 1.0).abs() < 1e-4
                    && params.vig_k1.abs() < 1e-6
                    && params.vig_k2.abs() < 1e-6
                    && params.vig_k3.abs() < 1e-6)
        };

    dist_identity && tca_identity && vig_identity
}
