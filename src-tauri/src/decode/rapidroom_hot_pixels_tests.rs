//! The hot-pixel repair on synthetic night mosaics (#170): defects of a single
//! photosite go, small lights and fine detail stay.

use rawler::cfa::CFA;
use rawler::decoders::Camera;
use rawler::pixarray::PixU16;
use rawler::rawimage::{BlackLevel, CFAConfig, WhiteLevel};

use super::*;

const W: usize = 96;
const H: usize = 64;
const BLACK: f32 = 512.0;
const WHITE: f32 = 16383.0;
const RED_LED: [f32; 3] = [1.0, 0.05, 0.01];
const WARM_STAR: [f32; 3] = [1.0, 0.9, 0.6];

/// RGGB: even rows and columns are red.
fn color(x: usize, y: usize) -> usize {
    x % 2 + y % 2
}

/// Dark sky with sensor noise, plus `light` (above black) at each photosite.
fn sky(w: usize, h: usize, light: impl Fn(usize, usize) -> f32) -> Vec<u16> {
    let mut seed = 0x2545_f491_u32;
    (0..w * h)
        .map(|i| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let noise = (seed % 41) as f32 - 20.0;
            (BLACK + 60.0 + noise + light(i % w, i / w)).clamp(0.0, WHITE) as u16
        })
        .collect()
}

/// What a point light at `at` puts on photosite (x, y), blurred by the lens with
/// a Gaussian of `blur` photosites. A light centred on a site gives it `peak`.
fn point(at: [f32; 2], blur: f32, peak: f32, tint: [f32; 3]) -> impl Fn(usize, usize) -> f32 {
    let share = move |i: usize, c: f32| {
        let steps = 40;
        (0..steps)
            .map(|k| i as f32 + (k as f32 + 0.5) / steps as f32 - c)
            .map(|d| (-0.5 * (d / blur).powi(2)).exp() / steps as f32)
            .sum::<f32>()
    };
    let full = share(0, 0.5).powi(2);
    move |x, y| peak * share(x, at[0]) * share(y, at[1]) / full * tint[color(x, y)]
}

fn repaired(data: &[u16], w: usize, h: usize) -> Vec<(usize, u16)> {
    let mut camera = Camera::new();
    camera.cfa = CFA::new("RGGB");
    let cfa = RawPhotometricInterpretation::Cfa(CFAConfig::new_from_camera(&camera));
    let mut raw = RawImage::new(
        camera,
        PixU16::new_with(data.to_vec(), w, h),
        1,
        [1.0, 1.0, 1.0, f32::NAN],
        cfa,
        Some(BlackLevel::new(&[BLACK as u16; 4], 2, 2, 1)),
        Some(WhiteLevel::new(vec![WHITE as u32])),
        false,
    );
    repair_hot_pixels(&mut raw);
    let RawImageData::Integer(after) = raw.data else {
        unreachable!()
    };
    (0..w * h)
        .filter(|&i| after[i] != data[i])
        .map(|i| (i, after[i]))
        .collect()
}

fn assert_untouched(what: &str, light: impl Fn(usize, usize) -> f32) {
    let changed = repaired(&sky(W, H, light), W, H);
    assert!(changed.is_empty(), "{what} changed at {changed:?}");
}

#[test]
fn lone_hot_and_dead_photosites_are_repaired() {
    // One defect per colour, on a grey patch bright enough to show a dead site.
    let hot = [(20, 20), (31, 20), (41, 31)];
    let dead = [(60, 20), (71, 20), (81, 31)];
    let data = sky(W, H, |x, y| {
        if hot.contains(&(x, y)) {
            9000.0
        } else if dead.contains(&(x, y)) {
            -3000.0
        } else {
            2000.0
        }
    });
    let changed = repaired(&data, W, H);
    let mut expected: Vec<_> = hot.iter().chain(&dead).map(|&(x, y)| y * W + x).collect();
    expected.sort_unstable();
    assert_eq!(
        changed.iter().map(|&(i, _)| i).collect::<Vec<_>>(),
        expected
    );
    for (i, value) in changed {
        let off = value as f32 - (BLACK + 2060.0);
        assert!(off.abs() <= 20.0, "site {i} became {value}");
    }
}

#[test]
fn stars_and_clipped_lights_stay() {
    // On a red, a green and a blue site, off centre and between sites.
    for at in [
        [40.5, 30.5],
        [41.5, 30.5],
        [41.5, 31.5],
        [40.7, 30.6],
        [41.0, 31.0],
    ] {
        for peak in [1500.0, 6000.0] {
            assert_untouched(
                &format!("star {at:?} {peak}"),
                point(at, 0.5, peak, WARM_STAR),
            );
        }
        assert_untouched(
            &format!("clipped light {at:?}"),
            point(at, 0.6, 60000.0, WARM_STAR),
        );
    }
}

#[test]
fn bright_or_off_centre_red_leds_stay() {
    assert_untouched("clipped LED", point([40.5, 30.5], 0.6, 60000.0, RED_LED));
    assert_untouched(
        "LED between reds",
        point([41.5, 30.5], 0.6, 6000.0, RED_LED),
    );
}

/// The neighbours of a red photosite are green and blue, and hardly see a red
/// light. One that is sharp, not clipped and centred on a red site therefore
/// has the values of a hot pixel with a little noise, and is taken out.
#[test]
#[ignore = "fails today: the repair removes this light"]
fn a_dim_red_led_centred_on_a_red_photosite_stays() {
    for blur in [0.3, 0.5, 0.7] {
        assert_untouched(
            &format!("LED with blur {blur}"),
            point([40.5, 30.5], blur, 6000.0, RED_LED),
        );
    }
}

#[test]
fn fine_detail_stays() {
    let on = |lit: bool| if lit { 5000.0 } else { 300.0 };
    assert_untouched("vertical line", |x, _| on(x == 40));
    assert_untouched("diagonal line", |x, y| on(x == y + 10));
    assert_untouched("line end", |x, y| on(x == 40 && y > 30));
    assert_untouched("edge corner", |x, y| on(x > 40 && y > 30));
    assert_untouched("one-pixel checks", |x, y| on((x + y) % 2 == 0));
}

/// Run on a GPU host with `cargo test --lib hot_pixels -- --ignored gpu_and_cpu`.
#[test]
#[ignore = "requires a wgpu adapter"]
fn gpu_and_cpu_repair_the_same_sites() {
    let (w, h) = (1200, 800);
    // A light or a defect every 12 sites, of every strength, size and position.
    let data = sky(w, h, |x, y| {
        let (cx, cy) = (x / 12, y / 12);
        let k = cx * 7 + cy * 13;
        let (ox, oy) = (cx * 12, cy * 12);
        let peak = [-60.0, 150.0, 900.0, 5000.0, 60000.0][k % 5];
        if k % 3 == 0 {
            return if (x - ox, y - oy) == (5 + k % 2, 6) {
                peak
            } else {
                0.0
            };
        }
        let at = [5.0 + (k % 11) as f32 / 5.0, 5.0 + (k % 7) as f32 / 3.0];
        let tint = [RED_LED, WARM_STAR][k % 2];
        point(at, 0.2 + (k % 9) as f32 / 12.0, peak.abs(), tint)(x - ox + ox % 2, y - oy + oy % 2)
    });
    let cpu = repaired(&data, w, h);
    assert!(cpu.len() > 500, "only {} repairs", cpu.len());

    let mut offsets: Vec<_> = (-REACH..=REACH)
        .flat_map(|dy| (-REACH..=REACH).map(move |dx| (dx, dy)))
        .filter(|&d| d != (0, 0))
        .collect();
    offsets.sort_by_key(|&(dx, dy)| dx * dx + dy * dy);
    let sensor = Sensor {
        data: &data,
        stride: w,
        period: [2, 2],
        sites: (0..4)
            .map(|k| Site {
                black: BLACK,
                same: offsets
                    .iter()
                    .filter(|&&(dx, dy)| {
                        let (x, y) = (4 + k % 2usize, 4 + k / 2);
                        color(x.wrapping_add_signed(dx), y.wrapping_add_signed(dy)) == color(x, y)
                    })
                    .map(|&(dx, dy)| (dy * w as isize + dx, BLACK))
                    .collect(),
            })
            .collect(),
        floor: (WHITE - BLACK) * FLOOR,
        clip: (WHITE - BLACK) * CLIP,
    };
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
    eprintln!("Hot-pixel adapter: {:?}", adapter.get_info());
    let limits = adapter.limits();
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_limits: limits.clone(),
        ..Default::default()
    }))
    .unwrap();
    let gpu = DecodeGpu {
        device: Arc::new(device),
        queue: Arc::new(queue),
        limits,
        adapter: "test".into(),
    };
    let area = [MARGIN, w - MARGIN, MARGIN, h - MARGIN];
    let mut found = with_kernels(&gpu.device, |kernels| {
        detect_gpu(kernels, &gpu, &sensor, area, h)
    })
    .unwrap()
    .expect("the GPU path took the mosaic");
    found.sort_unstable();
    eprintln!("{} repairs on both", found.len());
    assert_eq!(found, cpu);
}
