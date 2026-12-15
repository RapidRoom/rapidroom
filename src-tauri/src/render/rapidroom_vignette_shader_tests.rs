//! Runs the production `vignette_distance` function on a GPU. Run explicitly with
//! `cargo test --lib vignette_shader_tests -- --ignored --nocapture` on a GPU host.

use std::{sync::mpsc, time::Duration};

fn definition(source: &str, kind: &str, name: &str) -> String {
    let start = source.find(&format!("{kind} {name}")).unwrap();
    let brace = start + source[start..].find('{').unwrap();
    let mut depth = 0;
    for (offset, byte) in source[brace..].bytes().enumerate() {
        match byte {
            b'{' => depth += 1,
            b'}' => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            return format!("{}\n", &source[start..=brace + offset]);
        }
    }
    panic!("unterminated {name}");
}

/// Each case is `[x, y, aspect, roundness]`; the result is the shader's distance.
fn run(cases: &[[f32; 4]]) -> Vec<f32> {
    let source = include_str!("../shaders/shader.wgsl");
    let mut shader = definition(source, "fn", "vignette_distance");
    shader.push_str(
        r#"
@group(0) @binding(0) var<storage, read> cases: array<vec4<f32>>;
@group(0) @binding(1) var<storage, read_write> outputs: array<f32>;
@compute @workgroup_size(1) fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let c = cases[id.x];
    outputs[id.x] = vignette_distance(c.xy, c.z, c.w);
}
"#,
    );
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
    eprintln!("Vignette adapter: {:?}", adapter.get_info());
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: None,
        source: wgpu::ShaderSource::Wgsl(shader.into()),
    });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: None,
        layout: None,
        module: &module,
        entry_point: Some("main"),
        compilation_options: Default::default(),
        cache: None,
    });
    let data: &[u8] = bytemuck::cast_slice(cases);
    let input = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: data.len() as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&input, 0, data);
    let size = (cases.len() * 4) as u64;
    let output = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let read = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: input.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: output.as_entire_binding(),
            },
        ],
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(cases.len() as u32, 1, 1);
    }
    encoder.copy_buffer_to_buffer(&output, 0, &read, 0, size);
    queue.submit([encoder.finish()]);
    let slice = read.slice(..);
    let (tx, rx) = mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |r| tx.send(r).unwrap());
    device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(Duration::from_secs(30)),
        })
        .unwrap();
    rx.recv_timeout(Duration::from_secs(30)).unwrap().unwrap();
    let bytes = slice.get_mapped_range().expect("read back shader result");
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| f32::from_le_bytes(*c))
        .collect()
}

#[test]
#[ignore = "requires a GPU adapter; run explicitly during rendering validation"]
fn roundness_changes_the_shape_without_collapsing_the_vignette() {
    // A 3:2 landscape frame: aspect is height / width, uv spans -1..1 on both axes.
    let aspect = 2.0 / 3.0;
    let roundness = [-1.0, -0.5, 0.0, 0.5, 1.0];
    let points = [
        [0.0, 0.0],
        [0.1, 0.1],
        [1.0, 0.0],
        [0.0, 1.0],
        [0.5, 0.5],
        [1.0, 1.0],
    ];
    let cases: Vec<[f32; 4]> = roundness
        .iter()
        .flat_map(|r| points.iter().map(move |p| [p[0], p[1], aspect, *r]))
        .collect();
    let out = run(&cases);
    let at = |r: usize, p: usize| out[r * points.len() + p];
    for r in 0..roundness.len() {
        assert!(at(r, 0).abs() < 1e-6, "centre stays at distance 0 (r={r})");
        assert!(
            (at(r, 2) - 0.5).abs() < 1e-5,
            "the left/right edge keeps distance 0.5 (r={r})"
        );
        assert!(
            at(r, 1) < 0.2 && at(r, 1) < at(r, 4) && at(r, 4) < at(r, 5),
            "distance grows from centre to corner (r={r}): {:?}",
            &out[r * points.len()..(r + 1) * points.len()]
        );
    }
    // Roundness 0 is the unchanged circle in pixels: 0.5 * length((x, aspect * y)).
    for (p, point) in points.iter().enumerate() {
        let expected = 0.5 * (point[0] * point[0] + aspect * aspect * point[1] * point[1]).sqrt();
        assert!((at(2, p) - expected).abs() < 1e-5, "roundness 0, point {p}");
    }
    // Positive roundness stretches toward the frame's aspect: the top/bottom edge reaches 0.5.
    assert!((at(4, 3) - 0.5).abs() < 1e-5);
    assert!(at(3, 3) > at(2, 3) && at(3, 3) < at(4, 3));
    // Negative roundness squares the contours: interior points get closer, corners do not move.
    assert!(at(0, 4) < at(2, 4));
    assert!((at(0, 5) - at(2, 5)).abs() < 1e-5);
}
