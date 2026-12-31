//! Feather that keeps the outline of an AI mask (`edgeFeather` in its parameters).
//!
//! A blur wide enough to be seen would eat thin parts and move outlines. This fades to both sides
//! of the outline instead, further into the object than out of it, because a glow comes from the
//! part outside. It starts from what the mask has just outside the outline, so a soft edge or hair
//! gets no line. Next to a thin part or gap the fade is only as wide as that part, and it narrows
//! towards it, so a finger neither vanishes, glows nor looks cut off.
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
use std::iter::{once, successors};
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
/// How far outside the outline its halo is measured, in cells of the distance grid.
const HALO_CELLS: f32 = 1.0;
/// Sigma of the average of the halo along the outline, per pixel of radius.
const HALO_SMOOTHING: f32 = 0.35;
/// Room in cells of the distance grid from which it can carry a fade. Thinner parts keep their edge.
const THIN_CELLS: f32 = 1.5;
/// Above this sigma, in cells, a blur is made on the coarser grid: it looks the same and is faster.
const WIDE_BLUR: f32 = 4.0;
/// Sigma of the blur that hides the outline's teeth from a wide fade, per pixel of radius.
const OUTLINE_SMOOTHING: f32 = 0.25;
/// How far outside a circle a cell still counts as inside it, relative to the circle's radius.
const OPENING_SLACK: f32 = 0.1;
/// The same for corners and bumps, which don't shrink the room: 0.41 for a right angle.
const CORNER: f32 = 0.5;
/// Radius in mask pixels of the smallest circle that measures a part, and how much larger the next is.
const SMALLEST_DISC: f32 = 1.0;
const DISC_STEP: f32 = 1.19;
/// How fast the room may grow away from a thin part of the object.
const TAPER: f32 = 0.25;
/// How fast it may change anywhere.
const STEEPEST: f32 = 0.5;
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

impl Object {
    /// How much of the object a mask value selects, and back.
    fn share(self, value: u8) -> u8 {
        match self {
            Self::Selected => value,
            Self::NotSelected => 255 - value,
        }
    }
}

fn smoothstep(from: f32, to: f32, x: f32) -> f32 {
    let t = ((x - from) / (to - from)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Fades one pixel. `depth` in the object counts in widths of the fade, `halo` is how much of the
/// surroundings is selected right next to the outline.
fn fade(value: u8, depth: f32, halo: f32) -> u8 {
    let ramp = |depth| smoothstep(-OUTWARD, 1.0, depth);
    // Both sides meet at this value, so the outline shows no line.
    let outline = halo + (1.0 - halo) * ramp(0.0);
    let share = f32::from(value) / 255.0;
    let faded = if value >= 128 {
        share.min(halo + (1.0 - halo) * ramp(depth.max(0.0)))
    } else {
        // Raised at most to a hard edge's fade. Beyond the fade everything keeps its value.
        let beyond = smoothstep(OUTWARD, 1.0, -depth);
        share
            .min(outline + (1.0 - outline) * beyond)
            .max(ramp(depth.min(0.0)))
    };
    (faded * 255.0).round() as u8
}

/// A field on its own grid.
struct Field {
    grid: Grid,
    values: Vec<f32>,
}

impl Field {
    fn at(&self, position: (f32, f32)) -> f32 {
        self.grid.sample(&self.values, position)
    }
}

#[derive(Clone, Copy)]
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

    /// The surroundings' pixels next to the outline: in each cell the sum of their shares and their
    /// number.
    fn halo(&self, mask: &GrayImage, object: Object, distance: &[f32]) -> (Vec<f32>, Vec<f32>) {
        let mask_width = mask.width() as usize;
        let near = HALO_CELLS * self.cell as f32;
        let mut sums = vec![0.0; self.width * self.height];
        let mut counts = sums.clone();
        sums.par_chunks_mut(self.width)
            .zip(counts.par_chunks_mut(self.width))
            .zip(distance.par_chunks(self.width))
            .zip(mask.as_raw().par_chunks(mask_width * self.cell))
            .for_each(|(((sums, counts), distances), rows)| {
                for (x, distance) in distances.iter().enumerate() {
                    if distance.abs() > near {
                        continue;
                    }
                    let columns = x * self.cell..((x + 1) * self.cell).min(mask_width);
                    let (mut sum, mut count) = (0_u32, 0_u32);
                    for row in rows.chunks_exact(mask_width) {
                        for pixel in &row[columns.clone()] {
                            let share = object.share(*pixel);
                            if share < 128 {
                                sum += u32::from(share);
                                count += 1;
                            }
                        }
                    }
                    (sums[x], counts[x]) = (sum as f32 / 255.0, count as f32);
                }
            });
        (sums, counts)
    }

    /// The grid with cells `ROOM_CELL` times as large.
    fn coarser(&self) -> Self {
        Self {
            width: self.width.div_ceil(ROOM_CELL),
            height: self.height.div_ceil(ROOM_CELL),
            cell: self.cell * ROOM_CELL,
        }
    }

    /// `field` blurred by `sigma` cells, on a coarser grid when that can't be seen.
    fn blurred(&self, field: &[f32], sigma: f32) -> Field {
        if sigma <= WIDE_BLUR {
            return Field {
                grid: *self,
                values: blur(field, self.width, self.height, sigma),
            };
        }
        let grid = self.coarser();
        let mut means = vec![0.0; grid.width * grid.height];
        means
            .par_chunks_mut(grid.width)
            .zip(field.par_chunks(self.width * ROOM_CELL))
            .for_each(|(means, rows)| {
                let lines = rows.len() / self.width;
                for (x, mean) in means.iter_mut().enumerate() {
                    let columns = x * ROOM_CELL..((x + 1) * ROOM_CELL).min(self.width);
                    let sum: f32 = rows
                        .chunks_exact(self.width)
                        .flat_map(|row| &row[columns.clone()])
                        .sum();
                    *mean = sum / (columns.len() * lines) as f32;
                }
            });
        let values = blur(&means, grid.width, grid.height, sigma / ROOM_CELL as f32);
        Field { grid, values }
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

/// The way straight to a slanted outline, as a share of the way along the row or column.
fn outline_slant(
    coverage: &[f32],
    width: usize,
    height: usize,
    (x, y): (usize, usize),
    sideways: bool,
) -> f32 {
    let at = |dx: isize, dy: isize| {
        let x = (x as isize + dx).clamp(0, width as isize - 1) as usize;
        let y = (y as isize + dy).clamp(0, height as isize - 1) as usize;
        coverage[y * width + x]
    };
    let slope = |a: [f32; 3], b: [f32; 3]| a[0] - b[0] + 2.0 * (a[1] - b[1]) + a[2] - b[2];
    let across = slope(
        [at(1, -1), at(1, 0), at(1, 1)],
        [at(-1, -1), at(-1, 0), at(-1, 1)],
    );
    let down = slope(
        [at(-1, 1), at(0, 1), at(1, 1)],
        [at(-1, -1), at(0, -1), at(1, -1)],
    );
    let steepest = across.hypot(down);
    // In a thin part the two sides cancel out and say nothing.
    if steepest < 1.0 {
        return 1.0;
    }
    let along = if sideways { across } else { down };
    (along.abs() / steepest).max(0.5_f32.sqrt())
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
            let sides = [
                (x > 0, index.wrapping_sub(1), true),
                (x + 1 < width, index + 1, true),
                (y > 0, index.wrapping_sub(width), false),
                (y + 1 < height, index + width, false),
            ];
            let mut nearest = FAR;
            for (exists, neighbour, sideways) in sides {
                if !exists || inside(neighbour) == here {
                    continue;
                }
                // How much of the two cells is selected says where between them the outline runs.
                let selected = coverage[index] + coverage[neighbour];
                let way = if here { selected - 0.5 } else { 1.5 - selected };
                let slant = outline_slant(coverage, width, height, (x, y), sideways);
                nearest = nearest.min(way.max(0.0) * slant);
            }
            nearest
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

/// How wide the mask's selected and unselected parts are around each cell of a coarser grid: about
/// half their thickness, in mask pixels, up to the widest fade. Measured once and not for each
/// Feather, or a part would flicker while the slider moves.
struct Sizes {
    grid: Grid,
    object: Part,
    surroundings: Part,
}

struct Part {
    holds: Vec<bool>,
    sizes: Vec<f32>,
}

impl Sizes {
    /// From the distances of `fine`, positive on the object. Exact, so half the thickness of a part
    /// is right even where it is thinner than a cell.
    fn of(distance: &[f32], fine: &Grid, widest: f32) -> Self {
        let grid = fine.coarser();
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
        let (object, surroundings) = rayon::join(
            || Part::measure(&object, &grid, widest),
            || Part::measure(&surroundings, &grid, widest),
        );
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
            || self.object.room(&self.grid, radius, true),
            || self.surroundings.room(&self.grid, radius, false),
        );
        let narrower = |(object, gap): (&f32, &f32)| object.min(*gap);
        let mut room: Vec<f32> = object.iter().zip(&surroundings).map(narrower).collect();
        // Steps between neighbours would show as rays in a wide fade.
        let step = STEEPEST * self.grid.cell as f32;
        relax(&mut room, self.grid.width, self.grid.height, step, |_| true);
        room
    }
}

impl Part {
    /// The largest disc whose opening of the part holds the cell. Unlike a medial axis it does not
    /// jump at every bump of an edge. `depth`: the largest distance to the outline in each cell, 0
    /// off the part.
    fn measure(depth: &[f32], grid: &Grid, widest: f32) -> Self {
        let discs: Vec<f32> = successors(Some(SMALLEST_DISC), |disc| Some(disc * DISC_STEP))
            .take_while(|disc| *disc < widest)
            .chain(once(widest))
            .filter(|disc| depth.iter().any(|depth| depth >= disc))
            .collect();
        let sizes = discs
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
        Self {
            holds: depth.iter().map(|depth| *depth > 0.0).collect(),
            sizes,
        }
    }

    /// The part's size, at most `radius`. Off the part, the room of the nearest cell on it.
    /// `tapered`: towards a thin part the room narrows step by step, so what leads to it stays
    /// selected.
    fn room(&self, grid: &Grid, radius: f32, tapered: bool) -> Vec<f32> {
        let (width, height) = (grid.width, grid.height);
        let mut room: Vec<f32> = self.sizes.iter().map(|size| size.min(radius)).collect();
        if tapered {
            // Twice, for paths that bend back.
            for _ in 0..2 {
                let step = TAPER * grid.cell as f32;
                relax(&mut room, width, height, step, |cell| self.holds[cell]);
            }
        }
        spread_from_part(&mut room, &self.holds, width, height);
        blur(&room, width, height, 0.7)
    }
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
    let around = |index: usize| {
        let (x, y) = ((index % width) as isize, (index / width) as isize);
        NEIGHBOURS.into_iter().filter_map(move |(dx, dy, _)| {
            let (nx, ny) = (x + dx, y + dy);
            let exists = nx >= 0 && ny >= 0 && nx < width as isize && ny < height as isize;
            exists.then(|| ny as usize * width + nx as usize)
        })
    };
    let mut next = 0;
    while next < branch.len() {
        for neighbour in around(branch[next]) {
            if room[neighbour] > 0.0 && outside[neighbour] > slack {
                room[neighbour] = 0.0;
                branch.push(neighbour);
            }
        }
        next += 1;
    }
    // The slack of a large circle reaches into the branch. Follow the branch back to its start, or
    // it would look wide there and fade away.
    let mut layer = 0;
    for _ in 0..(slack / cell).ceil() as usize {
        let end = branch.len();
        for index in layer..end {
            for neighbour in around(branch[index]) {
                if room[neighbour] > 0.0 && outside[neighbour] > OPENING_SLACK * cell {
                    room[neighbour] = 0.0;
                    branch.push(neighbour);
                }
            }
        }
        layer = end;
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
    halo: Field,
    room: Vec<f32>,
}

/// The outline of one stored mask, measured once. Moving the slider only fades again.
pub struct Outline {
    pub object: Object,
    size: (u32, u32),
    grid: Grid,
    /// In mask pixels, positive on the object.
    distance: Vec<f32>,
    /// Sums and numbers, see `Grid::halo`.
    halo: (Vec<f32>, Vec<f32>),
    sizes: Sizes,
    /// The room up to `THIN_CELLS`: how well the grid sees each part, whatever the Feather.
    seen: Vec<f32>,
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
        let thin = THIN_CELLS * grid.cell as f32;
        let widest = fade_radius(100.0, mask.dimensions()).max(thin);
        let sizes = Sizes::of(&distance, &grid, widest);
        Some(Self {
            object,
            size: mask.dimensions(),
            halo: grid.halo(mask, object, &distance),
            seen: sizes.room(thin),
            sizes,
            grid,
            distance,
            fitted: Mutex::new(None),
        })
    }

    /// How much of the surroundings is selected right next to the outline, averaged along it.
    fn halo(&self, radius: f32) -> Field {
        let sigma = (HALO_SMOOTHING * radius / self.grid.cell as f32).max(1.0);
        let (mut halo, count) = rayon::join(
            || self.grid.blurred(&self.halo.0, sigma),
            || self.grid.blurred(&self.halo.1, sigma),
        );
        for (halo, count) in halo.values.iter_mut().zip(count.values) {
            *halo = if count > 1.0e-6 { *halo / count } else { 0.0 };
        }
        halo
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
        let ((smooth, halo), room) = rayon::join(
            || {
                rayon::join(
                    || {
                        self.grid
                            .blurred(&self.distance, OUTLINE_SMOOTHING * radius / cell)
                    },
                    || self.halo(radius),
                )
            },
            || self.sizes.room(radius),
        );
        let mut distance = self.distance.clone();
        distance
            .par_chunks_mut(self.grid.width)
            .enumerate()
            .for_each(|(y, row)| {
                for (x, value) in row.iter_mut().enumerate() {
                    // Smoothing would pull the narrow fade of a thin part off that part.
                    let at = ((x as f32 + 0.5) * cell, (y as f32 + 0.5) * cell);
                    let room = self.sizes.grid.sample(&room, at);
                    let wide = smoothstep(0.5 * radius, radius, room);
                    if wide > 0.0 {
                        *value += (smooth.at(at) - *value) * wide;
                    }
                }
            });
        let fitted = Arc::new(Fitted {
            radius,
            distance,
            halo,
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
        let thin = THIN_CELLS * cell;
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
                let room = self.sizes.grid.sample(&fitted.room, at);
                // The grid sees thinner parts now wider, now narrower than they are.
                let mut seen = smoothstep(0.5 * thin, thin, self.sizes.grid.sample(&self.seen, at));
                if seen <= 0.0 {
                    continue;
                }
                let share = self.object.share(*value);
                let selected = share >= 128;
                if selected != (distance >= 0.0) {
                    let exact = self.grid.sample(&self.distance, at);
                    let astray = if selected { -exact } else { exact };
                    seen *= 1.0 - smoothstep(0.5 * cell, 1.5 * cell, astray);
                }
                let faded = f32::from(fade(share, distance / room, fitted.halo.at(at)));
                let faded = f32::from(share) + (faded - f32::from(share)) * seen;
                *value = self.object.share(faded.round() as u8);
            }
        });
    }
}

#[cfg(test)]
#[path = "rapidroom_edge_feather_tests.rs"]
mod tests;
