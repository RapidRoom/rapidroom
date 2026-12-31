//! Feather that keeps the outline of an AI mask (`edgeFeather` in its parameters).
//!
//! A blur wide enough to be seen would eat thin parts and move outlines. This fades to both sides
//! of the outline instead, further into the object than out of it, because a glow comes from the
//! part outside. Edges and hair that are softer than the fade keep their values. Next to a thin part
//! or gap the fade is only as wide as that part, and it narrows towards it, so a finger neither
//! vanishes, glows nor looks cut off.
//! Everything is measured on the stored mask, so a crop, the preview size and the export size
//! don't change it.
//!
//! The method and the room at each edge are adapted from Duecki1/CalibRaw@3eaaa842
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
/// Cells of that grid along one cell of the grid that holds how wide a fade may be.
const ROOM_CELL: usize = 3;
/// The fade's width as a share of the photo's shorter side is `NARROW * f + WIDE * f^4`, `f` being
/// the slider from 0 to 1. The lower half stays about as narrow as the plain blur, where a wider
/// fade would glow around the subject; the wide fade comes in the upper half, 4.5 % at 100.
const NARROW: f32 = 0.0105;
const WIDE: f32 = 0.0345;
/// How far the fade reaches out of the object, in its width inside.
const OUTWARD: f32 = 0.3;
/// Half-selected share of the mask, as far as the fade reaches, from which the outline starts to keep
/// its 50 %, and where it does. Pulling it down where the mask is softer than the fade, on a soft
/// edge or next to hair, would leave a line along the outline.
const SOFT: (f32, f32) = (0.15, 0.4);
/// Sigma of the blur that hides the outline's teeth from a wide fade, per pixel of radius.
const OUTLINE_SMOOTHING: f32 = 0.25;
/// How far outside a circle a cell still counts as inside it, relative to the circle's radius.
const OPENING_SLACK: f32 = 0.1;
/// The same for corners and bumps, which don't shrink the room: 0.41 for a right angle.
const CORNER: f32 = 0.5;
/// How fast the room may grow away from a thin part of the object.
const TAPER: f32 = 0.25;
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

/// Fades one pixel. `depth` in the object counts in widths of the fade, `softness` goes from 0 for a
/// hard edge to 1 for one that keeps its values.
fn fade(value: u8, depth: f32, softness: f32) -> u8 {
    let ramp = |depth| smoothstep(-OUTWARD, 1.0, depth);
    let hard = ramp(0.0);
    let outline = hard + (0.5 - hard) * softness;
    let share = f32::from(value) / 255.0;
    // Inside only ever down to the outline's value, outside only ever up to that of a hard edge.
    let faded = if value >= 128 {
        let inside = (ramp(depth.max(0.0)) - hard) / (1.0 - hard);
        share.min(outline + (1.0 - outline) * inside)
    } else {
        // What is half selected at the outline meets the fade there and keeps its value beyond it.
        let beyond = smoothstep(OUTWARD, 1.0, -depth);
        let keep = 2.0 * outline + (1.0 - 2.0 * outline) * beyond;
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

    /// How soft the mask is in each cell: 0 where it is all or nothing, 1 where it is half.
    fn softness(&self, mask: &GrayImage) -> Vec<f32> {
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
        softness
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

/// Lowers every cell to its lowest neighbour plus the way to it, `step` per cell, on `part` only.
fn relax(field: &mut [f32], width: usize, height: usize, step: f32, part: impl Fn(usize) -> bool) {
    let lower = |field: &mut [f32], x: usize, y: usize, ways: [(isize, isize, f32); 4]| {
        let index = y * width + x;
        if !part(index) {
            return;
        }
        let mut best = field[index];
        for (dx, dy, way) in ways {
            let (nx, ny) = (x as isize + dx, y as isize + dy);
            if nx >= 0 && ny >= 0 && nx < width as isize && ny < height as isize {
                let neighbour = ny as usize * width + nx as usize;
                if part(neighbour) {
                    best = best.min(field[neighbour] + way * step);
                }
            }
        }
        field[index] = best;
    };
    let [w, e, n, s, nw, ne, sw, se] = NEIGHBOURS;
    for y in 0..height {
        for x in 0..width {
            lower(field, x, y, [w, n, nw, ne]);
        }
    }
    for y in (0..height).rev() {
        for x in (0..width).rev() {
            lower(field, x, y, [e, s, sw, se]);
        }
    }
}

/// Gives every cell its distance to the nearest cell that already has one.
fn spread_distances(distance: &mut [f32], width: usize, height: usize) {
    relax(distance, width, height, 1.0, |_| true);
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

/// How deep the mask's selected and unselected parts are around each cell of a coarser grid: the
/// largest distance to the outline in it, in mask pixels, 0 off the part.
struct Depths {
    grid: Grid,
    object: Vec<f32>,
    surroundings: Vec<f32>,
}

impl Depths {
    /// From the distances of `fine`, positive on the object. Exact, so half the thickness of a part
    /// is right even where it is thinner than a cell.
    fn of(distance: &[f32], fine: &Grid) -> Self {
        let grid = Grid {
            width: fine.width.div_ceil(ROOM_CELL),
            height: fine.height.div_ceil(ROOM_CELL),
            cell: fine.cell * ROOM_CELL,
        };
        let mut object = vec![0.0_f32; grid.width * grid.height];
        let mut surroundings = object.clone();
        for (y, row) in distance.chunks_exact(fine.width).enumerate() {
            let start = y / ROOM_CELL * grid.width;
            for (x, distance) in row.iter().enumerate() {
                let cell = start + x / ROOM_CELL;
                object[cell] = object[cell].max(*distance);
                surroundings[cell] = surroundings[cell].max(-*distance);
            }
        }
        Self {
            grid,
            object,
            surroundings,
        }
    }

    /// How wide a fade of `radius` may be around each cell, in mask pixels: about half the thickness
    /// of the part or gap at that edge.
    fn room(&self, radius: f32) -> Vec<f32> {
        let (object, surroundings) = rayon::join(
            || part_room(&self.object, &self.grid, radius, true),
            || part_room(&self.surroundings, &self.grid, radius, false),
        );
        let narrower = |(object, gap): (&f32, &f32)| object.min(*gap);
        object.iter().zip(&surroundings).map(narrower).collect()
    }
}

/// On the part, the largest disc whose opening of the part holds the cell. Unlike a medial axis it
/// does not jump at every bump of an edge. Off the part, the room of the nearest cell on it.
/// `tapered`: towards a thin part the room narrows step by step, so what leads to it stays selected.
fn part_room(depth: &[f32], grid: &Grid, radius: f32, tapered: bool) -> Vec<f32> {
    let (width, height) = (grid.width, grid.height);
    let part: Vec<bool> = depth.iter().map(|depth| *depth > 0.0).collect();
    let discs: Vec<f32> = successors(Some(radius), |disc| (*disc > 1.0).then_some(disc / SQRT_2))
        .filter(|disc| depth.iter().any(|depth| depth >= disc))
        .collect();
    let mut room = discs
        .into_par_iter()
        .map(|disc| opening_room(depth, grid, disc))
        .reduce(
            || vec![0.0; depth.len()],
            |mut largest, room| {
                for (largest, room) in largest.iter_mut().zip(room) {
                    *largest = largest.max(room);
                }
                largest
            },
        );
    if tapered {
        // Twice, for paths that bend back.
        for _ in 0..2 {
            let step = TAPER * grid.cell as f32;
            relax(&mut room, width, height, step, |cell| part[cell]);
        }
    }
    spread_from_part(&mut room, &part, width, height);
    blur(&room, width, height, 0.7)
}

/// Gives a room of `disc` to every cell of the part except its thin branches: what a circle of that
/// radius can't reach and what sticks out further than a corner would.
fn opening_room(depth: &[f32], grid: &Grid, disc: f32) -> Vec<f32> {
    let (width, height) = (grid.width, grid.height);
    let cell = grid.cell as f32;
    // How far each cell lies outside the largest circles around cells at least that deep.
    let circle = |depth: &f32| if *depth >= disc { -*depth } else { FAR };
    let mut outside: Vec<f32> = depth.iter().map(circle).collect();
    relax(&mut outside, width, height, cell, |_| true);
    let slack = OPENING_SLACK * disc.max(cell);
    let mut room: Vec<f32> = depth
        .iter()
        .map(|depth| if *depth > 0.0 { disc } else { 0.0 })
        .collect();
    let mut branch: Vec<usize> = (0..depth.len())
        .filter(|index| room[*index] > 0.0 && outside[*index] > CORNER * disc + 0.5 * cell)
        .collect();
    for index in &branch {
        room[*index] = 0.0;
    }
    while let Some(index) = branch.pop() {
        let (x, y) = ((index % width) as isize, (index / width) as isize);
        for (dx, dy, _) in NEIGHBOURS {
            let (nx, ny) = (x + dx, y + dy);
            if nx < 0 || ny < 0 || nx >= width as isize || ny >= height as isize {
                continue;
            }
            let neighbour = ny as usize * width + nx as usize;
            if room[neighbour] > 0.0 && outside[neighbour] > slack {
                room[neighbour] = 0.0;
                branch.push(neighbour);
            }
        }
    }
    room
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

/// What one radius of the fade needs around each cell.
struct Fitted {
    radius: f32,
    distance: Vec<f32>,
    softness: Vec<f32>,
    room: Vec<f32>,
}

/// The outline of one stored mask, measured once. Moving the slider only fades again.
pub struct Outline {
    pub object: Object,
    size: (u32, u32),
    grid: Grid,
    /// In mask pixels, positive on the object.
    distance: Vec<f32>,
    softness: Vec<f32>,
    depths: Depths,
    /// For the last radius.
    fitted: Mutex<Option<Arc<Fitted>>>,
}

impl Outline {
    /// `None` when the mask selects all or nothing: there is no outline to fade.
    pub fn measure(mask: &GrayImage, object: Object) -> Option<Self> {
        if mask.width() == 0 || mask.height() == 0 {
            return None;
        }
        let grid = Grid::of(mask, DISTANCE_GRID);
        let mut distance = signed_distance(&grid.coverage(mask), grid.width, grid.height)?;
        let unit = match object {
            Object::Selected => grid.cell as f32,
            Object::NotSelected => -(grid.cell as f32),
        };
        for value in &mut distance {
            *value *= unit;
        }
        Some(Self {
            object,
            size: mask.dimensions(),
            softness: grid.softness(mask),
            depths: Depths::of(&distance, &grid),
            grid,
            distance,
            fitted: Mutex::new(None),
        })
    }

    fn fitted(&self, radius: f32) -> Arc<Fitted> {
        let last = || {
            self.fitted
                .lock()
                .unwrap_or_else(|error| error.into_inner())
        };
        if let Some(fitted) = last().as_ref().filter(|fitted| fitted.radius == radius) {
            return fitted.clone();
        }
        let cell = self.grid.cell as f32;
        let (width, height) = (self.grid.width, self.grid.height);
        let ((mut distance, softness), room) = rayon::join(
            || {
                rayon::join(
                    || {
                        blur(
                            &self.distance,
                            width,
                            height,
                            OUTLINE_SMOOTHING * radius / cell,
                        )
                    },
                    || {
                        blur(
                            &self.softness,
                            width,
                            height,
                            (0.5 * radius / cell).max(1.0),
                        )
                    },
                )
            },
            || self.depths.room(radius),
        );
        distance
            .par_chunks_mut(width)
            .enumerate()
            .for_each(|(y, row)| {
                for (x, value) in row.iter_mut().enumerate() {
                    // Smoothing would pull the narrow fade of a thin part off that part.
                    let at = ((x as f32 + 0.5) * cell, (y as f32 + 0.5) * cell);
                    let room = self.depths.grid.sample(&room, at);
                    let wide = smoothstep(0.5 * radius, radius, room);
                    let exact = self.distance[y * width + x];
                    *value = exact + (*value - exact) * wide;
                }
            });
        let fitted = Arc::new(Fitted {
            radius,
            distance,
            softness,
            room,
        });
        *last() = Some(fitted.clone());
        fitted
    }

    /// Fades `mask`, which shows the stored mask through `to_source`: from the pixels of `mask`
    /// to those of the stored one.
    pub fn feather(
        &self,
        mask: &mut GrayImage,
        feather: f32,
        to_source: impl Fn(f32, f32) -> (f32, f32) + Sync,
    ) {
        let radius = fade_radius(feather, self.size);
        if radius.is_nan() || radius <= 0.05 {
            return;
        }
        let fitted = self.fitted(radius);
        let cell = self.grid.cell as f32;
        let (width, height) = (self.size.0 as f32, self.size.1 as f32);
        for_each_mask_row(mask, |y, row| {
            for (x, value) in row.iter_mut().enumerate() {
                let at = to_source(x as f32 + 0.5, y as f32 + 0.5);
                if at.0 < 0.0 || at.1 < 0.0 || at.0 >= width || at.1 >= height {
                    continue;
                }
                let distance = self.grid.sample(&fitted.distance, at);
                if distance.abs() >= radius {
                    continue;
                }
                let room = self.depths.grid.sample(&fitted.room, at);
                if room <= 0.0 {
                    continue;
                }
                let softness = self.grid.sample(&fitted.softness, at);
                let softness = smoothstep(SOFT.0, SOFT.1, softness);
                let share = match self.object {
                    Object::Selected => *value,
                    Object::NotSelected => 255 - *value,
                };
                let selected = share >= 128;
                let faded = f32::from(fade(share, distance / room, softness));
                // What is too thin for the grid lies on the wrong side of its outline.
                let seen = if selected == (distance >= 0.0) {
                    1.0
                } else {
                    let exact = self.grid.sample(&self.distance, at);
                    let astray = if selected { -exact } else { exact };
                    1.0 - smoothstep(0.5 * cell, 1.5 * cell, astray)
                };
                let faded = f32::from(share) + (faded - f32::from(share)) * seen;
                let faded = faded.round() as u8;
                *value = match self.object {
                    Object::Selected => faded,
                    Object::NotSelected => 255 - faded,
                };
            }
        });
    }
}

#[cfg(test)]
#[path = "rapidroom_edge_feather_tests.rs"]
mod tests;
