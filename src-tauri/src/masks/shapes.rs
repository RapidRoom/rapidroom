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
    #[serde(default)]
    inverse_plane: Option<[f64; 9]>,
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

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(rename_all = "camelCase", default)]
struct RectangleMaskParameters {
    center_x: f64,
    center_y: f64,
    width: f64,
    height: f64,
    rotation: f32,
    roundness: f32,
    feather: f32,
    inverse_plane: Option<[f64; 9]>,
}

struct Unplane {
    matrix: [f64; 9],
    scale: f64,
    crop: (f64, f64),
}

impl Unplane {
    fn new(matrix: Option<[f64; 9]>, scale: f32, crop_offset: (f32, f32)) -> Option<Self> {
        Some(Self {
            matrix: matrix?,
            scale: scale as f64,
            crop: (crop_offset.0 as f64, crop_offset.1 as f64),
        })
    }

    fn place(&self, x: f32, y: f32) -> Option<(f32, f32, f32)> {
        let m = &self.matrix;
        let fx = (x as f64 + self.crop.0) / self.scale;
        let fy = (y as f64 + self.crop.1) / self.scale;
        let depth = m[6] * fx + m[7] * fy + m[8];
        if depth <= 1e-12 {
            return None;
        }
        let rx = (m[0] * fx + m[1] * fy + m[2]) / depth;
        let ry = (m[3] * fx + m[4] * fy + m[5]) / depth;
        Some((
            (rx * self.scale - self.crop.0) as f32,
            (ry * self.scale - self.crop.1) as f32,
            depth.powf(1.5) as f32,
        ))
    }
}

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(rename_all = "camelCase", default)]
struct PenPoint {
    x: f64,
    y: f64,
    in_x: f64,
    in_y: f64,
    out_x: f64,
    out_y: f64,
}

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(rename_all = "camelCase", default)]
struct PenMaskParameters {
    points: Vec<PenPoint>,
    closed: bool,
    feather: f32,
}

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(default)]
struct PolygonPoint {
    x: f64,
    y: f64,
}

// Corners only, in original-image pixels like the pen mask; Feather is the pen's 0-1 share
// of the shape's size. Nothing renders until the outline is closed.
#[derive(Deserialize, Debug, Clone, Default)]
#[serde(rename_all = "camelCase", default)]
struct PolygonMaskParameters {
    points: Vec<PolygonPoint>,
    feather: f32,
    is_initial_draw: Option<bool>,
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
    let unplane = Unplane::new(params.inverse_plane, scale, crop_offset);

    for_each_mask_row(&mut mask, |y, row| {
        for (x, value) in row.iter_mut().enumerate() {
            let (px, py) = match &unplane {
                None => (x as f32, y as f32),
                Some(unplane) => match unplane.place(x as f32, y as f32) {
                    Some((px, py, _)) => (px, py),
                    None => continue,
                },
            };
            let dx = px - center_x as f32;
            let dy = py - center_y as f32;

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

const CURVE_FLATNESS: f32 = 0.1;
const MAX_CURVE_STEPS: usize = 256;
const FEATHER_GRID_STEPS: f32 = 16.0;

fn edge_coverage(signed_distance: f32, feather: f32) -> f32 {
    let t = (0.5 - signed_distance / feather.max(1.0)).clamp(0.0, 1.0);
    if feather > 1.0 {
        t * t * (3.0 - 2.0 * t)
    } else {
        t
    }
}

fn shape_bounds(
    (min_x, min_y, max_x, max_y): (f32, f32, f32, f32),
    width: u32,
    height: u32,
) -> Option<(usize, usize, usize, usize)> {
    if width == 0
        || height == 0
        || max_x < 0.0
        || max_y < 0.0
        || min_x >= width as f32
        || min_y >= height as f32
    {
        return None;
    }
    Some((
        min_x.floor().max(0.0) as usize,
        min_y.floor().max(0.0) as usize,
        (max_x.ceil() as usize).min(width as usize - 1),
        (max_y.ceil() as usize).min(height as usize - 1),
    ))
}

fn fill_within(
    mask: &mut GrayImage,
    (x0, y0, x1, y1): (usize, usize, usize, usize),
    fill_row: impl Fn(f32, usize, &mut [u8]) + Sync,
) {
    for_each_mask_row(mask, |y, row| {
        let y = y as usize;
        if (y0..=y1).contains(&y) {
            fill_row(y as f32 + 0.5, x0, &mut row[x0..=x1]);
        }
    });
}

fn coverage_byte(coverage: f32) -> u8 {
    (coverage * 255.0 + 0.5) as u8
}

pub fn generate_rectangle_bitmap(
    params_value: &Value,
    width: u32,
    height: u32,
    scale: f32,
    crop_offset: (f32, f32),
) -> GrayImage {
    let params: RectangleMaskParameters =
        serde_json::from_value(params_value.clone()).unwrap_or_default();
    let mut mask = GrayImage::new(width, height);

    let half_w = params.width.abs() as f32 * scale / 2.0;
    let half_h = params.height.abs() as f32 * scale / 2.0;
    if half_w <= 0.0 || half_h <= 0.0 {
        return mask;
    }
    let center_x = params.center_x as f32 * scale - crop_offset.0;
    let center_y = params.center_y as f32 * scale - crop_offset.1;
    let short = half_w.min(half_h);
    let radius = params.roundness.clamp(0.0, 1.0) * short;
    let feather = params.feather.clamp(0.0, 1.0) * 2.0 * short;
    let (sin, cos) = (params.rotation * PI / 180.0).sin_cos();
    let reach = feather.max(1.0) / 2.0 + 1.0;
    let extent_x = half_w * cos.abs() + half_h * sin.abs() + reach;
    let extent_y = half_w * sin.abs() + half_h * cos.abs() + reach;
    let unplane = Unplane::new(params.inverse_plane, scale, crop_offset);
    let extent = if unplane.is_some() {
        (0.0, 0.0, width as f32, height as f32)
    } else {
        (
            center_x - extent_x,
            center_y - extent_y,
            center_x + extent_x,
            center_y + extent_y,
        )
    };
    let Some(bounds) = shape_bounds(extent, width, height) else {
        return mask;
    };
    let (inner_w, inner_h) = (half_w - radius, half_h - radius);

    fill_within(&mut mask, bounds, |py, x0, span| {
        for (offset, value) in span.iter_mut().enumerate() {
            let px = (x0 + offset) as f32 + 0.5;
            let (sx, sy, stretch) = match &unplane {
                None => (px, py, 1.0),
                Some(unplane) => match unplane.place(px, py) {
                    Some(placed) => placed,
                    None => continue,
                },
            };
            let (dx, dy) = (sx - center_x, sy - center_y);
            let qx = (dx * cos + dy * sin).abs() - inner_w;
            let qy = (dy * cos - dx * sin).abs() - inner_h;
            let (outside_x, outside_y) = (qx.max(0.0), qy.max(0.0));
            let distance = (outside_x * outside_x + outside_y * outside_y).sqrt()
                + qx.max(qy).min(0.0)
                - radius;
            *value = coverage_byte(edge_coverage(distance * stretch, feather * stretch));
        }
    });

    mask
}

struct Edge {
    x0: f32,
    y0: f32,
    dx: f32,
    dy: f32,
    len_sq: f32,
    x_range: (f32, f32),
    y_range: (f32, f32),
}

impl Edge {
    fn new((x0, y0): (f32, f32), (x1, y1): (f32, f32)) -> Self {
        let (dx, dy) = (x1 - x0, y1 - y0);
        Self {
            x0,
            y0,
            dx,
            dy,
            len_sq: dx * dx + dy * dy,
            x_range: (x0.min(x1), x0.max(x1)),
            y_range: (y0.min(y1), y0.max(y1)),
        }
    }

    fn crossing(&self, py: f32) -> Option<(f32, i32)> {
        ((self.y0 <= py) != (self.y0 + self.dy <= py)).then(|| {
            (
                self.x0 + (py - self.y0) / self.dy * self.dx,
                if self.dy > 0.0 { 1 } else { -1 },
            )
        })
    }

    fn distance_sq(&self, px: f32, py: f32) -> f32 {
        let t = if self.len_sq > 0.0 {
            (((px - self.x0) * self.dx + (py - self.y0) * self.dy) / self.len_sq).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let (ex, ey) = (px - self.x0 - t * self.dx, py - self.y0 - t * self.dy);
        ex * ex + ey * ey
    }
}

fn flatten_pen(points: &[PenPoint], scale: f32, crop_offset: (f32, f32)) -> Vec<(f32, f32)> {
    let place = |x: f64, y: f64| {
        (
            x as f32 * scale - crop_offset.0,
            y as f32 * scale - crop_offset.1,
        )
    };
    let mut polygon = Vec::new();
    for (index, from) in points.iter().enumerate() {
        let to = &points[(index + 1) % points.len()];
        let p0 = place(from.x, from.y);
        let p1 = place(from.x + from.out_x, from.y + from.out_y);
        let p2 = place(to.x + to.in_x, to.y + to.in_y);
        let p3 = place(to.x, to.y);
        let bend = (p0.0 - 2.0 * p1.0 + p2.0)
            .hypot(p0.1 - 2.0 * p1.1 + p2.1)
            .max((p1.0 - 2.0 * p2.0 + p3.0).hypot(p1.1 - 2.0 * p2.1 + p3.1));
        let steps =
            ((0.75 * bend / CURVE_FLATNESS).sqrt().ceil() as usize).clamp(1, MAX_CURVE_STEPS);
        polygon.push(p0);
        for step in 1..steps {
            let t = step as f32 / steps as f32;
            let u = 1.0 - t;
            let (a, b, c, d) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
            polygon.push((
                a * p0.0 + b * p1.0 + c * p2.0 + d * p3.0,
                a * p0.1 + b * p1.1 + c * p2.1 + d * p3.1,
            ));
        }
    }
    polygon
}

#[derive(Clone, Copy)]
struct NearEdge<'a> {
    start: f32,
    end: f32,
    edge: &'a Edge,
    index: usize,
}

impl<'a> NearEdge<'a> {
    fn new(edge: &'a Edge, index: usize, reach: f32) -> Self {
        Self {
            start: edge.x_range.0 - reach,
            end: edge.x_range.1 + reach,
            edge,
            index,
        }
    }
}

fn near_edge_order(a: &NearEdge, b: &NearEdge) -> std::cmp::Ordering {
    a.start
        .total_cmp(&b.start)
        .then_with(|| a.index.cmp(&b.index))
}

fn emit_row_distances(
    crossings: &[(f32, i32)],
    near: &[NearEdge],
    py: f32,
    xs: impl Iterator<Item = f32>,
    reach: f32,
    mut emit: impl FnMut(f32),
) {
    let (mut winding, mut crossed, mut entered) = (0, 0, 0);
    let mut live: Vec<NearEdge> = Vec::new();
    for px in xs {
        while crossed < crossings.len() && crossings[crossed].0 < px {
            winding += crossings[crossed].1;
            crossed += 1;
        }
        while entered < near.len() && near[entered].start <= px {
            live.push(near[entered]);
            entered += 1;
        }
        live.retain(|entry| entry.end >= px);
        let nearest = live
            .iter()
            .map(|entry| entry.edge.distance_sq(px, py))
            .fold(reach * reach, f32::min)
            .sqrt();
        emit(if winding != 0 { -nearest } else { nearest });
    }
}

fn near_edges_at(edges: &[Edge], py: f32, reach: f32) -> Vec<NearEdge<'_>> {
    let mut near: Vec<NearEdge> = edges
        .iter()
        .enumerate()
        .filter(|(_, edge)| edge.y_range.0 - reach <= py && edge.y_range.1 + reach >= py)
        .map(|(index, edge)| NearEdge::new(edge, index, reach))
        .collect();
    near.sort_by(near_edge_order);
    near
}

fn row_distances(
    edges: &[Edge],
    py: f32,
    xs: impl Iterator<Item = f32>,
    reach: f32,
    mut emit: impl FnMut(f32),
) {
    let mut crossings: Vec<(f32, i32)> =
        edges.iter().filter_map(|edge| edge.crossing(py)).collect();
    crossings.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut near: Vec<(f32, f32, &Edge)> = edges
        .iter()
        .filter(|edge| edge.y_range.0 - reach <= py && edge.y_range.1 + reach >= py)
        .map(|edge| (edge.x_range.0 - reach, edge.x_range.1 + reach, edge))
        .collect();
    near.sort_by(|a, b| a.0.total_cmp(&b.0));

    let (mut winding, mut crossed, mut entered) = (0, 0, 0);
    let mut live: Vec<(f32, f32, &Edge)> = Vec::new();
    for px in xs {
        while crossed < crossings.len() && crossings[crossed].0 < px {
            winding += crossings[crossed].1;
            crossed += 1;
        }
        while entered < near.len() && near[entered].0 <= px {
            live.push(near[entered]);
            entered += 1;
        }
        live.retain(|entry| entry.1 >= px);
        let nearest = live
            .iter()
            .map(|entry| entry.2.distance_sq(px, py))
            .fold(reach * reach, f32::min)
            .sqrt();
        emit(if winding != 0 { -nearest } else { nearest });
    }
}

struct RowEdgeEvents {
    crossing_start: Vec<Vec<usize>>,
    crossing_end: Vec<Vec<usize>>,
    near_start: Vec<Vec<usize>>,
    near_end: Vec<Vec<usize>>,
}

impl RowEdgeEvents {
    fn new(edges: &[Edge], pys: &[f32], reach: f32) -> Option<Self> {
        if !reach.is_finite()
            || pys.iter().any(|py| !py.is_finite())
            || pys.windows(2).any(|pair| pair[0] > pair[1])
            || edges.iter().any(|edge| {
                !edge.x0.is_finite()
                    || !edge.y0.is_finite()
                    || !edge.dx.is_finite()
                    || !edge.dy.is_finite()
                    || !edge.len_sq.is_finite()
                    || !edge.x_range.0.is_finite()
                    || !edge.x_range.1.is_finite()
                    || !edge.y_range.0.is_finite()
                    || !edge.y_range.1.is_finite()
                    || !(edge.y0 + edge.dy).is_finite()
            })
        {
            return None;
        }

        let mut events = Self {
            crossing_start: vec![Vec::new(); pys.len()],
            crossing_end: vec![Vec::new(); pys.len() + 1],
            near_start: vec![Vec::new(); pys.len()],
            near_end: vec![Vec::new(); pys.len() + 1],
        };
        for (index, edge) in edges.iter().enumerate() {
            let other_y = edge.y0 + edge.dy;
            if other_y != edge.y0 {
                let low = edge.y0.min(other_y);
                let high = edge.y0.max(other_y);
                let start = pys.partition_point(|py| *py < low);
                let end = pys.partition_point(|py| *py < high);
                if start < end {
                    events.crossing_start[start].push(index);
                    events.crossing_end[end].push(index);
                }
            }

            let low = edge.y_range.0 - reach;
            let high = edge.y_range.1 + reach;
            let start = pys.partition_point(|py| *py < low);
            let end = pys.partition_point(|py| *py <= high);
            if start < end {
                events.near_start[start].push(index);
                events.near_end[end].push(index);
            }
        }
        Some(events)
    }
}

struct ActiveEdges<'a> {
    edges: &'a [Edge],
    reach: f32,
    crossing: Vec<usize>,
    near: Vec<NearEdge<'a>>,
}

impl<'a> ActiveEdges<'a> {
    fn new(edges: &'a [Edge], py: f32, reach: f32) -> Self {
        Self {
            edges,
            reach,
            crossing: edges
                .iter()
                .enumerate()
                .filter(|(_, edge)| edge.crossing(py).is_some())
                .map(|(index, _)| index)
                .collect(),
            near: near_edges_at(edges, py, reach),
        }
    }

    fn advance(&mut self, events: &RowEdgeEvents, row: usize) {
        for &index in &events.crossing_end[row] {
            if let Ok(position) = self.crossing.binary_search(&index) {
                self.crossing.remove(position);
            }
        }
        for &index in &events.crossing_start[row] {
            if let Err(position) = self.crossing.binary_search(&index) {
                self.crossing.insert(position, index);
            }
        }
        for &index in &events.near_end[row] {
            let entry = NearEdge::new(&self.edges[index], index, self.reach);
            if let Ok(position) = self
                .near
                .binary_search_by(|live| near_edge_order(live, &entry))
            {
                self.near.remove(position);
            }
        }
        for &index in &events.near_start[row] {
            let entry = NearEdge::new(&self.edges[index], index, self.reach);
            let position = self
                .near
                .binary_search_by(|live| near_edge_order(live, &entry))
                .unwrap_or_else(|position| position);
            self.near.insert(position, entry);
        }
    }

    fn emit(&self, py: f32, xs: impl Iterator<Item = f32>, emit: impl FnMut(f32)) {
        let mut crossings: Vec<(f32, i32)> = self
            .crossing
            .iter()
            .filter_map(|index| self.edges[*index].crossing(py))
            .collect();
        crossings.sort_by(|a, b| a.0.total_cmp(&b.0));
        emit_row_distances(&crossings, &self.near, py, xs, self.reach, emit);
    }
}

fn fill_pen_scanlines(
    mask: &mut GrayImage,
    bounds: (usize, usize, usize, usize),
    edges: &[Edge],
    reach: f32,
    feather: f32,
) -> bool {
    let (x0, y0, x1, y1) = bounds;
    let pys: Vec<f32> = (y0..=y1).map(|y| y as f32 + 0.5).collect();
    let Some(events) = RowEdgeEvents::new(edges, &pys, reach) else {
        return false;
    };
    const ROWS_PER_CHUNK: usize = 32;
    let width = mask.width() as usize;
    let pixels: &mut [u8] = mask.as_mut();
    pixels[y0 * width..(y1 + 1) * width]
        .par_chunks_mut(width * ROWS_PER_CHUNK)
        .enumerate()
        .for_each(|(chunk, pixels)| {
            let first = chunk * ROWS_PER_CHUNK;
            let mut active = ActiveEdges::new(edges, pys[first], reach);
            for (offset, row) in pixels.chunks_mut(width).enumerate() {
                let row_index = first + offset;
                if offset > 0 {
                    active.advance(&events, row_index);
                }
                let mut values = row[x0..=x1].iter_mut();
                let centers = (x0..=x1).map(|x| x as f32 + 0.5);
                active.emit(pys[row_index], centers, |distance| {
                    if let Some(value) = values.next() {
                        *value = coverage_byte(edge_coverage(distance, feather));
                    }
                });
            }
        });
    true
}

pub fn generate_pen_bitmap(
    params_value: &Value,
    width: u32,
    height: u32,
    scale: f32,
    crop_offset: (f32, f32),
) -> GrayImage {
    let params: PenMaskParameters =
        serde_json::from_value(params_value.clone()).unwrap_or_default();
    render_pen(&params, width, height, scale, crop_offset)
}

/// A polygon is a pen path whose anchors have no handles, so it fills with the pen's
/// non-zero winding rule: a self-crossing outline fills every loop it makes.
pub fn generate_polygon_bitmap(
    params_value: &Value,
    width: u32,
    height: u32,
    scale: f32,
    crop_offset: (f32, f32),
) -> GrayImage {
    let params: PolygonMaskParameters =
        serde_json::from_value(params_value.clone()).unwrap_or_default();
    if params.is_initial_draw == Some(true) || params.points.len() < 3 {
        return GrayImage::new(width, height);
    }
    let pen = PenMaskParameters {
        points: params
            .points
            .iter()
            .map(|point| PenPoint {
                x: point.x,
                y: point.y,
                ..PenPoint::default()
            })
            .collect(),
        closed: true,
        feather: params.feather,
    };
    render_pen(&pen, width, height, scale, crop_offset)
}

fn render_pen(
    params: &PenMaskParameters,
    width: u32,
    height: u32,
    scale: f32,
    crop_offset: (f32, f32),
) -> GrayImage {
    let mut mask = GrayImage::new(width, height);
    if !params.closed || params.points.len() < 2 {
        return mask;
    }

    let polygon = flatten_pen(&params.points, scale, crop_offset);
    let edges: Vec<Edge> = polygon
        .iter()
        .zip(polygon.iter().cycle().skip(1))
        .map(|(from, to)| Edge::new(*from, *to))
        .collect();
    let area = edges
        .iter()
        .map(|edge| edge.x0 * (edge.y0 + edge.dy) - (edge.x0 + edge.dx) * edge.y0)
        .sum::<f32>()
        .abs()
        / 2.0;
    let feather = params.feather.clamp(0.0, 1.0) * area.sqrt();
    let step = feather / FEATHER_GRID_STEPS;
    let reach = if step > 1.0 {
        feather / 2.0 + 2.0 * step
    } else {
        feather.max(1.0) / 2.0 + 0.5
    };
    let extent = |axis: fn(&(f32, f32)) -> f32| {
        polygon
            .iter()
            .map(axis)
            .fold((f32::INFINITY, f32::NEG_INFINITY), |(low, high), value| {
                (low.min(value), high.max(value))
            })
    };
    let ((min_x, max_x), (min_y, max_y)) = (extent(|point| point.0), extent(|point| point.1));
    let Some(bounds) = shape_bounds(
        (min_x - reach, min_y - reach, max_x + reach, max_y + reach),
        width,
        height,
    ) else {
        return mask;
    };

    if step <= 1.0 {
        if !fill_pen_scanlines(&mut mask, bounds, &edges, reach, feather) {
            fill_within(&mut mask, bounds, |py, x0, span| {
                let mut values = span.iter_mut();
                let centers = (x0..x0 + values.len()).map(|x| x as f32 + 0.5);
                row_distances(&edges, py, centers, reach, |distance| {
                    if let Some(value) = values.next() {
                        *value = coverage_byte(edge_coverage(distance, feather));
                    }
                });
            });
        }
        return mask;
    }

    let (x0, y0, x1, y1) = bounds;
    let origin = (x0 as f32 + 0.5, y0 as f32 + 0.5);
    let columns = ((x1 - x0) as f32 / step).ceil() as usize + 2;
    let rows = ((y1 - y0) as f32 / step).ceil() as usize + 2;
    let grid: Vec<Vec<f32>> = (0..rows)
        .into_par_iter()
        .map(|row| {
            let mut line = Vec::with_capacity(columns);
            let nodes = (0..columns).map(|column| origin.0 + column as f32 * step);
            row_distances(
                &edges,
                origin.1 + row as f32 * step,
                nodes,
                reach,
                |distance| line.push(distance),
            );
            line
        })
        .collect();
    fill_within(&mut mask, bounds, |py, _, span| {
        let fy = (py - origin.1) / step;
        let (row, ty) = (fy as usize, fy.fract());
        let (above, below) = (&grid[row], &grid[row + 1]);
        for (offset, value) in span.iter_mut().enumerate() {
            let fx = offset as f32 / step;
            let (column, tx) = (fx as usize, fx.fract());
            let top = above[column] + (above[column + 1] - above[column]) * tx;
            let bottom = below[column] + (below[column + 1] - below[column]) * tx;
            *value = coverage_byte(edge_coverage(top + (bottom - top) * ty, feather));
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
mod polygon_tests {
    use super::*;
    use serde_json::json;

    fn polygon(points: &[(f64, f64)], feather: f64) -> Value {
        let points: Vec<Value> = points.iter().map(|(x, y)| json!({"x":x,"y":y})).collect();
        json!({"points":points,"feather":feather})
    }

    fn render(params: &Value) -> GrayImage {
        generate_polygon_bitmap(params, 100, 100, 1.0, (0.0, 0.0))
    }

    #[test]
    fn concave_outline_leaves_its_notch_out() {
        // A U: two arms joined at the bottom, open between x 40 and 60 above y 70.
        let u = render(&polygon(
            &[
                (10.0, 10.0),
                (40.0, 10.0),
                (40.0, 70.0),
                (60.0, 70.0),
                (60.0, 10.0),
                (90.0, 10.0),
                (90.0, 90.0),
                (10.0, 90.0),
            ],
            0.0,
        ));
        for (x, y, expected) in [
            (25, 40, 255),
            (75, 40, 255),
            (50, 80, 255),
            (50, 40, 0),
            (50, 5, 0),
            (5, 50, 0),
        ] {
            assert_eq!(u.get_pixel(x, y)[0], expected, "({x}, {y})");
        }
    }

    #[test]
    fn self_crossing_outlines_fill_by_non_zero_winding() {
        // A pentagram drawn point to point: every loop winds the same way, so non-zero
        // fills the centre pentagon too (even-odd would leave it empty).
        let star: Vec<(f64, f64)> = (0..5)
            .map(|i| {
                let angle = (i as f64 * 144.0 - 90.0).to_radians();
                (50.0 + 45.0 * angle.cos(), 50.0 + 45.0 * angle.sin())
            })
            .collect();
        let pentagram = render(&polygon(&star, 0.0));
        assert_eq!(pentagram.get_pixel(50, 50)[0], 255, "centre");
        assert_eq!(pentagram.get_pixel(50, 12)[0], 255, "top tip");
        assert_eq!(pentagram.get_pixel(15, 15)[0], 0, "between tips");
        // A bow tie: the two lobes wind in opposite directions and both fill.
        let bow_tie = render(&polygon(
            &[(10.0, 10.0), (90.0, 90.0), (90.0, 10.0), (10.0, 90.0)],
            0.0,
        ));
        assert_eq!(bow_tie.get_pixel(80, 50)[0], 255);
        assert_eq!(bow_tie.get_pixel(20, 50)[0], 255);
        assert_eq!(bow_tie.get_pixel(50, 20)[0], 0);
        assert_eq!(bow_tie.get_pixel(50, 80)[0], 0);
    }

    #[test]
    fn feather_softens_the_edge_like_a_pen_path_with_the_same_corners() {
        let square = [(20.0, 20.0), (80.0, 20.0), (80.0, 80.0), (20.0, 80.0)];
        let hard = render(&polygon(&square, 0.0));
        assert_eq!(hard.get_pixel(21, 50)[0], 255);
        assert_eq!(hard.get_pixel(18, 50)[0], 0);

        // Feather 0.2 of sqrt(area) = 12 px, centred on the outline at x = 20.
        let soft = render(&polygon(&square, 0.2));
        let row: Vec<u8> = (10..=32).map(|x| soft.get_pixel(x, 50)[0]).collect();
        assert!(row.windows(2).all(|pair| pair[0] <= pair[1]), "{row:?}");
        assert_eq!(soft.get_pixel(12, 50)[0], 0);
        assert!((100..=155).contains(&soft.get_pixel(20, 50)[0]));
        assert_eq!(soft.get_pixel(28, 50)[0], 255);
        assert_eq!(soft.get_pixel(50, 50)[0], 255);

        let pen_points: Vec<Value> = square
            .iter()
            .map(|(x, y)| json!({"x":x,"y":y,"inX":0,"inY":0,"outX":0,"outY":0}))
            .collect();
        let pen = generate_pen_bitmap(
            &json!({"points":pen_points,"closed":true,"feather":0.2}),
            100,
            100,
            1.0,
            (0.0, 0.0),
        );
        assert_eq!(soft.as_raw(), pen.as_raw());
    }

    #[test]
    fn preview_scale_and_crop_place_the_outline_in_image_pixels() {
        let params = polygon(&[(110.0, 60.0), (190.0, 60.0), (150.0, 140.0)], 0.0);
        // Crop starting at (100, 50), rendered at half size.
        let cropped = generate_polygon_bitmap(&params, 60, 60, 0.5, (50.0, 25.0));
        assert_eq!(cropped.get_pixel(25, 10)[0], 255);
        assert_eq!(cropped.get_pixel(5, 40)[0], 0);
        assert_eq!(cropped.get_pixel(45, 40)[0], 0);
    }

    #[test]
    fn unfinished_or_degenerate_outlines_render_nothing() {
        let triangle = [(10.0, 10.0), (90.0, 10.0), (50.0, 90.0)];
        let mut drawing = polygon(&triangle, 0.0);
        drawing["isInitialDraw"] = json!(true);
        for params in [
            drawing,
            polygon(&triangle[..2], 0.0),
            json!({}),
            json!({"points":"not a list"}),
        ] {
            assert!(render(&params).as_raw().iter().all(|value| *value == 0));
        }
        let mut closed = polygon(&triangle, 0.0);
        closed["isInitialDraw"] = json!(false);
        assert_eq!(render(&closed).get_pixel(50, 30)[0], 255);
    }
}

#[cfg(test)]
mod pen_raster_reference_tests {
    use super::*;
    use std::time::Instant;

    fn reference_row_distances(
        edges: &[Edge],
        py: f32,
        xs: impl Iterator<Item = f32>,
        reach: f32,
        mut emit: impl FnMut(f32),
    ) {
        let mut crossings: Vec<(f32, i32)> =
            edges.iter().filter_map(|edge| edge.crossing(py)).collect();
        crossings.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut near: Vec<(f32, f32, &Edge)> = edges
            .iter()
            .filter(|edge| edge.y_range.0 - reach <= py && edge.y_range.1 + reach >= py)
            .map(|edge| (edge.x_range.0 - reach, edge.x_range.1 + reach, edge))
            .collect();
        near.sort_by(|a, b| a.0.total_cmp(&b.0));

        let (mut winding, mut crossed, mut entered) = (0, 0, 0);
        let mut live: Vec<(f32, f32, &Edge)> = Vec::new();
        for px in xs {
            while crossed < crossings.len() && crossings[crossed].0 < px {
                winding += crossings[crossed].1;
                crossed += 1;
            }
            while entered < near.len() && near[entered].0 <= px {
                live.push(near[entered]);
                entered += 1;
            }
            live.retain(|entry| entry.1 >= px);
            let nearest = live
                .iter()
                .map(|entry| entry.2.distance_sq(px, py))
                .fold(reach * reach, f32::min)
                .sqrt();
            emit(if winding != 0 { -nearest } else { nearest });
        }
    }

    fn render_pen_reference(
        params: &PenMaskParameters,
        width: u32,
        height: u32,
        scale: f32,
        crop_offset: (f32, f32),
    ) -> GrayImage {
        let mut mask = GrayImage::new(width, height);
        if !params.closed || params.points.len() < 2 {
            return mask;
        }

        let polygon = flatten_pen(&params.points, scale, crop_offset);
        let edges: Vec<Edge> = polygon
            .iter()
            .zip(polygon.iter().cycle().skip(1))
            .map(|(from, to)| Edge::new(*from, *to))
            .collect();
        let area = edges
            .iter()
            .map(|edge| edge.x0 * (edge.y0 + edge.dy) - (edge.x0 + edge.dx) * edge.y0)
            .sum::<f32>()
            .abs()
            / 2.0;
        let feather = params.feather.clamp(0.0, 1.0) * area.sqrt();
        let step = feather / FEATHER_GRID_STEPS;
        let reach = if step > 1.0 {
            feather / 2.0 + 2.0 * step
        } else {
            feather.max(1.0) / 2.0 + 0.5
        };
        let extent = |axis: fn(&(f32, f32)) -> f32| {
            polygon
                .iter()
                .map(axis)
                .fold((f32::INFINITY, f32::NEG_INFINITY), |(low, high), value| {
                    (low.min(value), high.max(value))
                })
        };
        let ((min_x, max_x), (min_y, max_y)) = (extent(|point| point.0), extent(|point| point.1));
        let Some(bounds) = shape_bounds(
            (min_x - reach, min_y - reach, max_x + reach, max_y + reach),
            width,
            height,
        ) else {
            return mask;
        };

        if step <= 1.0 {
            fill_within(&mut mask, bounds, |py, x0, span| {
                let mut values = span.iter_mut();
                let centers = (x0..x0 + values.len()).map(|x| x as f32 + 0.5);
                reference_row_distances(&edges, py, centers, reach, |distance| {
                    if let Some(value) = values.next() {
                        *value = coverage_byte(edge_coverage(distance, feather));
                    }
                });
            });
            return mask;
        }

        let (x0, y0, x1, y1) = bounds;
        let origin = (x0 as f32 + 0.5, y0 as f32 + 0.5);
        let columns = ((x1 - x0) as f32 / step).ceil() as usize + 2;
        let rows = ((y1 - y0) as f32 / step).ceil() as usize + 2;
        let grid: Vec<Vec<f32>> = (0..rows)
            .into_par_iter()
            .map(|row| {
                let mut line = Vec::with_capacity(columns);
                let nodes = (0..columns).map(|column| origin.0 + column as f32 * step);
                reference_row_distances(
                    &edges,
                    origin.1 + row as f32 * step,
                    nodes,
                    reach,
                    |distance| line.push(distance),
                );
                line
            })
            .collect();
        fill_within(&mut mask, bounds, |py, _, span| {
            let fy = (py - origin.1) / step;
            let (row, ty) = (fy as usize, fy.fract());
            let (above, below) = (&grid[row], &grid[row + 1]);
            for (offset, value) in span.iter_mut().enumerate() {
                let fx = offset as f32 / step;
                let (column, tx) = (fx as usize, fx.fract());
                let top = above[column] + (above[column + 1] - above[column]) * tx;
                let bottom = below[column] + (below[column + 1] - below[column]) * tx;
                *value = coverage_byte(edge_coverage(top + (bottom - top) * ty, feather));
            }
        });

        mask
    }

    fn assert_identical(
        params: &PenMaskParameters,
        width: u32,
        height: u32,
        scale: f32,
        crop: (f32, f32),
        case: &str,
    ) {
        let expected = render_pen_reference(params, width, height, scale, crop);
        let actual = render_pen(params, width, height, scale, crop);
        assert_eq!(actual.as_raw(), expected.as_raw(), "{case}");
        if params.closed
            && params.points.len() != 2
            && params.points.iter().all(|point| {
                point.x.is_finite()
                    && point.y.is_finite()
                    && point.in_x == 0.0
                    && point.in_y == 0.0
                    && point.out_x == 0.0
                    && point.out_y == 0.0
            })
        {
            let value = serde_json::json!({
                "points": params.points.iter().map(|point| {
                    serde_json::json!({"x": point.x, "y": point.y})
                }).collect::<Vec<_>>(),
                "feather": params.feather,
            });
            let polygon = generate_polygon_bitmap(&value, width, height, scale, crop);
            assert_eq!(polygon.as_raw(), expected.as_raw(), "polygon {case}");
        }
    }

    fn pen(points: &[(f64, f64)], feather: f32) -> PenMaskParameters {
        PenMaskParameters {
            points: points
                .iter()
                .map(|&(x, y)| PenPoint {
                    x,
                    y,
                    ..PenPoint::default()
                })
                .collect(),
            closed: true,
            feather,
        }
    }

    #[test]
    fn adversarial_polygons_match_the_original_byte_for_byte() {
        let concave = [
            (8.0, 8.0),
            (88.0, 8.0),
            (88.0, 88.0),
            (55.0, 88.0),
            (55.0, 35.0),
            (40.0, 35.0),
            (40.0, 88.0),
            (8.0, 88.0),
        ];
        let bow_tie = [(5.0, 5.0), (91.0, 83.0), (91.0, 5.0), (5.0, 83.0)];
        let star: Vec<(f64, f64)> = (0..20)
            .map(|index| {
                let angle = index as f64 * std::f64::consts::PI / 10.0;
                let radius = if index % 2 == 0 { 45.0 } else { 9.0 };
                (48.0 + radius * angle.cos(), 44.0 + radius * angle.sin())
            })
            .collect();
        let zigzag: Vec<(f64, f64)> = (0..30)
            .map(|index| {
                (
                    if index % 2 == 0 { -20.0 } else { 110.0 },
                    (index * 17 % 30) as f64 * 3.0 - 10.0,
                )
            })
            .collect();
        let collinear = [(0.0, 20.0), (20.0, 20.0), (20.0, 20.0), (80.0, 20.0)];
        let duplicates = [
            (10.0, 10.0),
            (10.0, 10.0),
            (90.0, 10.0),
            (90.0, 10.0),
            (50.0, 90.0),
        ];
        let outside = [(-1e6, -1e6), (1e6, -1e6), (1e6, 1e6), (-1e6, 1e6)];
        let huge = [(-1e300, 0.0), (1e300, 0.0), (0.0, 1e300)];
        let not_a_number = [(f64::NAN, 3.0), (80.0, 10.0), (50.0, 80.0), (10.0, 60.0)];
        let infinite = [
            (f64::NEG_INFINITY, 3.0),
            (80.0, f64::INFINITY),
            (50.0, 80.0),
        ];
        let shapes: Vec<(&str, Vec<(f64, f64)>)> = vec![
            ("concave", concave.to_vec()),
            ("self-intersecting", bow_tie.to_vec()),
            ("star", star),
            ("zigzag", zigzag),
            ("collinear", collinear.to_vec()),
            ("duplicates", duplicates.to_vec()),
            ("outside", outside.to_vec()),
            ("huge", huge.to_vec()),
            ("nan", not_a_number.to_vec()),
            ("infinite", infinite.to_vec()),
            ("empty", Vec::new()),
            ("single", vec![(1.0, 1.0)]),
        ];
        let feathers = [-1.0, 0.0, 1e-30, 1e-6, 0.02, 0.2, 1.0, 2.0, 1e30];
        let placements = [
            (1.0, (0.0, 0.0)),
            (0.5, (50.0, 25.0)),
            (1.75, (-13.25, 7.5)),
            (0.03125, (100.0, -50.0)),
        ];
        for (name, points) in shapes {
            for feather in feathers {
                for (scale, crop) in placements {
                    let case = format!("{name}, feather {feather}, scale {scale}, crop {crop:?}");
                    assert_identical(&pen(&points, feather), 96, 88, scale, crop, &case);
                }
            }
        }

        let mut open = pen(&concave, 0.2);
        open.closed = false;
        assert_identical(&open, 96, 88, 1.0, (0.0, 0.0), "open pen");
    }

    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn unit(&mut self) -> f64 {
            (self.next() >> 11) as f64 / ((1u64 << 53) as f64)
        }

        fn range(&mut self, low: f64, high: f64) -> f64 {
            low + (high - low) * self.unit()
        }
    }

    #[test]
    fn random_pen_paths_and_polygons_match_the_original_byte_for_byte() {
        let mut rng = Rng(0x7261_7374_6572_6973);
        let feathers = [0.0, 1e-20, 0.0001, 0.02, 0.2, 0.99, 1.0];
        for case in 0..120 {
            let width = 17 + (case * 7 % 83) as u32;
            let height = 13 + (case * 11 % 67) as u32;
            let count = 2 + case % 31;
            let points: Vec<PenPoint> = (0..count)
                .map(|index| {
                    let outside = case % 4 == 0;
                    let range = if outside { 3.0 } else { 1.0 };
                    let offset = if outside { -1.0 } else { 0.0 };
                    let handles = case % 3 != 0;
                    PenPoint {
                        x: rng.range(offset, range) * width as f64,
                        y: rng.range(offset, range) * height as f64,
                        in_x: if handles && index % 2 == 0 {
                            rng.range(-30.0, 30.0)
                        } else {
                            0.0
                        },
                        in_y: if handles { rng.range(-30.0, 30.0) } else { 0.0 },
                        out_x: if handles { rng.range(-30.0, 30.0) } else { 0.0 },
                        out_y: if handles && index % 2 == 1 {
                            rng.range(-30.0, 30.0)
                        } else {
                            0.0
                        },
                    }
                })
                .collect();
            let params = PenMaskParameters {
                points,
                closed: true,
                feather: feathers[case % feathers.len()],
            };
            let scale = [0.125, 0.5, 1.0, 1.3333334, 4.0][case % 5];
            let crop = [(0.0, 0.0), (13.25, -7.5), (-20.0, 30.0), (100.0, 100.0)][case % 4];
            assert_identical(
                &params,
                width,
                height,
                scale,
                crop,
                &format!("random case {case}"),
            );
        }
    }

    fn benchmark_shape(name: &str, count: usize) -> Vec<(f64, f64)> {
        match name {
            "circle" => (0..count)
                .map(|index| {
                    let angle = index as f64 * std::f64::consts::TAU / count as f64;
                    (4752.0 + 2400.0 * angle.cos(), 3168.0 + 2400.0 * angle.sin())
                })
                .collect(),
            "star" => (0..count)
                .map(|index| {
                    let angle = index as f64 * std::f64::consts::TAU / count as f64;
                    let radius = if index % 2 == 0 { 9000.0 } else { 300.0 };
                    (4752.0 + radius * angle.cos(), 3168.0 + radius * angle.sin())
                })
                .collect(),
            "zigzag" => (0..count)
                .map(|index| {
                    (
                        if index % 2 == 0 { -100.0 } else { 9604.0 },
                        ((index * 37) % count) as f64 * 6336.0 / count as f64,
                    )
                })
                .collect(),
            _ => unreachable!(),
        }
    }

    /// A hand-drawn-looking standing figure: 34 anchors, smooth handles, small jitter.
    fn silhouette(width: f64, height: f64, handles: bool) -> Vec<PenPoint> {
        const RIGHT: [(f64, f64); 18] = [
            (0.50, 0.00),
            (0.58, 0.03),
            (0.60, 0.09),
            (0.57, 0.15),
            (0.55, 0.19),
            (0.72, 0.23),
            (0.80, 0.30),
            (0.86, 0.52),
            (0.82, 0.54),
            (0.76, 0.38),
            (0.72, 0.40),
            (0.72, 0.60),
            (0.68, 0.62),
            (0.66, 0.80),
            (0.68, 0.98),
            (0.56, 0.98),
            (0.53, 0.70),
            (0.50, 0.66),
        ];
        let mut unit: Vec<(f64, f64)> = RIGHT.to_vec();
        unit.extend(
            RIGHT[1..RIGHT.len() - 1]
                .iter()
                .rev()
                .map(|&(x, y)| (1.0 - x, y)),
        );
        let mut rng = Rng(0x5eed_f00d_cafe_1234);
        let points: Vec<(f64, f64)> = unit
            .iter()
            .map(|&(x, y)| {
                (
                    4752.0 + (x - 0.5 + rng.range(-0.005, 0.005)) * width,
                    3168.0 + (y - 0.5 + rng.range(-0.005, 0.005)) * height,
                )
            })
            .collect();
        (0..points.len())
            .map(|index| {
                let (x, y) = points[index];
                let (px, py) = points[(index + points.len() - 1) % points.len()];
                let (nx, ny) = points[(index + 1) % points.len()];
                let (hx, hy) = if handles {
                    ((nx - px) / 6.0, (ny - py) / 6.0)
                } else {
                    (0.0, 0.0)
                };
                PenPoint {
                    x,
                    y,
                    in_x: -hx,
                    in_y: -hy,
                    out_x: hx,
                    out_y: hy,
                }
            })
            .collect()
    }

    fn circle(count: usize, radius: f64) -> Vec<(f64, f64)> {
        (0..count)
            .map(|index| {
                let angle = index as f64 * std::f64::consts::TAU / count as f64;
                (4752.0 + radius * angle.cos(), 3168.0 + radius * angle.sin())
            })
            .collect()
    }

    fn bench_params(name: &str, feather: f32) -> PenMaskParameters {
        match name {
            "circle r2400" => pen(&benchmark_shape("circle", 1000), feather),
            "circle r300" => pen(&circle(1000, 300.0), feather),
            "star" => pen(&benchmark_shape("star", 1000), feather),
            "zigzag" => pen(&benchmark_shape("zigzag", 1000), feather),
            "figure, polygon" => PenMaskParameters {
                points: silhouette(2500.0, 5000.0, false),
                closed: true,
                feather,
            },
            "figure, curved pen" => PenMaskParameters {
                points: silhouette(2500.0, 5000.0, true),
                closed: true,
                feather,
            },
            "small figure, curved pen" => PenMaskParameters {
                points: silhouette(500.0, 1000.0, true),
                closed: true,
                feather,
            },
            _ => unreachable!(),
        }
    }

    /// Which branch of `render_pen` the parameters take: the scanline path (feather up to
    /// 16 px) or the coarse feather grid (which this PR leaves untouched).
    fn raster_path(params: &PenMaskParameters, scale: f32) -> &'static str {
        let polygon = flatten_pen(&params.points, scale, (0.0, 0.0));
        let area = polygon
            .iter()
            .zip(polygon.iter().cycle().skip(1))
            .map(|(a, b)| a.0 * b.1 - b.0 * a.1)
            .sum::<f32>()
            .abs()
            / 2.0;
        let feather = params.feather.clamp(0.0, 1.0) * area.sqrt();
        if feather / FEATHER_GRID_STEPS > 1.0 {
            "grid"
        } else {
            "scanline"
        }
    }

    fn median(mut values: Vec<f64>) -> f64 {
        values.sort_by(f64::total_cmp);
        values[values.len() / 2]
    }

    #[test]
    #[ignore]
    fn benchmark_pen_raster_against_original() {
        println!("| size | shape | feather | path | original | optimized | speedup |");
        println!("| --- | --- | ---: | --- | ---: | ---: | ---: |");
        for (label, width, height) in [("60 MP", 9504, 6336), ("2560 px", 2560, 1707)] {
            let scale = width as f32 / 9504.0;
            for name in [
                "circle r2400",
                "circle r300",
                "star",
                "zigzag",
                "figure, polygon",
                "figure, curved pen",
                "small figure, curved pen",
            ] {
                for feather in [0.0, 0.02, 0.2, 1.0] {
                    let params = bench_params(name, feather);
                    let expected = render_pen_reference(&params, width, height, scale, (0.0, 0.0));
                    let actual = render_pen(&params, width, height, scale, (0.0, 0.0));
                    assert_eq!(actual.as_raw(), expected.as_raw());
                    drop((expected, actual));
                    // One run of each decides how many interleaved repeats are affordable.
                    let mut old = Vec::new();
                    let mut new = Vec::new();
                    let mut runs = 0;
                    while runs < 3 || (runs < 9 && old[0] + new[0] < 600.0) {
                        let start = Instant::now();
                        std::hint::black_box(render_pen_reference(
                            &params,
                            width,
                            height,
                            scale,
                            (0.0, 0.0),
                        ));
                        old.push(start.elapsed().as_secs_f64() * 1000.0);
                        let start = Instant::now();
                        std::hint::black_box(render_pen(&params, width, height, scale, (0.0, 0.0)));
                        new.push(start.elapsed().as_secs_f64() * 1000.0);
                        runs += 1;
                    }
                    let (old_ms, new_ms) = (median(old), median(new));
                    println!(
                        "| {label} | {name} | {feather} | {} | {old_ms:.1} ms | {new_ms:.1} ms | {:.2}x |",
                        raster_path(&params, scale),
                        old_ms / new_ms
                    );
                }
            }
        }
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
