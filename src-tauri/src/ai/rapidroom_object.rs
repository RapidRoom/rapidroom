//! Object masks that can be corrected with strokes.
//!
//! The first pass finds the object in the whole photo, the second looks at a square around it,
//! where a small object fills the model's 1024 pixels. A stroke that adds or removes starts from
//! the mask that is stored with the edit, so it works after a restart, on a mask made by an older
//! version and while the encoder result of the square is still at hand without running it again.
//!
//! Candidate choice, dropping loose bits and filling holes follow CalibRaw 1.6.1
//! (`models/object/{prompts,candidates,cleanup}.rs`, GPL-3.0-or-later), rewritten for SAM ViT-B.

use std::sync::{Arc, Mutex, MutexGuard};

use anyhow::{Result, anyhow, ensure};
use image::imageops::{self, FilterType};
use image::{DynamicImage, GenericImageView, GrayImage};
use ndarray::Array;
use ort::value::{Tensor, TensorRef};
use serde::{Deserialize, Serialize};

use crate::ai::commands::cached_image_embeddings;
use crate::ai::guided_filter::{edt_2d, fast_color_guided_filter};
use crate::ai::models::{AiModels, AiState};
use crate::ai::processing::{ImageEmbeddings, generate_image_embeddings};

const MODEL_SIDE: f64 = 1024.0;
const PRIOR_SIDE: usize = 256;
/// How sure the model may be of the mask it is given: `±PRIOR_LOGIT`.
const PRIOR_LOGIT: f32 = 10.0;
/// Points along a stroke that selects, and along one that corrects.
const SELECT_POINTS: usize = 8;
const CORRECT_POINTS: usize = 4;
/// Earlier strokes that a correction reminds the model of.
pub const EARLIER_STROKES: usize = 6;
const ZOOM_MARGINS: [f64; 2] = [1.4, 2.2];
const MIN_REGION: f64 = 256.0;
/// A square that is nearly the whole photo shows the model nothing new.
const ZOOM_WORTHWHILE: f64 = 0.9;
const EDGE_RADIUS: f64 = 0.0075;
const EDGE_EPS: f32 = 0.0003;
const INSIDE: u8 = 128;
/// A removal that leaves less than one part in this many has gone wrong.
const MIN_LEFT: usize = 10;

pub type Point = (f64, f64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StrokeTool {
    Brush,
    Eraser,
}

/// A stroke in the pixels of the uncropped photo, stored like the lines of a brush mask.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Stroke {
    pub tool: StrokeTool,
    pub brush_size: f64,
    pub points: Vec<StrokePoint>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct StrokePoint {
    pub x: f64,
    pub y: f64,
}

/// What the photographer asks for, in the pixels of the image the model sees.
#[derive(Clone, Debug, Default)]
pub struct Prompt {
    pub inside: Vec<Point>,
    pub outside: Vec<Point>,
    pub bounds: Option<(Point, Point)>,
}

impl Prompt {
    /// A drag is a box, a click is a point.
    pub fn from_drag(start: Point, end: Point) -> Self {
        if (start.0 - end.0).abs() < 1e-6 && (start.1 - end.1).abs() < 1e-6 {
            return Self {
                inside: vec![start],
                ..Self::default()
            };
        }
        Self {
            bounds: Some((
                (start.0.min(end.0), start.1.min(end.1)),
                (start.0.max(end.0), start.1.max(end.1)),
            )),
            ..Self::default()
        }
    }

    pub fn from_stroke(stroke: &Stroke, count: usize) -> Self {
        let points = spread_points(&stroke.path(), count);
        match stroke.tool {
            StrokeTool::Brush => Self {
                inside: points,
                ..Self::default()
            },
            StrokeTool::Eraser => Self {
                outside: points,
                ..Self::default()
            },
        }
    }

    /// The new stroke with what is known already: the strokes before it and a few points well
    /// inside the object. Told only what is *not* wanted, the model loses the whole object.
    fn correction(stroke: &Stroke, earlier: &[Stroke], known: Vec<Point>) -> Self {
        let mut prompt = Self::from_stroke(stroke, CORRECT_POINTS);
        let path = spread_points(&stroke.path(), 32);
        let is_repainted = |p: &Point| {
            path.iter()
                .any(|q| (p.0 - q.0).hypot(p.1 - q.1) < 2.0 * stroke.radius())
        };
        for before in earlier.iter().rev().take(EARLIER_STROKES) {
            let before = Self::from_stroke(before, CORRECT_POINTS);
            prompt.inside.extend(before.inside);
            prompt.outside.extend(before.outside);
        }
        prompt.inside.extend(known);
        let count = CORRECT_POINTS.min(match stroke.tool {
            StrokeTool::Brush => prompt.inside.len(),
            StrokeTool::Eraser => prompt.outside.len(),
        });
        let (inside, outside) = match stroke.tool {
            StrokeTool::Brush => (count, 0),
            StrokeTool::Eraser => (0, count),
        };
        // The new stroke is the last word where it goes over an older one.
        for (points, own) in [(&mut prompt.inside, inside), (&mut prompt.outside, outside)] {
            let mut index = 0;
            points.retain(|p| {
                index += 1;
                index <= own || !is_repainted(p)
            });
        }
        prompt
    }

    /// Drops points of earlier strokes that the mask no longer shows: painted over since, or from a
    /// selection before this one. The first `own` points are the new stroke's.
    fn keep_shown(&mut self, own: usize, is_added: bool, shown: impl Fn(Point) -> Option<bool>) {
        for (points, is_inside) in [(&mut self.inside, true), (&mut self.outside, false)] {
            let own = if is_inside == is_added { own } else { 0 };
            let mut index = 0;
            points.retain(|p| {
                index += 1;
                index <= own || shown(*p) == Some(is_inside)
            });
        }
    }

    fn labelled(&self) -> impl Iterator<Item = (Point, f32)> + '_ {
        let corners = self
            .bounds
            .into_iter()
            .flat_map(|(low, high)| [(low, 2.0), (high, 3.0)]);
        self.inside
            .iter()
            .map(|p| (*p, 1.0))
            .chain(self.outside.iter().map(|p| (*p, 0.0)))
            .chain(corners)
    }
}

impl Stroke {
    fn path(&self) -> Vec<Point> {
        self.points.iter().map(|p| (p.x, p.y)).collect()
    }

    /// As it is stored: every History step repeats the strokes, and a later correction takes only
    /// `CORRECT_POINTS` of each.
    pub fn thinned(&self) -> Self {
        const STORED: usize = 2 * CORRECT_POINTS;
        let last = self.points.len().saturating_sub(1);
        let step = |i: usize| i * last / (STORED - 1);
        let tenth = |v: f64| (v * 10.0).round() / 10.0;
        let mut picked: Vec<usize> = (0..STORED).map(step).collect();
        picked.dedup();
        Self {
            tool: self.tool,
            brush_size: tenth(self.brush_size),
            points: picked
                .iter()
                .filter_map(|i| self.points.get(*i))
                .map(|p| StrokePoint {
                    x: tenth(p.x),
                    y: tenth(p.y),
                })
                .collect(),
        }
    }

    fn radius(&self) -> f64 {
        (self.brush_size * 0.5).max(1.0)
    }
}

/// Points along the stroke, evenly far apart, its middle first.
fn spread_points(path: &[Point], count: usize) -> Vec<Point> {
    let mut along = vec![0.0];
    for pair in path.windows(2) {
        let step = (pair[1].0 - pair[0].0).hypot(pair[1].1 - pair[0].1);
        along.push(along[along.len() - 1] + step);
    }
    let (Some(first), Some(length)) = (path.first(), along.last().copied()) else {
        return Vec::new();
    };
    if length < 1.0 {
        return vec![*first];
    }
    let at = |distance: f64| {
        let next = along
            .partition_point(|d| *d < distance)
            .clamp(1, path.len() - 1);
        let span = (along[next] - along[next - 1]).max(1e-9);
        let t = ((distance - along[next - 1]) / span).clamp(0.0, 1.0);
        let (a, b) = (path[next - 1], path[next]);
        (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t)
    };
    let mut points: Vec<Point> = (0..count)
        .map(|i| at(length * (i as f64 + 0.5) / count as f64))
        .collect();
    points.swap(0, count / 2);
    points
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Region {
    fn whole((width, height): (u32, u32)) -> Self {
        Self {
            x: 0,
            y: 0,
            width,
            height,
        }
    }

    /// A square around `low..high`, `margin` times as large, moved to stay in the photo.
    fn around((low, high): (Point, Point), margin: f64, size: (u32, u32)) -> Self {
        let side = (high.0 - low.0).max(high.1 - low.1).max(MIN_REGION) * margin;
        let place = |low: f64, high: f64, extent: u32| {
            let length = side.min(extent as f64);
            let start = ((low + high - length) * 0.5).clamp(0.0, extent as f64 - length);
            let start = start.floor() as u32;
            (start, (length.ceil() as u32).min(extent - start))
        };
        let (x, width) = place(low.0, high.0, size.0);
        let (y, height) = place(low.1, high.1, size.1);
        Self {
            x,
            y,
            width,
            height,
        }
    }

    fn contains(&self, (low, high): (Point, Point)) -> bool {
        low.0 >= self.x as f64
            && low.1 >= self.y as f64
            && high.0 <= (self.x + self.width) as f64
            && high.1 <= (self.y + self.height) as f64
    }

    fn long_side(&self) -> f64 {
        self.width.max(self.height) as f64
    }

    fn fraction_of(&self, size: (u32, u32)) -> f64 {
        (self.width as f64 / size.0 as f64).min(self.height as f64 / size.1 as f64)
    }

    /// The size of this region when its long side fills `side`.
    fn fitted(&self, side: f64) -> (usize, usize) {
        let scale = side / self.long_side();
        let fit = |length: u32| ((length as f64 * scale).round() as usize).clamp(1, side as usize);
        (fit(self.width), fit(self.height))
    }

    /// Where a point of the photo is in a raster of this region.
    fn locate(&self, point: Point, (width, height): (usize, usize)) -> (usize, usize) {
        let place = |p: f64, start: u32, length: u32, count: usize| {
            let p = (p - start as f64) / length as f64 * count as f64;
            (p.max(0.0) as usize).min(count - 1)
        };
        (
            place(point.0, self.x, self.width, width),
            place(point.1, self.y, self.height, height),
        )
    }

    fn crop(&self, image: &DynamicImage) -> DynamicImage {
        image.crop_imm(self.x, self.y, self.width, self.height)
    }
}

/// One of the masks the decoder proposes, as logits over the region it looked at.
#[derive(Clone, Debug)]
pub struct Candidate {
    pub width: usize,
    pub height: usize,
    pub logits: Vec<f32>,
    /// The overlap with the object that the model expects.
    pub score: f32,
}

pub trait ObjectModel {
    type Features;
    /// A region that is encoded already and shows `bounds` at a useful size.
    fn known_region(&self, bounds: (Point, Point)) -> Option<Region>;
    fn encode(&self, image: &DynamicImage, region: Region) -> Result<Self::Features>;
    fn decode(
        &self,
        features: &Self::Features,
        region: Region,
        prompt: &Prompt,
        prior: Option<&[f32]>,
    ) -> Result<Vec<Candidate>>;
}

struct Found {
    region: Region,
    mask: GrayImage,
    /// The object goes on past an edge of the region that is not an edge of the photo.
    is_cut: bool,
}

fn look<M: ObjectModel>(
    model: &M,
    image: &DynamicImage,
    region: Region,
    prompt: &Prompt,
    first: Option<&GrayImage>,
) -> Result<Found> {
    let features = model.encode(image, region)?;
    let candidates = model.decode(&features, region, prompt, None)?;
    let first = first.map(|mask| seen_in(mask, image.dimensions(), region));
    let best = best_candidate(&candidates, region, prompt, first.as_deref())
        .ok_or_else(|| anyhow!("The object model returned no mask"))?;
    let seeds: Vec<_> = prompt
        .inside
        .iter()
        .map(|p| region.locate(*p, (best.width, best.height)))
        .collect();
    let mask = without_loose_bits(&probability(best)?, &seeds);
    let is_cut = touches_inner_edge(&mask, region, image.dimensions());
    Ok(Found {
        region,
        mask,
        is_cut,
    })
}

fn probability(candidate: &Candidate) -> Result<GrayImage> {
    let data = candidate
        .logits
        .iter()
        .map(|v| (255.0 / (1.0 + (-v).exp())).round() as u8)
        .collect();
    GrayImage::from_raw(candidate.width as u32, candidate.height as u32, data)
        .ok_or_else(|| anyhow!("The object mask has the wrong size"))
}

/// The model's own estimate decides between its proposals, corrected by how well each one keeps to
/// the points and by how much of the picture's edge it covers, which is what a background does.
/// Up close the object can also be a part of itself; what the first look found in the whole photo
/// (`first`, as large as the candidates) decides between proposals that are about as good.
fn best_candidate<'a>(
    candidates: &'a [Candidate],
    region: Region,
    prompt: &Prompt,
    first: Option<&[bool]>,
) -> Option<&'a Candidate> {
    let value = |candidate: &Candidate| {
        let at = |p: &Point| {
            let (x, y) = region.locate(*p, (candidate.width, candidate.height));
            1.0 / (1.0 + (-candidate.logits[y * candidate.width + x]).exp())
        };
        let inside: f32 = prompt.inside.iter().map(|p| 0.14 * at(p)).sum();
        let outside: f32 = prompt.outside.iter().map(|p| 0.16 * (1.0 - at(p))).sum();
        let (w, h) = (candidate.width, candidate.height);
        let covered = (0..w)
            .flat_map(|x| [x, (h - 1) * w + x])
            .chain((0..h).flat_map(|y| [y * w, y * w + w - 1]))
            .filter(|i| candidate.logits[*i] > 0.0)
            .count();
        let agreement = first.map_or(0.0, |first| {
            let (mut both, mut either) = (0u32, 0u32);
            for (v, was) in candidate.logits.iter().zip(first) {
                both += (*v > 0.0 && *was) as u32;
                either += (*v > 0.0 || *was) as u32;
            }
            both as f32 / either.max(1) as f32
        });
        candidate.score + inside + outside + 0.1 * agreement
            - 0.2 * covered as f32 / (2 * (w + h)) as f32
    };
    candidates
        .iter()
        .max_by(|a, b| value(a).total_cmp(&value(b)))
}

/// The part of a mask of the whole photo (`size`) that is in `region`, as large as its candidates.
fn seen_in(mask: &GrayImage, size: (u32, u32), region: Region) -> Vec<bool> {
    let (width, height) = region.fitted(MODEL_SIDE);
    let whole = Region::whole(size);
    let raster = (mask.width() as usize, mask.height() as usize);
    let mut inside = Vec::with_capacity(width * height);
    for y in 0..height {
        for x in 0..width {
            let point = (
                region.x as f64 + (x as f64 + 0.5) / width as f64 * region.width as f64,
                region.y as f64 + (y as f64 + 0.5) / height as f64 * region.height as f64,
            );
            let (x, y) = whole.locate(point, raster);
            inside.push(mask.as_raw()[y * raster.0 + x] >= INSIDE);
        }
    }
    inside
}

fn touches_inner_edge(mask: &GrayImage, region: Region, size: (u32, u32)) -> bool {
    let (w, h) = mask.dimensions();
    let share = |line: &mut dyn Iterator<Item = (u32, u32)>, length: u32| {
        line.filter(|(x, y)| mask.get_pixel(*x, *y)[0] >= INSIDE)
            .count() as f32
            / length as f32
    };
    let edges = [
        (region.x > 0, share(&mut (0..h).map(|y| (0, y)), h)),
        (region.y > 0, share(&mut (0..w).map(|x| (x, 0)), w)),
        (
            region.x + region.width < size.0,
            share(&mut (0..h).map(|y| (w - 1, y)), h),
        ),
        (
            region.y + region.height < size.1,
            share(&mut (0..w).map(|x| (x, h - 1)), w),
        ),
    ];
    edges
        .iter()
        .filter(|(is_inner, _)| *is_inner)
        .map(|(_, share)| share)
        .sum::<f32>()
        > 0.02
}

/// Connected areas of `true`: a label per pixel (0 for `false`) and the size of each area.
fn areas(inside: &[bool], width: usize, diagonal: bool) -> (Vec<u32>, Vec<usize>) {
    let height = inside.len() / width;
    let mut labels = vec![0u32; inside.len()];
    let mut sizes = vec![0usize];
    let mut open = Vec::new();
    for start in 0..inside.len() {
        if !inside[start] || labels[start] != 0 {
            continue;
        }
        let label = sizes.len() as u32;
        sizes.push(0);
        labels[start] = label;
        open.push(start);
        while let Some(i) = open.pop() {
            sizes[label as usize] += 1;
            let (x, y) = (i % width, i / width);
            for ny in y.saturating_sub(1)..=(y + 1).min(height - 1) {
                for nx in x.saturating_sub(1)..=(x + 1).min(width - 1) {
                    let n = ny * width + nx;
                    if (diagonal || nx == x || ny == y) && inside[n] && labels[n] == 0 {
                        labels[n] = label;
                        open.push(n);
                    }
                }
            }
        }
    }
    (labels, sizes)
}

/// Keeps the areas the points are in, or the largest one, and fills the pinholes in them.
fn without_loose_bits(mask: &GrayImage, seeds: &[(usize, usize)]) -> GrayImage {
    const REACH: usize = 12;
    const EDGE: usize = 4;
    let (w, h) = (mask.width() as usize, mask.height() as usize);
    let raw = mask.as_raw();
    let inside: Vec<bool> = raw.iter().map(|v| *v >= INSIDE).collect();
    let (labels, sizes) = areas(&inside, w, true);
    if sizes.len() < 2 {
        return mask.clone();
    }

    let mut keep = vec![false; sizes.len()];
    for (x, y) in seeds {
        let mut votes = vec![0usize; sizes.len()];
        for ny in y.saturating_sub(REACH)..=(y + REACH).min(h - 1) {
            for nx in x.saturating_sub(REACH)..=(x + REACH).min(w - 1) {
                votes[labels[ny * w + nx] as usize] += 1;
            }
        }
        votes[0] = 0;
        if let Some((label, _)) = votes.iter().enumerate().max_by_key(|(_, v)| **v)
            && votes[label] > 0
        {
            keep[label] = true;
        }
    }
    if !keep.contains(&true)
        && let Some((largest, _)) = sizes.iter().enumerate().skip(1).max_by_key(|(_, s)| **s)
    {
        keep[largest] = true;
    }

    let kept: Vec<bool> = labels
        .iter()
        .map(|l| *l != 0 && keep[*l as usize])
        .collect();
    let outside: Vec<bool> = kept.iter().map(|k| !k).collect();
    let (hole_labels, hole_sizes) = areas(&outside, w, false);
    let mut is_hole: Vec<bool> = hole_sizes
        .iter()
        .map(|size| *size <= (w * h / 512).clamp(32, 2048))
        .collect();
    for i in (0..w)
        .flat_map(|x| [x, (h - 1) * w + x])
        .chain((0..h).flat_map(|y| [y * w, y * w + w - 1]))
    {
        is_hole[hole_labels[i] as usize] = false;
    }
    is_hole[0] = false;

    // The soft edge of what is kept stays; everything farther out goes.
    let near = grown(&kept, w, EDGE);
    let data = (0..raw.len())
        .map(|i| {
            if is_hole[hole_labels[i] as usize] {
                255
            } else if kept[i] {
                raw[i]
            } else if near[i] {
                raw[i].min(INSIDE - 1)
            } else {
                0
            }
        })
        .collect();
    GrayImage::from_raw(w as u32, h as u32, data).expect("same size")
}

fn grown(mask: &[bool], width: usize, by: usize) -> Vec<bool> {
    let height = mask.len() / width;
    let mut rows = vec![false; mask.len()];
    for (i, _) in mask.iter().enumerate().filter(|(_, m)| **m) {
        let (x, y) = (i % width, i / width);
        rows[y * width + x.saturating_sub(by)..=y * width + (x + by).min(width - 1)].fill(true);
    }
    let mut out = rows.clone();
    for y in 0..height {
        for ny in y.saturating_sub(by)..=(y + by).min(height - 1) {
            for x in 0..width {
                out[y * width + x] |= rows[ny * width + x];
            }
        }
    }
    out
}

/// Snaps the mask to the photo's edges at the photo's own resolution, and hardens the haze.
fn snapped(image: &DynamicImage, found: &Found) -> GrayImage {
    let guide = found.region.crop(image).to_rgb8();
    let long_side = found.mask.width().max(found.mask.height()) as f64;
    let radius = (long_side * EDGE_RADIUS).round().max(2.0) as usize;
    let mut mask = fast_color_guided_filter(&guide, &found.mask, radius, EDGE_EPS);
    for p in mask.iter_mut() {
        *p = (((*p as f32 / 255.0 - 0.03) / 0.94).clamp(0.0, 1.0) * 255.0).round() as u8;
    }
    mask
}

/// The box around the mask, in photo pixels.
fn bounds_of(mask: &GrayImage) -> Option<(Point, Point)> {
    let (mut low, mut high) = ((u32::MAX, u32::MAX), (0, 0));
    let width = mask.width() as usize;
    for (y, row) in mask.as_raw().chunks_exact(width).enumerate() {
        let Some(first) = row.iter().position(|v| *v >= INSIDE) else {
            continue;
        };
        let last = row.iter().rposition(|v| *v >= INSIDE).unwrap_or(first);
        low = (low.0.min(first as u32), low.1.min(y as u32));
        high = (high.0.max(last as u32 + 1), y as u32 + 1);
    }
    (low.0 != u32::MAX).then_some(((low.0 as f64, low.1 as f64), (high.0 as f64, high.1 as f64)))
}

fn joined(a: Option<(Point, Point)>, b: (Point, Point)) -> (Point, Point) {
    a.map_or(b, |a| {
        (
            (a.0.0.min(b.0.0), a.0.1.min(b.0.1)),
            (a.1.0.max(b.1.0), a.1.1.max(b.1.1)),
        )
    })
}

/// The object at `prompt`, over the whole photo.
pub fn select<M: ObjectModel>(
    model: &M,
    image: &DynamicImage,
    prompt: &Prompt,
) -> Result<GrayImage> {
    let size = image.dimensions();
    ensure!(size.0 > 0 && size.1 > 0, "The photo is empty");
    let whole = Region::whole(size);
    let mut found = look(model, image, whole, prompt, None)?;

    if let Some((low, high)) = bounds_of(&found.mask) {
        let scale = (
            size.0 as f64 / found.mask.width() as f64,
            size.1 as f64 / found.mask.height() as f64,
        );
        let object = (
            (low.0 * scale.0, low.1 * scale.1),
            (high.0 * scale.0, high.1 * scale.1),
        );
        // The box of the first pass tells the model which of the things at the point was meant.
        let closer = Prompt {
            bounds: Some(prompt.bounds.unwrap_or(object)),
            ..prompt.clone()
        };
        let first = found.mask.clone();
        for margin in ZOOM_MARGINS {
            let region = Region::around(object, margin, size);
            if region.fraction_of(size) >= ZOOM_WORTHWHILE {
                break;
            }
            let detail = look(model, image, region, &closer, Some(&first))?;
            // Still cut off at the widest square: straight edges would be worse than the first look.
            if !detail.is_cut {
                if bounds_of(&detail.mask).is_some() {
                    found = detail;
                }
                break;
            }
        }
    }

    let mut mask = GrayImage::new(size.0, size.1);
    let detail = snapped(image, &found);
    imageops::replace(
        &mut mask,
        &detail,
        found.region.x as i64,
        found.region.y as i64,
    );
    Ok(mask)
}

/// Changes `mask` where `stroke` asks for it. Adding never takes anything away and removing never
/// adds, so a correction in one place cannot spoil another.
pub fn correct<M: ObjectModel>(
    model: &M,
    image: &DynamicImage,
    mask: &GrayImage,
    stroke: &Stroke,
    earlier: &[Stroke],
) -> Result<GrayImage> {
    let size = image.dimensions();
    ensure!(size == mask.dimensions(), "The mask is not of this photo");
    let is_added = stroke.tool == StrokeTool::Brush;
    let path = stroke.path();
    let Some((low, high)) = path.iter().fold(None, |all, p| Some(joined(all, (*p, *p)))) else {
        return Ok(mask.clone());
    };
    let Some(object) = bounds_of(mask) else {
        return if is_added {
            select(model, image, &Prompt::from_stroke(stroke, SELECT_POINTS))
        } else {
            Ok(mask.clone())
        };
    };
    let limit = |p: Point| (p.0.clamp(0.0, size.0 as f64), p.1.clamp(0.0, size.1 as f64));
    let reach = stroke.radius();
    let wanted = joined(
        Some(object),
        (
            limit((low.0 - reach, low.1 - reach)),
            limit((high.0 + reach, high.1 + reach)),
        ),
    );

    let mut region = model
        .known_region(wanted)
        .unwrap_or_else(|| Region::around(wanted, ZOOM_MARGINS[0], size));
    let mut found = look_again(model, image, region, mask, stroke, earlier)?;
    if is_added && found.is_cut {
        region = Region::around(wanted, ZOOM_MARGINS[1], size);
        found = look_again(model, image, region, mask, stroke, earlier)?;
    }
    let detail = snapped(image, &found);

    let mut out = mask.clone();
    for (x, y, new) in detail.enumerate_pixels() {
        let old = &mut out.get_pixel_mut(region.x + x, region.y + y)[0];
        *old = if is_added {
            (*old).max(new[0])
        } else {
            (*old).min(new[0])
        };
    }
    // On an even surface the model can take a part for the whole object. Nobody paints a stroke to
    // get an empty mask, so then only the stroke itself goes.
    let is_emptied = !is_added && inside_count(&out) < inside_count(mask) / MIN_LEFT;
    if is_emptied {
        out = mask.clone();
    }
    if is_emptied || !follows(&out, &path, is_added) {
        paint(&mut out, &path, reach, is_added);
    }
    Ok(out)
}

/// The part of the mask that the stroke is about, as the model sees it: elsewhere the result is
/// empty for a stroke that adds and full for one that removes.
fn look_again<M: ObjectModel>(
    model: &M,
    image: &DynamicImage,
    region: Region,
    mask: &GrayImage,
    stroke: &Stroke,
    earlier: &[Stroke],
) -> Result<Found> {
    let is_added = stroke.tool == StrokeTool::Brush;
    let (width, height) = region.fitted(MODEL_SIDE);
    let before = imageops::resize(
        &*imageops::crop_imm(mask, region.x, region.y, region.width, region.height),
        width as u32,
        height as u32,
        FilterType::Triangle,
    );
    let known = known_points(&before, region, stroke);
    let mut prompt = Prompt::correction(stroke, earlier, known);
    let own = spread_points(&stroke.path(), CORRECT_POINTS).len();
    prompt.keep_shown(own, is_added, |p| {
        region.contains((p, p)).then(|| {
            let (x, y) = region.locate(p, (width, height));
            before.get_pixel(x as u32, y as u32)[0] >= INSIDE
        })
    });
    let features = model.encode(image, region)?;
    let candidates = model.decode(&features, region, &prompt, Some(&prior(&before)))?;

    let was: Vec<bool> = before.iter().map(|v| *v >= INSIDE).collect();
    let line: Vec<_> = spread_points(&stroke.path(), 32)
        .iter()
        .map(|p| region.locate(*p, (width, height)))
        .collect();
    let best = candidates
        .iter()
        .filter(|c| (c.width, c.height) == (width, height))
        .max_by(|a, b| {
            let value = |c| least_change(c, &was, &line, is_added);
            value(a).total_cmp(&value(b))
        })
        .ok_or_else(|| anyhow!("The object model returned no mask"))?;
    let mut mask = probability(best)?;
    if is_added {
        let seeds: Vec<_> = prompt
            .inside
            .iter()
            .map(|p| region.locate(*p, (width, height)))
            .collect();
        mask = without_loose_bits(&mask, &seeds);
    }
    let reach = stroke.radius() * MODEL_SIDE / region.long_side();
    keep_near(&mut mask, &was, &line, reach, is_added);
    let is_cut = touches_inner_edge(&mask, region, image.dimensions());
    Ok(Found {
        region,
        mask,
        is_cut,
    })
}

/// The best proposal does what the stroke asks and leaves the rest alone.
fn least_change(
    candidate: &Candidate,
    was: &[bool],
    line: &[(usize, usize)],
    is_added: bool,
) -> f32 {
    let is_in = |i: usize| candidate.logits[i] > 0.0;
    let followed = line
        .iter()
        .filter(|(x, y)| is_in(y * candidate.width + x) == is_added)
        .count() as f32
        / line.len().max(1) as f32;
    let (mut both, mut either) = (0u32, 0u32);
    for (i, before) in was.iter().enumerate() {
        let after = if is_added {
            *before || is_in(i)
        } else {
            *before && is_in(i)
        };
        both += (*before && after) as u32;
        either += (*before || after) as u32;
    }
    2.0 * followed + both as f32 / either.max(1) as f32 + candidate.score
}

/// Undoes every change that has no connection to the stroke.
fn keep_near(
    mask: &mut GrayImage,
    was: &[bool],
    line: &[(usize, usize)],
    reach: f64,
    is_added: bool,
) {
    let (width, height) = (mask.width() as usize, mask.height() as usize);
    let changed: Vec<bool> = mask
        .iter()
        .zip(was)
        .map(|(v, before)| (*v >= INSIDE) == is_added && *before != is_added)
        .collect();
    let (labels, sizes) = areas(&changed, width, true);
    let mut keep = vec![false; sizes.len()];
    let reach = (reach.ceil() as usize).max(2);
    for (x, y) in line {
        for ny in y.saturating_sub(reach)..=(y + reach).min(height - 1) {
            for nx in x.saturating_sub(reach)..=(x + reach).min(width - 1) {
                if nx.abs_diff(*x).pow(2) + ny.abs_diff(*y).pow(2) <= reach * reach {
                    keep[labels[ny * width + nx] as usize] = true;
                }
            }
        }
    }
    keep[0] = false;
    let kept: Vec<bool> = labels.iter().map(|l| keep[*l as usize]).collect();
    // With its soft edge, but not the soft edge of a change next to it.
    let near = grown(&kept, width, 4);
    let nothing = if is_added { 0 } else { 255 };
    for (i, value) in mask.iter_mut().enumerate() {
        let is_other = labels[i] != 0 && !kept[i];
        if !near[i] || is_other {
            *value = nothing;
        }
    }
}

/// A few points deep inside the mask and away from the stroke, far from each other.
fn known_points(before: &GrayImage, region: Region, stroke: &Stroke) -> Vec<Point> {
    const COUNT: usize = 3;
    const SIDE: f64 = 256.0;
    let (width, height) = region.fitted(SIDE);
    let small = imageops::resize(before, width as u32, height as u32, FilterType::Triangle);
    // A frame around it, so that the edge of the square counts as the edge of the mask.
    let (w, h) = (width + 2, height + 2);
    let mut inside = vec![false; w * h];
    for (x, y, p) in small.enumerate_pixels() {
        inside[(y as usize + 1) * w + x as usize + 1] = p[0] >= INSIDE;
    }
    let depth = edt_2d(&inside, w, h);
    let deepest = depth.iter().copied().fold(0.0f32, f32::max);
    let scale = region.long_side() / SIDE;
    let path = spread_points(&stroke.path(), 32);
    let mut free: Vec<(Point, f64)> = depth
        .iter()
        .enumerate()
        .filter(|(_, d)| **d > 0.0 && **d >= 0.4 * deepest)
        .map(|(i, d)| {
            let x = region.x as f64 + ((i % w) as f64 - 0.5) * scale;
            let y = region.y as f64 + ((i / w) as f64 - 0.5) * scale;
            ((x, y), *d as f64)
        })
        .filter(|((x, y), _)| {
            path.iter()
                .all(|q| (x - q.0).hypot(y - q.1) > 2.0 * stroke.radius())
        })
        .collect();
    let mut points = Vec::new();
    for _ in 0..COUNT {
        let Some((point, value)) = free.iter().copied().max_by(|a, b| a.1.total_cmp(&b.1)) else {
            break;
        };
        if value <= 0.0 {
            break;
        }
        let is_first = points.is_empty();
        points.push(point);
        for (p, away) in &mut free {
            let distance = (p.0 - point.0).hypot(p.1 - point.1);
            *away = if is_first {
                distance
            } else {
                away.min(distance)
            };
        }
    }
    points
}

/// The mask as the decoder takes it: logits over the region, its long side 256.
fn prior(before: &GrayImage) -> Vec<f32> {
    let (width, height) = before.dimensions();
    let scale = PRIOR_SIDE as f64 / MODEL_SIDE;
    let fit = |length: u32| ((length as f64 * scale).round() as u32).max(1);
    let small = imageops::resize(before, fit(width), fit(height), FilterType::Triangle);
    let mut logits = vec![-PRIOR_LOGIT; PRIOR_SIDE * PRIOR_SIDE];
    for (x, y, p) in small.enumerate_pixels() {
        logits[y as usize * PRIOR_SIDE + x as usize] =
            (p[0] as f32 / 255.0 * 2.0 - 1.0) * PRIOR_LOGIT;
    }
    logits
}

fn inside_count(mask: &GrayImage) -> usize {
    mask.iter().filter(|v| **v >= INSIDE).count()
}

/// Most of the stroke's middle line is what the stroke asked for.
fn follows(mask: &GrayImage, path: &[Point], is_added: bool) -> bool {
    let points = spread_points(path, 32);
    let agreeing = points
        .iter()
        .filter(|p| {
            let x = (p.0.max(0.0) as u32).min(mask.width() - 1);
            let y = (p.1.max(0.0) as u32).min(mask.height() - 1);
            (mask.get_pixel(x, y)[0] >= INSIDE) == is_added
        })
        .count();
    agreeing * 2 > points.len()
}

/// Where the model does not follow, the stroke itself is the correction, as with a plain brush.
fn paint(mask: &mut GrayImage, path: &[Point], radius: f64, is_added: bool) {
    let (width, height) = mask.dimensions();
    let ends = path
        .windows(2)
        .map(|pair| (pair[0], pair[1]))
        .chain(path.first().map(|p| (*p, *p)));
    for (a, b) in ends {
        let span = |a: f64, b: f64, extent: u32| {
            let low = (a.min(b) - radius - 1.0).clamp(0.0, extent as f64) as u32;
            let high = (a.max(b) + radius + 1.0).clamp(0.0, extent as f64).ceil() as u32;
            low..high.min(extent)
        };
        let length = ((b.0 - a.0).powi(2) + (b.1 - a.1).powi(2)).max(1e-9);
        for y in span(a.1, b.1, height) {
            for x in span(a.0, b.0, width) {
                let (px, py) = (x as f64 + 0.5 - a.0, y as f64 + 0.5 - a.1);
                let t = ((px * (b.0 - a.0) + py * (b.1 - a.1)) / length).clamp(0.0, 1.0);
                let away = (px - t * (b.0 - a.0)).hypot(py - t * (b.1 - a.1));
                let cover = ((radius - away + 0.5).clamp(0.0, 1.0) * 255.0) as u8;
                let value = &mut mask.get_pixel_mut(x, y)[0];
                *value = if is_added {
                    (*value).max(cover)
                } else {
                    (*value).min(255 - cover)
                };
            }
        }
    }
}

/// The encoder results of the last few squares, so that a correction runs only the decoder.
#[derive(Default)]
pub struct RegionCache {
    entries: Vec<(Region, Arc<ImageEmbeddings>)>,
}

impl RegionCache {
    const ENTRIES: usize = 4;
    /// A region this much larger than what is wanted shows it too small.
    const LOOSE: f64 = 3.0;

    fn get(&self, key: &str, region: Region) -> Option<Arc<ImageEmbeddings>> {
        self.entries
            .iter()
            .find(|(known, features)| *known == region && features.path_hash == key)
            .map(|(_, features)| features.clone())
    }

    fn closest(&self, key: &str, (low, high): (Point, Point)) -> Option<Region> {
        let side = (high.0 - low.0).max(high.1 - low.1).max(MIN_REGION);
        self.entries
            .iter()
            .filter(|(region, features)| {
                features.path_hash == key
                    && region.contains((low, high))
                    && region.long_side() <= side * Self::LOOSE
            })
            .map(|(region, _)| *region)
            .min_by(|a, b| a.long_side().total_cmp(&b.long_side()))
    }

    fn insert(&mut self, region: Region, features: Arc<ImageEmbeddings>) {
        self.entries.insert(0, (region, features));
        self.entries.truncate(Self::ENTRIES);
    }
}

/// SAM ViT-B with the encoder results the app keeps for the open photo.
pub struct SamModel<'a> {
    pub ai_state: &'a Mutex<Option<AiState>>,
    pub models: &'a AiModels,
    /// Names the photo and its geometry; results of another one are never used.
    pub cache_key: &'a str,
}

/// One encoder run at a time: a click while the photo is still being prepared waits for that
/// result instead of starting the same work again.
static ENCODING: Mutex<()> = Mutex::new(());

pub fn encoding_turn() -> MutexGuard<'static, ()> {
    ENCODING.lock().unwrap_or_else(|e| e.into_inner())
}

impl SamModel<'_> {
    fn kept<T>(&self, get: impl FnOnce(&AiState) -> Option<T>) -> Option<T> {
        self.ai_state.lock().unwrap().as_ref().and_then(get)
    }
}

impl ObjectModel for SamModel<'_> {
    type Features = Arc<ImageEmbeddings>;

    fn known_region(&self, bounds: (Point, Point)) -> Option<Region> {
        self.kept(|state| state.object_regions.closest(self.cache_key, bounds))
    }

    fn encode(&self, image: &DynamicImage, region: Region) -> Result<Self::Features> {
        if region == Region::whole(image.dimensions()) {
            return cached_image_embeddings(self.ai_state, self.models, self.cache_key, image)
                .map(Arc::new)
                .map_err(|e| anyhow!(e));
        }
        let _turn = encoding_turn();
        if let Some(known) = self.kept(|state| state.object_regions.get(self.cache_key, region)) {
            return Ok(known);
        }
        let mut features =
            generate_image_embeddings(&region.crop(image), &*self.models.sam_encoder()?)?;
        features.path_hash = self.cache_key.to_string();
        let features = Arc::new(features);
        if let Some(state) = self.ai_state.lock().unwrap().as_mut() {
            state.object_regions.insert(region, features.clone());
        }
        Ok(features)
    }

    fn decode(
        &self,
        features: &Self::Features,
        region: Region,
        prompt: &Prompt,
        prior: Option<&[f32]>,
    ) -> Result<Vec<Candidate>> {
        let scale = MODEL_SIDE / region.long_side();
        let (mut coords, mut labels) = (Vec::new(), Vec::new());
        for ((x, y), label) in prompt.labelled() {
            let x = (x - region.x as f64).clamp(0.0, region.width as f64 - 1.0);
            let y = (y - region.y as f64).clamp(0.0, region.height as f64 - 1.0);
            coords.extend([(x * scale) as f32, (y * scale) as f32]);
            labels.push(label);
        }
        if prompt.bounds.is_none() {
            // The point SAM expects in place of a box.
            coords.extend([0.0, 0.0]);
            labels.push(-1.0);
        }
        let (width, height) = region.fitted(MODEL_SIDE);
        let count = labels.len();
        let has_prior = if prior.is_some() { 1.0f32 } else { 0.0 };
        let prior = prior.map_or_else(|| vec![0.0; PRIOR_SIDE * PRIOR_SIDE], <[f32]>::to_vec);
        let inputs = ort::inputs![
            TensorRef::from_array_view(features.embeddings.view())?,
            Tensor::from_array(Array::from_shape_vec((1, count, 2), coords)?)?,
            Tensor::from_array(Array::from_shape_vec((1, count), labels)?)?,
            Tensor::from_array(Array::from_shape_vec(
                (1, 1, PRIOR_SIDE, PRIOR_SIDE),
                prior
            )?)?,
            Tensor::from_array(Array::from_elem((1,), has_prior))?,
            Tensor::from_array(Array::from_vec(vec![height as f32, width as f32]))?,
        ];
        let decoder = self.models.sam_decoder()?;
        let mut session = decoder.lock().unwrap();
        let outputs = session.run(inputs)?;
        let masks = outputs[0].try_extract_array::<f32>()?;
        let scores = outputs[1].try_extract_array::<f32>()?;
        ensure!(
            masks.ndim() == 4 && masks.shape()[2..] == [height, width],
            "The object model returned masks of an unexpected size"
        );
        let masks = masks.as_standard_layout();
        let values = masks.as_slice().ok_or_else(|| anyhow!("Empty mask"))?;
        Ok(values
            .chunks_exact(width * height)
            .zip(scores.iter())
            .map(|(logits, score)| Candidate {
                width,
                height,
                logits: logits.to_vec(),
                score: *score,
            })
            .collect())
    }
}

#[cfg(test)]
#[path = "rapidroom_object_tests.rs"]
mod tests;
