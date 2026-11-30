use crate::masks::morphology::for_each_mask_row;
use image::GrayImage;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::f32::consts::PI;

#[derive(Serialize, Deserialize, Debug, Clone, Default)]
#[serde(rename_all = "camelCase")]
struct RadialMaskParameters {
    center_x: f64,
    center_y: f64,
    radius_x: f64,
    radius_y: f64,
    rotation: f32,
    feather: f32,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
struct LinearMaskParameters {
    start_x: f64,
    start_y: f64,
    end_x: f64,
    end_y: f64,
    #[serde(default = "default_range")]
    range: f32,
}

fn default_range() -> f32 {
    50.0
}

impl Default for LinearMaskParameters {
    fn default() -> Self {
        Self {
            start_x: 0.0,
            start_y: 0.0,
            end_x: 0.0,
            end_y: 0.0,
            range: default_range(),
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct BrushLine {
    pub tool: String,
    pub brush_size: f32,
    pub points: Vec<Point>,
    #[serde(default = "default_brush_feather")]
    pub feather: f32,
}

fn default_brush_feather() -> f32 {
    0.5
}

#[derive(Serialize, Deserialize, Debug, Clone, Default)]
#[serde(rename_all = "camelCase")]
struct BrushMaskParameters {
    #[serde(default)]
    lines: Vec<BrushLine>,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
struct FlowLine {
    tool: String,
    brush_size: f32,
    points: Vec<Point>,
    #[serde(default = "default_brush_feather")]
    feather: f32,
    #[serde(default = "default_line_flow")]
    flow: f32,
}

fn default_line_flow() -> f32 {
    10.0
}

#[derive(Serialize, Deserialize, Debug, Clone, Default)]
#[serde(rename_all = "camelCase")]
struct FlowMaskParameters {
    #[serde(default)]
    lines: Vec<FlowLine>,
    /// Imported Lightroom dabs may deposit less than one 8-bit alpha step.
    #[serde(default)]
    high_precision_accumulation: bool,
}

fn stroke_bounds(
    points: &[Point],
    width: u32,
    height: u32,
    radius: f32,
    scale: f32,
    crop_offset: (f32, f32),
) -> Option<(u32, u32, u32, u32)> {
    if width == 0 || height == 0 || points.is_empty() {
        return None;
    }

    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    let r_pad = radius.ceil() + 2.0;

    for p in points {
        let px = p.x as f32 * scale - crop_offset.0;
        let py = p.y as f32 * scale - crop_offset.1;

        min_x = min_x.min(px - r_pad);
        min_y = min_y.min(py - r_pad);
        max_x = max_x.max(px + r_pad);
        max_y = max_y.max(py + r_pad);
    }

    if max_x < 0.0 || max_y < 0.0 || min_x > (width - 1) as f32 || min_y > (height - 1) as f32 {
        return None;
    }

    let min_x = min_x.floor().max(0.0).min((width - 1) as f32) as u32;
    let min_y = min_y.floor().max(0.0).min((height - 1) as f32) as u32;
    let max_x = max_x.ceil().max(0.0).min((width - 1) as f32) as u32;
    let max_y = max_y.ceil().max(0.0).min((height - 1) as f32) as u32;

    if min_x > max_x || min_y > max_y {
        None
    } else {
        Some((min_x, min_y, max_x, max_y))
    }
}

#[allow(clippy::too_many_arguments)]
fn render_stroke_layer_parallel(
    points: &[Point],
    radius: f32,
    feather: f32,
    scale: f32,
    crop_offset: (f32, f32),
    layer_offset: (f32, f32),
    bb_w: u32,
    bb_h: u32,
) -> GrayImage {
    let mut out_pixels = vec![0u8; (bb_w * bb_h) as usize];
    if points.is_empty() || radius <= 0.0 {
        return GrayImage::from_raw(bb_w, bb_h, out_pixels).unwrap();
    }

    struct Segment {
        x1: f32,
        y1: f32,
        dx: f32,
        dy: f32,
        len_sq: f32,
        bounds_left: i32,
        bounds_right: i32,
        bounds_top: i32,
        bounds_bottom: i32,
    }

    let mut segments = Vec::with_capacity(points.len().saturating_sub(1));
    for pair in points.windows(2) {
        let x1 = pair[0].x as f32 * scale - crop_offset.0 - layer_offset.0;
        let y1 = pair[0].y as f32 * scale - crop_offset.1 - layer_offset.1;
        let x2 = pair[1].x as f32 * scale - crop_offset.0 - layer_offset.0;
        let y2 = pair[1].y as f32 * scale - crop_offset.1 - layer_offset.1;

        let left = ((x1.min(x2) - radius).floor() as i32).max(0);
        let right = ((x1.max(x2) + radius).ceil() as i32).min(bb_w as i32 - 1);
        let top = ((y1.min(y2) - radius).floor() as i32).max(0);
        let bottom = ((y1.max(y2) + radius).ceil() as i32).min(bb_h as i32 - 1);

        if left > right || top > bottom {
            continue;
        }

        let dx = x2 - x1;
        let dy = y2 - y1;
        let len_sq = dx * dx + dy * dy;

        segments.push(Segment {
            x1,
            y1,
            dx,
            dy,
            len_sq,
            bounds_left: left,
            bounds_right: right,
            bounds_top: top,
            bounds_bottom: bottom,
        });
    }

    let mut single_point = None;
    if segments.is_empty() && !points.is_empty() {
        let x1 = points[0].x as f32 * scale - crop_offset.0 - layer_offset.0;
        let y1 = points[0].y as f32 * scale - crop_offset.1 - layer_offset.1;
        let left = ((x1 - radius).floor() as i32).max(0);
        let right = ((x1 + radius).ceil() as i32).min(bb_w as i32 - 1);
        let top = ((y1 - radius).floor() as i32).max(0);
        let bottom = ((y1 + radius).ceil() as i32).min(bb_h as i32 - 1);
        if left <= right && top <= bottom {
            single_point = Some((x1, y1, left, right, top, bottom));
        }
    }

    let feather_amount = feather.clamp(0.0, 1.0);
    let inner_radius = radius * (1.0 - feather_amount);
    let feather_range = (radius - inner_radius).max(0.01);
    let radius_sq = radius * radius;
    let inner_radius_sq = inner_radius * inner_radius;

    out_pixels
        .par_chunks_mut(bb_w as usize)
        .enumerate()
        .for_each(|(y, row)| {
            let py = y as f32;
            let y_i32 = y as i32;

            let mut active_segments = Vec::new();
            for seg in &segments {
                if y_i32 >= seg.bounds_top && y_i32 <= seg.bounds_bottom {
                    active_segments.push(seg);
                }
            }

            let is_point_active = if let Some(pt) = &single_point {
                y_i32 >= pt.4 && y_i32 <= pt.5
            } else {
                false
            };

            if active_segments.is_empty() && !is_point_active {
                return;
            }

            for (x, pixel) in row.iter_mut().enumerate() {
                let px = x as f32;
                let x_i32 = x as i32;

                let mut min_dist_sq = radius_sq + 1.0;

                for seg in &active_segments {
                    if x_i32 >= seg.bounds_left && x_i32 <= seg.bounds_right {
                        let dist_sq = if seg.len_sq < 0.0001 {
                            (px - seg.x1) * (px - seg.x1) + (py - seg.y1) * (py - seg.y1)
                        } else {
                            let t = (((px - seg.x1) * seg.dx + (py - seg.y1) * seg.dy)
                                / seg.len_sq)
                                .clamp(0.0, 1.0);
                            let proj_x = seg.x1 + t * seg.dx;
                            let proj_y = seg.y1 + t * seg.dy;
                            (px - proj_x) * (px - proj_x) + (py - proj_y) * (py - proj_y)
                        };
                        if dist_sq < min_dist_sq {
                            min_dist_sq = dist_sq;
                        }
                    }
                }

                if is_point_active {
                    let pt = single_point.as_ref().unwrap();
                    if x_i32 >= pt.2 && x_i32 <= pt.3 {
                        let dist_sq = (px - pt.0) * (px - pt.0) + (py - pt.1) * (py - pt.1);
                        if dist_sq < min_dist_sq {
                            min_dist_sq = dist_sq;
                        }
                    }
                }

                if min_dist_sq <= radius_sq {
                    let intensity = if min_dist_sq <= inner_radius_sq {
                        1.0
                    } else {
                        let dist = min_dist_sq.sqrt();
                        let t = ((dist - inner_radius) / feather_range).clamp(0.0, 1.0);
                        1.0 - (t * t * (3.0 - 2.0 * t))
                    };
                    *pixel = (intensity * 255.0).round() as u8;
                }
            }
        });

    GrayImage::from_raw(bb_w, bb_h, out_pixels).unwrap()
}

pub fn generate_radial_bitmap(
    params_value: &Value,
    width: u32,
    height: u32,
    scale: f32,
    crop_offset: (f32, f32),
) -> GrayImage {
    let params: RadialMaskParameters =
        serde_json::from_value(params_value.clone()).unwrap_or_default();
    let mut mask = GrayImage::new(width, height);

    let center_x = (params.center_x as f32 * scale - crop_offset.0) as i32;
    let center_y = (params.center_y as f32 * scale - crop_offset.1) as i32;
    let radius_x = params.radius_x as f32 * scale;
    let radius_y = params.radius_y as f32 * scale;
    let rotation_rad = params.rotation * PI / 180.0;
    let cos_rot = rotation_rad.cos();
    let sin_rot = rotation_rad.sin();
    let inner_bound = 1.0 - params.feather.clamp(0.0, 1.0);

    for_each_mask_row(&mut mask, |y, row| {
        for (x, value) in row.iter_mut().enumerate() {
            let dx = x as f32 - center_x as f32;
            let dy = y as f32 - center_y as f32;

            let rot_dx = dx * cos_rot + dy * sin_rot;
            let rot_dy = -dx * sin_rot + dy * cos_rot;

            let norm_x = rot_dx / radius_x.max(0.01);
            let norm_y = rot_dy / radius_y.max(0.01);

            let dist = (norm_x.powi(2) + norm_y.powi(2)).sqrt();

            let intensity = 1.0 - (dist - inner_bound) / (1.0 - inner_bound).max(0.01);
            let clamped_intensity = intensity.clamp(0.0, 1.0);

            *value = (clamped_intensity * 255.0) as u8;
        }
    });

    mask
}

pub fn generate_linear_bitmap(
    params_value: &Value,
    width: u32,
    height: u32,
    scale: f32,
    crop_offset: (f32, f32),
) -> GrayImage {
    let params: LinearMaskParameters =
        serde_json::from_value(params_value.clone()).unwrap_or_default();
    let mut mask = GrayImage::new(width, height);

    let start_x = params.start_x as f32 * scale - crop_offset.0;
    let start_y = params.start_y as f32 * scale - crop_offset.1;
    let end_x = params.end_x as f32 * scale - crop_offset.0;
    let end_y = params.end_y as f32 * scale - crop_offset.1;
    let range = params.range * scale;

    let line_vec_x = end_x - start_x;
    let line_vec_y = end_y - start_y;

    let len_sq = line_vec_x.powi(2) + line_vec_y.powi(2);

    if len_sq < 0.01 {
        return mask;
    }

    let perp_vec_x = -line_vec_y / len_sq.sqrt();
    let perp_vec_y = line_vec_x / len_sq.sqrt();

    let half_width = range.max(0.01);

    for_each_mask_row(&mut mask, |y_u, row| {
        let y = y_u as f32;
        for (x_u, value) in row.iter_mut().enumerate() {
            let x = x_u as f32;

            let pixel_vec_x = x - start_x;
            let pixel_vec_y = y - start_y;

            let dist_perp = pixel_vec_x * perp_vec_x + pixel_vec_y * perp_vec_y;

            let t = dist_perp / half_width;

            let intensity = 0.5 - t * 0.5;

            let clamped_intensity = intensity.clamp(0.0, 1.0);

            *value = (clamped_intensity * 255.0) as u8;
        }
    });

    mask
}

pub fn generate_brush_bitmap(
    params_value: &Value,
    width: u32,
    height: u32,
    scale: f32,
    crop_offset: (f32, f32),
) -> GrayImage {
    let params: BrushMaskParameters =
        serde_json::from_value(params_value.clone()).unwrap_or_default();
    let mut final_mask = GrayImage::new(width, height);

    for line in &params.lines {
        if line.points.is_empty() {
            continue;
        }

        let is_eraser = line.tool == "eraser";
        let radius = (line.brush_size * scale / 2.0).max(0.0);
        let feather = line.feather.clamp(0.0, 1.0);

        let Some((min_x, min_y, max_x, max_y)) =
            stroke_bounds(&line.points, width, height, radius, scale, crop_offset)
        else {
            continue;
        };

        let bb_w = max_x - min_x + 1;
        let bb_h = max_y - min_y + 1;
        let layer_offset = (min_x as f32, min_y as f32);

        let line_mask = render_stroke_layer_parallel(
            &line.points,
            radius,
            feather,
            scale,
            crop_offset,
            layer_offset,
            bb_w,
            bb_h,
        );

        for y in 0..bb_h {
            for x in 0..bb_w {
                let src_val = line_mask.get_pixel(x, y)[0] as f32 / 255.0;
                if src_val <= 0.0 {
                    continue;
                }

                let abs_x = min_x + x;
                let abs_y = min_y + y;
                let dst_pixel = final_mask.get_pixel_mut(abs_x, abs_y);
                let dst_val = dst_pixel[0] as f32 / 255.0;

                let blended = if is_eraser {
                    dst_val * (1.0 - src_val)
                } else {
                    dst_val + src_val - dst_val * src_val
                };

                dst_pixel[0] = (blended.clamp(0.0, 1.0) * 255.0).round() as u8;
            }
        }
    }

    final_mask
}

pub fn generate_flow_bitmap(
    params_value: &Value,
    width: u32,
    height: u32,
    scale: f32,
    crop_offset: (f32, f32),
) -> GrayImage {
    let params: FlowMaskParameters =
        serde_json::from_value(params_value.clone()).unwrap_or_default();
    let mut final_mask = GrayImage::new(width, height);
    let mut precise = params
        .high_precision_accumulation
        .then(|| vec![0.0f32; width as usize * height as usize]);

    for line in &params.lines {
        if line.points.is_empty() {
            continue;
        }

        let is_eraser = line.tool == "eraser";
        let flow_per_stroke = (line.flow.clamp(0.0, 100.0) / 100.0) * 255.0;
        let radius = (line.brush_size * scale / 2.0).max(0.0);
        let feather = line.feather.clamp(0.0, 1.0);

        let Some((min_x, min_y, max_x, max_y)) =
            stroke_bounds(&line.points, width, height, radius, scale, crop_offset)
        else {
            continue;
        };

        let bb_w = max_x - min_x + 1;
        let bb_h = max_y - min_y + 1;
        let layer_offset = (min_x as f32, min_y as f32);

        let line_mask = render_stroke_layer_parallel(
            &line.points,
            radius,
            feather,
            scale,
            crop_offset,
            layer_offset,
            bb_w,
            bb_h,
        );

        for y in 0..bb_h {
            for x in 0..bb_w {
                let stroke_pixel = line_mask.get_pixel(x, y)[0] as f32;
                if stroke_pixel <= 0.0 {
                    continue;
                }

                let abs_x = min_x + x;
                let abs_y = min_y + y;
                let pixel = final_mask.get_pixel_mut(abs_x, abs_y);

                let index = abs_y as usize * width as usize + abs_x as usize;
                let c_norm = precise
                    .as_ref()
                    .map_or(pixel[0] as f32 / 255.0, |p| p[index]);
                let deposit = (stroke_pixel / 255.0) * flow_per_stroke;
                let delta = if precise.is_some() {
                    deposit
                } else {
                    deposit.round()
                };
                let d_norm = (delta / 255.0).clamp(0.0, 1.0);

                let next = if is_eraser {
                    c_norm * (1.0 - d_norm)
                } else {
                    c_norm + d_norm - c_norm * d_norm
                };

                if let Some(p) = precise.as_mut() {
                    p[index] = next.clamp(0.0, 1.0);
                } else {
                    pixel[0] = (next.clamp(0.0, 1.0) * 255.0).round() as u8;
                }
            }
        }
    }

    if let Some(precise) = precise {
        for (pixel, weight) in final_mask.pixels_mut().zip(precise) {
            pixel[0] = (weight * 255.0).round() as u8;
        }
    }
    final_mask
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn directed_linear_boundaries_cover_the_expected_half_plane_and_feather() {
        let parameters = |start_x, start_y, end_x, end_y, range| {
            json!({
                "startX":start_x,"startY":start_y,"endX":end_x,"endY":end_y,"range":range
            })
        };
        let horizontal = generate_linear_bitmap(
            &parameters(16.0, 48.0, 112.0, 48.0, 8.0),
            128,
            96,
            1.0,
            (0.0, 0.0),
        );
        for (y, expected) in [(0, 255), (40, 255), (48, 127), (56, 0), (95, 0)] {
            assert_eq!(horizontal.get_pixel(64, y)[0], expected);
        }
        let vertical = generate_linear_bitmap(
            &parameters(64.0, 16.0, 64.0, 80.0, 8.0),
            128,
            96,
            1.0,
            (0.0, 0.0),
        );
        assert_eq!(vertical.get_pixel(0, 48)[0], 0);
        assert_eq!(vertical.get_pixel(64, 48)[0], 127);
        assert_eq!(vertical.get_pixel(72, 48)[0], 255);
        let diagonal = generate_linear_bitmap(
            &parameters(16.0, 16.0, 80.0, 80.0, 8.0),
            128,
            96,
            1.0,
            (0.0, 0.0),
        );
        assert_eq!(diagonal.get_pixel(80, 16)[0], 255);
        assert_eq!(diagonal.get_pixel(16, 80)[0], 0);
        assert_eq!(diagonal.get_pixel(48, 48)[0], 127);
        let near_horizontal = generate_linear_bitmap(
            &parameters(16.0, 48.0, 112.0, 48.001, 8.0),
            128,
            96,
            1.0,
            (0.0, 0.0),
        );
        let reversed = generate_linear_bitmap(
            &parameters(112.0, 48.0, 16.0, 48.0, 8.0),
            128,
            96,
            1.0,
            (0.0, 0.0),
        );
        for ((plain, near), reversed) in horizontal
            .as_raw()
            .iter()
            .zip(near_horizontal.as_raw())
            .zip(reversed.as_raw())
        {
            assert!(plain.abs_diff(*near) <= 1);
            assert!((i16::from(*plain) + i16::from(*reversed) - 255).abs() <= 1);
        }
        let reduced = generate_linear_bitmap(
            &parameters(16.0, 48.0, 112.0, 48.0, 8.0),
            64,
            48,
            0.5,
            (0.0, 0.0),
        );
        for (x, y, pixel) in reduced.enumerate_pixels() {
            assert_eq!(*pixel, *horizontal.get_pixel(x * 2, y * 2));
        }
        let near_edge = generate_linear_bitmap(
            &parameters(16.0, 94.0, 112.0, 94.0, 10.0),
            128,
            96,
            1.0,
            (0.0, 0.0),
        );
        assert!(near_edge.as_raw().iter().all(|value| *value > 0));
        let empty = generate_linear_bitmap(
            &parameters(64.0, 48.0, 64.0, 48.0, 8.0),
            128,
            96,
            1.0,
            (0.0, 0.0),
        );
        assert!(empty.as_raw().iter().all(|value| *value == 0));
    }
}

#[cfg(test)]
mod imported_flow_precision_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn tiny_imported_dabs_accumulate_and_erase_before_final_quantization() {
        let line = json!({"tool":"brush","brushSize":8,"feather":0,"flow":0.01,"points":[{"x":10,"y":10}]});
        let mut params = json!({"lines":vec![line;100]});
        let legacy = generate_flow_bitmap(&params, 20, 20, 1.0, (0.0, 0.0));
        assert_eq!(legacy.get_pixel(10, 10)[0], 0);
        params["highPrecisionAccumulation"] = json!(true);
        let precise = generate_flow_bitmap(&params, 20, 20, 1.0, (0.0, 0.0));
        assert_eq!(precise.get_pixel(10, 10)[0], 3);
        assert_eq!(precise.get_pixel(0, 0)[0], 0);
        params["lines"].as_array_mut().unwrap().push(json!({"tool":"eraser","brushSize":8,"feather":0,"flow":100,"points":[{"x":10,"y":10}]}));
        let erased = generate_flow_bitmap(&params, 20, 20, 1.0, (0.0, 0.0));
        assert_eq!(erased.get_pixel(10, 10)[0], 0);
    }

    #[test]
    fn existing_flow_parameters_keep_their_previous_rounding() {
        let line = json!({"tool":"brush","brushSize":8,"feather":0,"flow":5.69,"points":[{"x":10,"y":10}]});
        let mut params = json!({"lines":[line.clone(),line]});
        assert_eq!(
            generate_flow_bitmap(&params, 20, 20, 1.0, (0.0, 0.0)).get_pixel(10, 10)[0],
            29
        );
        params["highPrecisionAccumulation"] = json!(true);
        assert_eq!(
            generate_flow_bitmap(&params, 20, 20, 1.0, (0.0, 0.0)).get_pixel(10, 10)[0],
            28
        );
    }
}
