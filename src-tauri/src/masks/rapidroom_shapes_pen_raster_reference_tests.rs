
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
