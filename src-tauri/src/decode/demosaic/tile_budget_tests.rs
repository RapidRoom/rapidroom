//! The GPU demosaic splits the mosaic into tiles whose size follows the scratch
//! budget. Every budget must give the same pixels, so the budget only trades
//! memory for speed. Run on a GPU host (holding the GPU lock on a shared
//! machine) with
//! `cargo test --lib tile_budget_tests -- --ignored --nocapture`.

use std::sync::Arc;

use rawler::RawImageData;
use rawler::imgop::{Dim2, Point, Rect};
use rayon::prelude::*;

use super::{Mosaic, Pattern, markesteijn_hexagons, with_kernels};
use crate::decode::develop::Finish;
use crate::render::gpu::context::DecodeGpu;

const BAYER: [[u8; 2]; 2] = [[0, 1], [1, 2]];
const XTRANS: [[u8; 6]; 6] = [
    [1, 1, 0, 1, 1, 2],
    [1, 1, 2, 1, 1, 0],
    [2, 0, 1, 0, 2, 1],
    [1, 1, 2, 1, 1, 0],
    [1, 1, 0, 1, 1, 2],
    [0, 2, 1, 2, 0, 1],
];
const WHITE: f32 = 16383.0;

fn gpu() -> DecodeGpu {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
    eprintln!("Demosaic tile-budget adapter: {:?}", adapter.get_info());
    let limits = adapter.limits();
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_limits: limits.clone(),
        ..Default::default()
    }))
    .unwrap();
    DecodeGpu {
        device: Arc::new(device),
        queue: Arc::new(queue),
        limits,
        adapter: "test".into(),
    }
}

// Gradients, hard edges, clipped highlights and noise, so every demosaic
// stage has detail to work on across tile seams.
fn mosaic_samples(w: usize, h: usize) -> Vec<u16> {
    let mut seed = 0x2545_f491_u32;
    (0..w * h)
        .map(|i| {
            let (x, y) = (i % w, i / w);
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let noise = (seed % 400) as f32;
            let base = 600.0 + (x as f32 / w as f32) * 9000.0 + (y as f32 / h as f32) * 3000.0;
            let edge = if (x / 37 + y / 53) % 2 == 0 {
                2500.0
            } else {
                0.0
            };
            let clip = if (x as i64 - 700).pow(2) + (y as i64 - 400).pow(2) < 90 * 90 {
                WHITE
            } else {
                0.0
            };
            (base + edge + noise + clip).min(WHITE) as u16
        })
        .collect()
}

fn render(
    gpu: &DecodeGpu,
    data: &RawImageData,
    w: usize,
    h: usize,
    xtrans: bool,
    budget: u64,
) -> Vec<u32> {
    let colors: [[u8; 6]; 6] = std::array::from_fn(|y| {
        std::array::from_fn(|x| {
            if xtrans {
                XTRANS[y][x]
            } else {
                BAYER[y % 2][x % 2]
            }
        })
    });
    let (hex, solitary) = if xtrans {
        markesteijn_hexagons(&colors).unwrap()
    } else {
        Default::default()
    };
    let domain = Rect::new(Point::new(0, 0), Dim2::new(w, h));
    let mosaic = Mosaic {
        data,
        stride: w,
        domain,
        pattern: if xtrans {
            Pattern::XTrans
        } else {
            Pattern::Bayer
        },
        colors,
        hex,
        solitary,
        black: [512.0; 4],
        scale: 1.0 / (WHITE - 512.0),
        wb: [2.1, 1.0, 1.6],
        noise: 0.0,
    };
    let finish = Finish {
        camera: None,
        orientation: rawler::Orientation::Normal,
        denoise: 0.0,
        floor: [0.0; 3],
        lateral_ca: None,
    };
    let image = with_kernels(&gpu.device, |kernels| {
        mosaic.run(kernels, gpu, domain, &finish, budget)
    })
    .unwrap()
    .finish();
    image.as_raw().iter().map(|v| v.to_bits()).collect()
}

fn assert_budget_invariant(xtrans: bool) {
    let (w, h) = (1203, 917);
    let data = RawImageData::Integer(mosaic_samples(w, h));
    let gpu = gpu();
    // 320 MiB (the production budget) is one tile here; 128 MiB and 4 MiB cut
    // the image into a few and into dozens of tiles with odd edges.
    let reference = render(&gpu, &data, w, h, xtrans, 320 << 20);
    for budget in [128 << 20, 4 << 20] {
        let tiled = render(&gpu, &data, w, h, xtrans, budget);
        let differ = reference.iter().zip(&tiled).filter(|(a, b)| a != b).count();
        assert_eq!(
            differ, 0,
            "{differ} values differ at a {budget} byte budget"
        );
    }
}

#[test]
#[ignore = "needs a GPU"]
fn bayer_demosaic_is_identical_for_every_tile_budget() {
    assert_budget_invariant(false);
}

#[test]
#[ignore = "needs a GPU"]
fn xtrans_demosaic_is_identical_for_every_tile_budget() {
    assert_budget_invariant(true);
}

// A decode on a rayon worker that waited for rayon with the kernels locked could be handed another
// decode, which locked them again: every decode hung. It takes at least three workers.
#[test]
#[ignore = "needs a GPU"]
fn decodes_on_rayon_workers_do_not_wait_for_each_other_forever() {
    let (w, h) = (1203, 917);
    let data = RawImageData::Integer(mosaic_samples(w, h));
    let gpu = gpu();
    let reference = render(&gpu, &data, w, h, false, 320 << 20);
    let (done, finished) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(4)
            .build()
            .unwrap();
        let same = pool.install(|| {
            (0..200).into_par_iter().all(|_| {
                // Work outside the lock, so that the workers take pieces from each other.
                let sum: u64 = (0..4_000_000u64).into_par_iter().map(|v| v ^ 1).sum();
                sum > 0 && render(&gpu, &data, w, h, false, 320 << 20) == reference
            })
        });
        let _ = done.send(same);
    });
    let same = finished.recv_timeout(std::time::Duration::from_secs(120));
    assert_eq!(same, Ok(true), "the decodes hung or differ");
}
