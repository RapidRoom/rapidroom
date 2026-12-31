//! Feather that keeps the outline of an AI mask (`edgeFeather` in its parameters).
//!
//! A blur wide enough to be seen would eat thin parts and move outlines. This fades to both sides
//! of the outline instead, further into the object than out of it, because a glow comes from the
//! part outside. Soft areas such as hair keep their values, and next to a thin part or gap the fade
//! is only as wide as that part, so a finger neither vanishes nor glows.
//! Everything is measured on the stored mask, so a crop, the preview size and the export size
//! don't change it.
//!
//! The method and `EdgeRoom` are adapted from Duecki1/CalibRaw@3eaaa842
//! (`pipeline/masks/probability.rs` and `edge_room.rs`), GPL-3.0-or-later. The slider's curve,
//! the shift into the object and measuring on a grid with sub-cell distances are RapidRoom's own.

use crate::masks::morphology::{for_each_mask_row, gaussian_kernel};
use image::GrayImage;
use rayon::prelude::*;
use std::f32::consts::SQRT_2;
use std::iter::successors;
use std::sync::{Arc, Mutex};

/// Longer side of the grid that holds the distance to the outline.
const DISTANCE_GRID: usize = 1536;
/// Longer side of the grid that holds how wide a fade may be.
const ROOM_GRID: usize = 512;
/// The fade's width as a share of the photo's shorter side is `NARROW * f + WIDE * f^4`, `f` being
/// the slider from 0 to 1. The lower half stays about as narrow as the plain blur, where a wider
/// fade would glow around the subject; the wide fade comes in the upper half, 4.5 % at 100.
const NARROW: f32 = 0.0105;
const WIDE: f32 = 0.0345;
/// How far the fade reaches out of the object, in its width inside.
const OUTWARD: f32 = 0.3;
/// Half-selected share of the surroundings from which the fade starts to lie evenly on both sides,
/// and where it does. Next to hair a shifted fade would leave a line along the outline.
const SOFT: (f32, f32) = (0.06, 0.2);
/// Sigma of the blur that hides the outline's teeth from a wide fade, per pixel of radius.
const OUTLINE_SMOOTHING: f32 = 0.25;
/// How far outside an opening a cell still counts as inside it, relative to the disc's radius, so
/// bumps on an edge do not shrink the room around them.
const OPENING_SLACK: f32 = 0.5;
const FAR: f32 = 1.0e20;

const NEIGHBOURS: [(isize, isize, f32); 8] = [
    (-1, 0, 1.0),
    (1, 0, 1.0),
    (0, -1, 1.0),
    (0, 1, 1.0),
    (-1, -1, SQRT_2),
    (1, -1, SQRT_2),
    (-1, 1, SQRT_2),
    (1, 1, SQRT_2),
];

/// How far a Feather of `feather` percent fades to each side of the outline, in pixels of the
/// stored mask.
fn fade_radius(feather: f32, (width, height): (u32, u32)) -> f32 {
    let share = (feather / 100.0).clamp(0.0, 1.0);
    (NARROW * share + WIDE * share.powi(4)) * width.min(height) as f32
}

/// Where the object lies whose edge fades.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Object {
    Selected,
    /// A sky: what stands in front of it is the object.
    NotSelected,
}

fn smoothstep(from: f32, to: f32, x: f32) -> f32 {
    let t = ((x - from) / (to - from)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Fades one pixel. `depth` in the object counts in widths of the fade.
fn fade(value: u8, depth: f32, outward: f32) -> u8 {
    let ramp = |depth| smoothstep(-outward, 1.0, depth);
    let outline = ramp(0.0);
    let share = f32::from(value) / 255.0;
    // Inside only ever down to the outline's value, outside only ever up to it.
    let faded = if value >= 128 {
        share.min(ramp(depth.max(0.0)))
    } else {
        // What is half selected at the outline meets the fade there and keeps its value further out.
        let keep = 2.0 * outline + (1.0 - 2.0 * outline) * smoothstep(0.0, outward, -depth);
        (share * keep).max(ramp(depth.min(0.0)))
    };
    (faded * 255.0).round() as u8
}

struct Grid {
    width: usize,
    height: usize,
    /// Mask pixels per cell.
    cell: usize,
}

impl Grid {
    fn of(mask: &GrayImage, longest: usize) -> Self {
        let (width, height) = (mask.width() as usize, mask.height() as usize);
        let cell = width.max(height).div_ceil(longest).max(1);
        Self {
            width: width.div_ceil(cell),
            height: height.div_ceil(cell),
            cell,
        }
    }

    /// The selected share of each cell.
    fn coverage(&self, mask: &GrayImage) -> Vec<f32> {
        let mask_width = mask.width() as usize;
        let mut coverage = vec![0.0; self.width * self.height];
        coverage
            .par_chunks_mut(self.width)
            .zip(mask.as_raw().par_chunks(mask_width * self.cell))
            .for_each(|(cells, rows)| {
                for row in rows.chunks_exact(mask_width) {
                    for (cell, pixels) in cells.iter_mut().zip(row.chunks(self.cell)) {
                        *cell += pixels.iter().filter(|pixel| **pixel >= 128).count() as f32;
                    }
                }
                let rows = rows.len() / mask_width;
                for (x, cell) in cells.iter_mut().enumerate() {
                    let columns = self.cell.min(mask_width - x * self.cell);
                    *cell /= (rows * columns) as f32;
                }
            });
        coverage
    }

    /// How soft the mask is around each cell: 0 where it is all or nothing, 1 where it is half.
    fn softness(&self, mask: &GrayImage, sigma: f32) -> Vec<f32> {
        let mask_width = mask.width() as usize;
        let mut softness = vec![0.0; self.width * self.height];
        softness
            .par_chunks_mut(self.width)
            .zip(mask.as_raw().par_chunks(mask_width * self.cell))
            .for_each(|(cells, rows)| {
                for (x, cell) in cells.iter_mut().enumerate() {
                    let columns = x * self.cell..((x + 1) * self.cell).min(mask_width);
                    let sum: u32 = rows
                        .chunks_exact(mask_width)
                        .flat_map(|row| &row[columns.clone()])
                        .map(|pixel| u32::from((*pixel).min(255 - *pixel)))
                        .sum();
                    let pixels = columns.len() * (rows.len() / mask_width);
                    *cell = sum as f32 / (pixels as f32 * 127.5);
                }
            });
        blur(&softness, self.width, self.height, sigma)
    }

    fn sample(&self, field: &[f32], (x, y): (f32, f32)) -> f32 {
        let axis = |position: f32, cells: usize| {
            let position = (position / self.cell as f32 - 0.5).clamp(0.0, (cells - 1) as f32);
            let lower = position as usize;
            (lower, (lower + 1).min(cells - 1), position - lower as f32)
        };
        let (x0, x1, fx) = axis(x, self.width);
        let (y0, y1, fy) = axis(y, self.height);
        let row = |y: usize| {
            let row = &field[y * self.width..][..self.width];
            row[x0] + (row[x1] - row[x0]) * fx
        };
        let (top, bottom) = (row(y0), row(y1));
        top + (bottom - top) * fy
    }
}

/// Gives every cell its distance to the nearest cell that already has one.
fn spread_distances(distance: &mut [f32], width: usize, height: usize) {
    let relax = |distance: &mut [f32], x: usize, y: usize, steps: [(isize, isize, f32); 4]| {
        let index = y * width + x;
        let mut best = distance[index];
        for (dx, dy, step) in steps {
            let (nx, ny) = (x as isize + dx, y as isize + dy);
            if nx >= 0 && ny >= 0 && nx < width as isize && ny < height as isize {
                best = best.min(distance[ny as usize * width + nx as usize] + step);
            }
        }
        distance[index] = best;
    };
    let [w, e, n, s, nw, ne, sw, se] = NEIGHBOURS;
    for y in 0..height {
        for x in 0..width {
            relax(distance, x, y, [w, n, nw, ne]);
        }
    }
    for y in (0..height).rev() {
        for x in (0..width).rev() {
            relax(distance, x, y, [e, s, sw, se]);
        }
    }
}

fn distance_to(part: impl Iterator<Item = bool>, width: usize, height: usize) -> Vec<f32> {
    let mut distance: Vec<f32> = part.map(|on| if on { 0.0 } else { FAR }).collect();
    spread_distances(&mut distance, width, height);
    distance
}

fn blur(field: &[f32], width: usize, height: usize, sigma: f32) -> Vec<f32> {
    let kernel = gaussian_kernel(sigma);
    let reach = kernel.len() / 2;
    let tap = |center: usize, offset: usize, len: usize| {
        (center + offset).saturating_sub(reach).min(len - 1)
    };
    let mut rows = vec![0.0; field.len()];
    rows.par_chunks_mut(width)
        .zip(field.par_chunks(width))
        .for_each(|(out, row)| {
            for (x, value) in out.iter_mut().enumerate() {
                *value = kernel
                    .iter()
                    .enumerate()
                    .map(|(i, weight)| row[tap(x, i, width)] * weight)
                    .sum();
            }
        });
    let mut blurred = vec![0.0; field.len()];
    blurred
        .par_chunks_mut(width)
        .enumerate()
        .for_each(|(y, out)| {
            for (i, weight) in kernel.iter().enumerate() {
                let row = &rows[tap(y, i, height) * width..][..width];
                for (value, sample) in out.iter_mut().zip(row) {
                    *value += sample * weight;
                }
            }
        });
    blurred
}

/// The distance of each cell's centre to the outline, in cells, positive inside. `None` without
/// an outline.
fn signed_distance(coverage: &[f32], width: usize, height: usize) -> Option<Vec<f32>> {
    let inside = |index: usize| coverage[index] >= 0.5;
    let mut distance: Vec<f32> = (0..coverage.len())
        .into_par_iter()
        .map(|index| {
            let (x, y) = (index % width, index / width);
            let here = inside(index);
            let on_outline = (x > 0 && inside(index - 1) != here)
                || (x + 1 < width && inside(index + 1) != here)
                || (y > 0 && inside(index - width) != here)
                || (y + 1 < height && inside(index + width) != here);
            // How much of the cell is selected says where in it the outline runs.
            if on_outline {
                (coverage[index] - 0.5).abs()
            } else {
                FAR
            }
        })
        .collect();
    if distance.par_iter().all(|distance| *distance == FAR) {
        return None;
    }
    spread_distances(&mut distance, width, height);
    for (index, distance) in distance.iter_mut().enumerate() {
        if !inside(index) {
            *distance = -*distance;
        }
    }
    Some(distance)
}

/// How wide a fade may be around each part of a mask: about half the thickness of the part or gap
/// at that edge.
struct EdgeRoom {
    grid: Grid,
    /// In mask pixels.
    room: Vec<f32>,
    softness: Vec<f32>,
}

impl EdgeRoom {
    fn measure(mask: &GrayImage) -> Self {
        let grid = Grid::of(mask, ROOM_GRID);
        let coverage = grid.coverage(mask);
        let widest = fade_radius(100.0, mask.dimensions()) / grid.cell as f32;
        let (width, height) = (grid.width, grid.height);
        // A cell with both counts for both, so nothing thinner than a cell is lost.
        let selected: Vec<bool> = coverage.iter().map(|share| *share > 0.0).collect();
        let gap: Vec<bool> = coverage.iter().map(|share| *share < 1.0).collect();
        let (selected, gap) = rayon::join(
            || part_room(&selected, width, height, widest),
            || part_room(&gap, width, height, widest),
        );
        let room = selected
            .iter()
            .zip(&gap)
            .map(|(selected, gap)| selected.min(*gap) * grid.cell as f32)
            .collect();
        let softness = grid.softness(mask, (0.5 * widest).max(1.0));
        Self {
            grid,
            room,
            softness,
        }
    }
}

/// The room, in cells: on the part, the largest disc whose opening of the part holds the cell.
/// Unlike a medial axis it does not jump at every bump of an edge. Off the part, the room of the
/// nearest cell on it.
fn part_room(part: &[bool], width: usize, height: usize, widest: f32) -> Vec<f32> {
    let depth = distance_to(part.iter().map(|on| !on), width, height);
    // One disc past the widest radius, whose room still covers that radius.
    let discs: Vec<f32> = successors(Some(1.0_f32), |disc| {
        (*disc < widest).then_some(*disc * SQRT_2)
    })
    .collect();
    let mut room = discs
        .into_par_iter()
        .map(|disc| opening_room(part, &depth, width, height, disc))
        .reduce(
            || vec![0.0; part.len()],
            |mut largest, room| {
                for (largest, room) in largest.iter_mut().zip(room) {
                    *largest = largest.max(room);
                }
                largest
            },
        );
    spread_from_part(&mut room, part, width, height);
    blur(&room, width, height, 1.0)
}

/// The room that a disc of radius `disc` gives the cells of `part` in its opening, falling off
/// beyond it. Depths count to the centre of the first cell off the part, half a cell past its edge.
fn opening_room(part: &[bool], depth: &[f32], width: usize, height: usize, disc: f32) -> Vec<f32> {
    if !depth.iter().any(|depth| *depth >= disc) {
        return vec![0.0; part.len()];
    }
    let half_thickness = (disc - 0.5).max(0.5);
    distance_to(depth.iter().map(|depth| *depth >= disc), width, height)
        .iter()
        .zip(part)
        .map(|(from_core, on_part)| {
            let inside = ((1.0 + OPENING_SLACK) * disc - from_core) / (OPENING_SLACK * disc);
            half_thickness * inside.clamp(0.0, 1.0) * f32::from(u8::from(*on_part))
        })
        .collect()
}

fn spread_from_part(room: &mut [f32], part: &[bool], width: usize, height: usize) {
    let distance = distance_to(part.iter().copied(), width, height);
    let mut order: Vec<usize> = (0..part.len()).filter(|index| !part[*index]).collect();
    order.par_sort_unstable_by(|a, b| distance[*a].total_cmp(&distance[*b]));
    for index in order {
        let (x, y) = ((index % width) as isize, (index / width) as isize);
        let mut nearest = 0.0_f32;
        for (dx, dy, step) in NEIGHBOURS {
            let (nx, ny) = (x + dx, y + dy);
            if nx < 0 || ny < 0 || nx >= width as isize || ny >= height as isize {
                continue;
            }
            let neighbour = ny as usize * width + nx as usize;
            // On a shortest path to the part: the distance grew by exactly this step.
            if (distance[index] - step - distance[neighbour]).abs() < 1e-3 {
                nearest = nearest.max(room[neighbour]);
            }
        }
        room[index] = nearest;
    }
}

/// The outline of one stored mask, measured once. Moving the slider only fades again.
pub struct Outline {
    size: (u32, u32),
    grid: Grid,
    /// Both in mask pixels.
    distance: Vec<f32>,
    room: EdgeRoom,
    /// The distances as the last radius wanted them.
    smoothed: Mutex<Option<(f32, Arc<Vec<f32>>)>>,
}

impl Outline {
    /// `None` when the mask selects all or nothing: there is no outline to fade.
    pub fn measure(mask: &GrayImage) -> Option<Self> {
        if mask.width() == 0 || mask.height() == 0 {
            return None;
        }
        let grid = Grid::of(mask, DISTANCE_GRID);
        let (distance, room) = rayon::join(
            || signed_distance(&grid.coverage(mask), grid.width, grid.height),
            || EdgeRoom::measure(mask),
        );
        let mut distance = distance?;
        for value in &mut distance {
            *value *= grid.cell as f32;
        }
        Some(Self {
            size: mask.dimensions(),
            grid,
            distance,
            room,
            smoothed: Mutex::new(None),
        })
    }

    fn room_at(&self, at: (f32, f32), radius: f32) -> f32 {
        self.room
            .grid
            .sample(&self.room.room, at)
            .clamp(0.0, radius)
    }

    /// How far the fade reaches out of the object there, in its width inside.
    fn outward_at(&self, at: (f32, f32)) -> f32 {
        let softness = self.room.grid.sample(&self.room.softness, at);
        OUTWARD + (1.0 - OUTWARD) * smoothstep(SOFT.0, SOFT.1, softness)
    }

    fn smoothed(&self, radius: f32) -> Arc<Vec<f32>> {
        let mut last = self
            .smoothed
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some((_, distance)) = last.as_ref().filter(|(of, _)| *of == radius) {
            return distance.clone();
        }
        let sigma = OUTLINE_SMOOTHING * radius / self.grid.cell as f32;
        let mut distance = blur(&self.distance, self.grid.width, self.grid.height, sigma);
        let cell = self.grid.cell as f32;
        distance
            .par_chunks_mut(self.grid.width)
            .enumerate()
            .for_each(|(y, row)| {
                for (x, value) in row.iter_mut().enumerate() {
                    // Smoothing would pull the narrow fade of a thin part off that part.
                    let at = ((x as f32 + 0.5) * cell, (y as f32 + 0.5) * cell);
                    let wide = smoothstep(0.5 * radius, radius, self.room_at(at, radius));
                    let exact = self.distance[y * self.grid.width + x];
                    *value = exact + (*value - exact) * wide;
                }
            });
        let distance = Arc::new(distance);
        *last = Some((radius, distance.clone()));
        distance
    }

    /// Fades `mask`, which shows the stored mask through `to_source`: from the pixels of `mask`
    /// to those of the stored one.
    pub fn feather(
        &self,
        mask: &mut GrayImage,
        feather: f32,
        object: Object,
        to_source: impl Fn(f32, f32) -> (f32, f32) + Sync,
    ) {
        let radius = fade_radius(feather, self.size);
        if radius.is_nan() || radius <= 0.05 {
            return;
        }
        let distance = self.smoothed(radius);
        let (width, height) = (self.size.0 as f32, self.size.1 as f32);
        for_each_mask_row(mask, |y, row| {
            for (x, value) in row.iter_mut().enumerate() {
                let at = to_source(x as f32 + 0.5, y as f32 + 0.5);
                if at.0 < 0.0 || at.1 < 0.0 || at.0 >= width || at.1 >= height {
                    continue;
                }
                let distance = self.grid.sample(&distance, at);
                if distance.abs() >= radius {
                    continue;
                }
                let room = self.room_at(at, radius);
                if room <= 0.0 {
                    continue;
                }
                let outward = self.outward_at(at);
                *value = match object {
                    Object::Selected => fade(*value, distance / room, outward),
                    Object::NotSelected => 255 - fade(255 - *value, -distance / room, outward),
                };
            }
        });
    }
}

#[cfg(test)]
#[path = "rapidroom_edge_feather_tests.rs"]
mod tests;
