use super::*;
use crate::decode::camera_match::ColorMatch;
use std::{sync::mpsc, time::Duration};

/// The match of a real photo in which AgX showed dark orange fur olive (#1010).
fn look() -> CameraMatch {
    CameraMatch {
        basic: ColorMatch {
            exposure: 0.9017813,
            matrix: [
                [0.9550435, 0.0011513159, 0.0086638015],
                [0.006220573, 1.0096618, 0.0049675223],
                [0.03873595, -0.010813106, 0.98636866],
            ],
        },
        agx: ColorMatch {
            exposure: 0.9073144,
            matrix: [
                [0.6845235, -0.043816216, -0.18205926],
                [0.04845253, 0.9121097, -0.15808658],
                [0.26702395, 0.13170655, 1.3401458],
            ],
        },
        curve: [
            0.008088607,
            0.008983252,
            0.009660555,
            0.016239144,
            0.030822605,
            0.060039625,
            0.12098768,
            0.22630492,
            0.39987543,
            0.61646694,
            0.81854993,
            0.98004246,
            0.9955252,
            1.0,
            1.0,
            1.0,
        ],
    }
}

const DARK_ORANGE: Vec3 = Vec3::new(0.030, 0.014, 0.006);

fn standard(look: &CameraMatch, scene: Vec3) -> Vec3 {
    (hue_matrix(look) * scene).map(|c| look.encoded(c))
}

fn hue_error(a: Vec3, b: Vec3) -> f32 {
    let turn = rgb_to_hsv(a).x - rgb_to_hsv(b).x;
    (turn - turn.round()).abs() * 360.0
}

#[test]
fn dark_orange_keeps_the_camera_hue_and_the_agx_tone() {
    let look = look();
    let agx_only = agx().tonemap(look.agx.apply(DARK_ORANGE));
    let camera = standard(&look, DARK_ORANGE);
    let shown = agx_display(&look, &hue_matrix(&look), DARK_ORANGE);
    assert!(hue_error(agx_only, camera) > 10.0, "{agx_only} {camera}");
    assert!(hue_error(shown, camera) < 0.1, "{shown} {camera}");
    assert!((shown.max_element() - agx_only.max_element()).abs() < 1.0e-5);
    assert!((shown.min_element() - agx_only.min_element()).abs() < 1.0e-5);
}

#[test]
fn neutral_colours_and_highlights_stay_as_agx_makes_them() {
    let look = look();
    for scene in [
        Vec3::splat(0.02),
        Vec3::splat(0.18),
        Vec3::new(9.0, 5.0, 3.0),
    ] {
        let shown = agx_display(&look, &hue_matrix(&look), scene);
        assert_eq!(shown, agx().tonemap(look.agx.apply(scene)), "{scene}");
    }
}

#[test]
fn a_black_and_white_look_stays_black_and_white() {
    let mut look = look();
    for color in [&mut look.basic, &mut look.agx] {
        color.matrix = [[0.3; 3], [0.5; 3], [0.2; 3]];
    }
    let shown = agx_display(&look, &hue_matrix(&look), DARK_ORANGE);
    assert_eq!(shown, agx().tonemap(look.agx.apply(DARK_ORANGE)));
    assert!(
        shown.max_element() - shown.min_element() < 1.0e-3,
        "{shown}"
    );
}

pub(crate) fn definition(source: &str, kind: &str, name: &str) -> String {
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

fn list(values: &[f32]) -> String {
    let values: Vec<String> = values.iter().map(|v| format!("{v:?}")).collect();
    values.join(", ")
}

/// `camera_transform` of the production shader, with AgX on and with it off.
fn run(look: &CameraMatch, cases: &[[f32; 4]]) -> Vec<[f32; 4]> {
    let source = concat!(
        include_str!("../shaders/color.wgsl"),
        include_str!("../shaders/shader.wgsl")
    );
    let mut shader = agx().shader_constants();
    shader.push_str(&crate::decode::camera_match::shader_constants());
    shader.push_str(&shader_constants());
    shader.push_str(&crate::render::hdr::shader_constants());
    shader.push_str(&definition(source, "struct", "CameraMatchSettings"));
    let mat = |m: Mat3| format!("mat3x3<f32>({})", list(&m.to_cols_array()));
    let knots: Vec<String> = look
        .curve
        .chunks(4)
        .map(|k| format!("vec4<f32>({})", list(k)))
        .collect();
    shader.push_str(&format!(
        r#"
const F_AGX: u32 = 1u;
struct Global {{ camera_match: CameraMatchSettings, hdr_headroom: f32, tonemapper_mode: u32, }}
struct Adjustments {{ global: Global, }}
var<private> adjustments: Adjustments;
fn has_feature(feature: u32) -> bool {{ return true; }}
fn camera_is_grey() -> bool {{ return false; }}
fn settings(agx: bool) -> Global {{
    let matrix = select_matrix(agx);
    return Global(CameraMatchSettings(matrix, {}, array<vec4<f32>, 4>({}), 1u, 1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0), 1.0, u32(agx));
}}
fn select_matrix(agx: bool) -> mat3x3<f32> {{
    if (agx) {{ return {}; }}
    return {};
}}
@group(0) @binding(0) var<storage, read> cases: array<vec4<f32>>;
@group(0) @binding(1) var<storage, read_write> outputs: array<vec4<f32>>;
@compute @workgroup_size(1) fn main(@builtin(global_invocation_id) id: vec3<u32>) {{
    let c = cases[id.x];
    adjustments.global = settings(c.a == 1.0);
    outputs[id.x] = vec4<f32>(camera_transform(c.rgb), 1.0);
}}
"#,
        mat(hue_matrix(look)),
        knots.join(", "),
        mat(Mat3::from_cols_array_2d(&look.agx.matrix)),
        mat(Mat3::from_cols_array_2d(&look.basic.matrix)),
    ));
    for name in [
        "linear_to_srgb_extended",
        "rgb_to_hsv",
        "hsv_to_rgb",
        "agx_sigmoid",
        "agx_curve",
        "agx_gamut_luminance",
        "agx_compress_gamut",
        "hdr_soft_clip",
        "display_encode",
        "agx_display_linear",
        "agx_tonemap",
        "agx_full_transform",
        "camera_knot",
        "camera_tone",
        "camera_hue",
        "camera_transform",
    ] {
        shader.push_str(&definition(source, "fn", &format!("{name}(")));
    }
    dispatch(shader, cases)
}

/// Runs `main` once per case; it reads `cases` (binding 0) and writes `outputs` (binding 1).
pub(crate) fn dispatch(shader: String, cases: &[[f32; 4]]) -> Vec<[f32; 4]> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
    eprintln!("Camera hue adapter: {:?}", adapter.get_info());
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
    let size = (cases.len() * 16) as u64;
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
        .as_chunks::<16>()
        .0
        .iter()
        .map(|c| {
            std::array::from_fn(|i| f32::from_le_bytes(c[i * 4..i * 4 + 4].try_into().unwrap()))
        })
        .collect()
}

#[test]
#[ignore = "requires a GPU adapter; run explicitly during rendering validation"]
fn the_shader_shows_the_same_colours() {
    let look = look();
    let mut cases = Vec::new();
    for agx in [1.0, 0.0] {
        for level in [0.002, 0.01, 0.04, 0.18, 0.5, 2.0] {
            for color in [
                [1.0, 1.0, 1.0],
                [1.0, 0.45, 0.2],
                [1.0, 0.8, 0.3],
                [0.4, 1.0, 0.3],
                [0.3, 0.9, 1.0],
                [0.2, 0.3, 1.0],
                [1.0, 0.3, 0.8],
                [1.0, 0.97, 0.95],
            ] {
                cases.push([color[0] * level, color[1] * level, color[2] * level, agx]);
            }
        }
    }
    let hue = hue_matrix(&look);
    for (case, shader) in cases.iter().zip(run(&look, &cases)) {
        let scene = Vec3::from_slice(case);
        let expected = if case[3] == 1.0 {
            agx_display(&look, &hue, scene)
        } else {
            look.basic.apply(scene).map(|c| look.encoded(c))
        };
        let worst = (Vec3::from_slice(&shader) - expected).abs().max_element();
        assert!(worst < 2.0e-3, "{case:?}: {shader:?} {expected}");
    }
}
