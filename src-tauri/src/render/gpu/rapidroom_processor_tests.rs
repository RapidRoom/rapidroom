use super::*;
use crate::app::test_support::sample_values;
use image::{DynamicImage, ImageBuffer, Luma, Rgb};

fn uploaded_halves(img: &DynamicImage) -> Vec<f16> {
    let width = img.width() as usize;
    let mut halves = vec![f16::ZERO; width * 4 * img.height() as usize];
    match img {
        DynamicImage::ImageRgba32F(buffer) => {
            crate::render::gpu::compute::convert_rows_to_halves(
                buffer.as_raw(),
                4,
                width,
                &mut halves,
            );
        }
        DynamicImage::ImageRgb32F(buffer) => {
            crate::render::gpu::compute::convert_rows_to_halves(
                buffer.as_raw(),
                3,
                width,
                &mut halves,
            );
        }
        other => {
            if other.color().has_alpha() {
                crate::render::gpu::compute::convert_rows_to_halves(
                    other.to_rgba32f().as_raw(),
                    4,
                    width,
                    &mut halves,
                );
            } else {
                crate::render::gpu::compute::convert_rows_to_halves(
                    other.to_rgb32f().as_raw(),
                    3,
                    width,
                    &mut halves,
                );
            }
        }
    }
    halves
}

#[test]
fn parsed_cube_domain_reaches_render_adjustments() {
    // Reference check for the .cube DOMAIN_MIN/MAX headers (change record
    // 217): the renderer must forward the authored input range to the GPU
    // uniforms. The upstream sync dropped this wiring once already.
    let cube = b"LUT_3D_SIZE 2\nDOMAIN_MIN -1.0 0.0 2.0\nDOMAIN_MAX 1.0 4.0 6.0\n0 0 0\n1 0 0\n0 1 0\n1 1 0\n0 0 1\n1 0 1\n0 1 1\n1 1 1\n";
    let lut =
        crate::adjustments::lut_processing::parse_lut_bytes("domain-probe.cube", cube).unwrap();
    let mut adjustments = AllAdjustments::default();
    apply_lut_domain(&mut adjustments, &lut);
    assert_eq!(adjustments.global.lut_domain_min, [-1.0, 0.0, 2.0, 0.0]);
    assert_eq!(adjustments.global.lut_domain_max, [1.0, 4.0, 6.0, 0.0]);

    let unit_cube = b"LUT_3D_SIZE 2\n0 0 0\n1 0 0\n0 1 0\n1 1 0\n0 0 1\n1 0 1\n0 1 1\n1 1 1\n";
    let unit =
        crate::adjustments::lut_processing::parse_lut_bytes("unit-probe.cube", unit_cube).unwrap();
    let mut adjustments = AllAdjustments::default();
    apply_lut_domain(&mut adjustments, &unit);
    assert_eq!(adjustments.global.lut_domain_min, [0.0; 4]);
    assert_eq!(adjustments.global.lut_domain_max, [1.0, 1.0, 1.0, 0.0]);
}

#[test]
#[ignore = "requires a GPU adapter"]
fn sony_lens_gpu_warp_matches_darktable_md_v1_ramp() {
    use crate::render::source::{RenderSource, SourceTransform};
    let size = (16, 12);
    let image = DynamicImage::ImageRgb32F(ImageBuffer::from_fn(size.0, size.1, |x, y| {
        Rgb([x as f32 / 16.0, y as f32 / 12.0, 0.25])
    }));
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
    let context = GpuContext {
        limits: device.limits(),
        backend: adapter.get_info().backend,
        instance,
        adapter,
        device: Arc::new(device),
        queue: Arc::new(queue),
        display: Default::default(),
        pending_surface_size: Default::default(),
        viewer_display: Default::default(),
        pipelines: Default::default(),
        compute: Default::default(),
        motion_blur: Arc::new(std::sync::OnceLock::new()),
    };
    let input = crate::render::gpu::compute::upload_image(&context, &image);
    let adjustments = serde_json::Value::Null;
    let geometry = |table, sony_knots| crate::render::geometry::GeometryParams {
        sony_distortion: Some(table),
        sony_knots,
        ..Default::default()
    };
    let render_knots = |table, knots| {
        let source = RenderSource::new(
            &image,
            0,
            &adjustments,
            SourceTransform {
                warp: Some(geometry(table, knots)),
                ..Default::default()
            },
        );
        let output = source.render(&context, &input).unwrap();
        read_texture_data_roi(
            &context.device,
            &context.queue,
            &output.texture,
            wgpu::Origin3d::ZERO,
            wgpu::Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
            8,
        )
        .unwrap()
    };
    let render = |table| render_knots(table, 16);

    let varied = render(std::array::from_fn(|i| i as i16 * 128));
    let offset = ((6 * size.0 + 12) * 8) as usize;
    let red = f16::from_le_bytes(varied[offset..offset + 2].try_into().unwrap()).to_f32();
    // Metadata-v1 reference at (12,6), allowing for RGBA16F rounding.
    assert!((red - 0.734_210_55).abs() <= 0.0005, "red = {red}");
    let original = uploaded_halves(&image);
    for sample in [-1024, 1024] {
        assert_eq!(
            render([sample; 16]),
            bytemuck::cast_slice::<_, u8>(&original)
        );
    }

    let crop: [i16; 16] = std::array::from_fn(|i| if i < 11 { i as i16 * 192 } else { 0 });
    let gpu = render_knots(crop, 11);
    let cpu = crate::render::geometry::warp_image_geometry(&image, geometry(crop, 11)).to_rgb32f();
    for (x, y) in [(12, 6), (15, 11), (2, 9)] {
        let offset = ((y * size.0 + x) * 8) as usize;
        let red = f16::from_le_bytes(gpu[offset..offset + 2].try_into().unwrap()).to_f32();
        let expected = cpu.get_pixel(x, y)[0];
        assert!(
            (red - expected).abs() <= 0.0005,
            "({x},{y}) {red} vs {expected}"
        );
    }
}

const W: u32 = 29;
const H: u32 = 31;

fn serial_reference(img: &DynamicImage) -> Vec<f16> {
    img.to_rgba32f()
        .into_raw()
        .into_iter()
        .map(f16::from_f32)
        .collect()
}

fn assert_same_bits(img: &DynamicImage) {
    let expected: Vec<u16> = serial_reference(img).iter().map(|v| v.to_bits()).collect();
    let actual: Vec<u16> = uploaded_halves(img).iter().map(|v| v.to_bits()).collect();
    assert_eq!(expected, actual);
}

#[test]
fn to_rgba_f16_matches_serial_conversion_for_rgba_f32() {
    let values = sample_values((W * H * 4) as usize);
    assert_same_bits(&DynamicImage::ImageRgba32F(
        ImageBuffer::from_raw(W, H, values).unwrap(),
    ));
}

#[test]
fn to_rgba_f16_matches_serial_conversion_for_rgb_f32() {
    let values = sample_values((W * H * 3) as usize);
    assert_same_bits(&DynamicImage::ImageRgb32F(
        ImageBuffer::from_raw(W, H, values).unwrap(),
    ));
}

#[test]
fn to_rgba_f16_matches_serial_conversion_for_integer_formats() {
    assert_same_bits(&DynamicImage::ImageRgb8(ImageBuffer::from_fn(
        W,
        H,
        |x, y| Rgb([(x * 5) as u8, (y * 9) as u8, 200]),
    )));
    assert_same_bits(&DynamicImage::ImageLuma16(ImageBuffer::from_fn(
        W,
        H,
        |x, y| Luma([(x * y * 71) as u16]),
    )));
}

type Needs = bool;
const NONE: Needs = false;
const SHARPEN: Needs = true;

fn with_masks(mask_count: u32) -> AllAdjustments {
    AllAdjustments {
        mask_count,
        ..Default::default()
    }
}

fn needs(a: &AllAdjustments) -> Needs {
    need_sharpness_blur(a)
}

#[test]
fn blur_needs_matches_shader_consumers() {
    type Set = fn(&mut AllAdjustments, f32);
    // Every field that turns on a blur read in shader.wgsl, set globally and
    // only inside the last active mask, plus fields that must not.
    let table: &[(&str, Set, Needs)] = &[
        ("sharpness", |a, v| a.global.sharpness = v, SHARPEN),
        (
            "mask sharpness",
            |a, v| a.mask_adjustments[2].sharpness = v,
            SHARPEN,
        ),
        ("shadows", |a, v| a.global.shadows = v, NONE),
        (
            "mask shadows",
            |a, v| a.mask_adjustments[2].shadows = v,
            NONE,
        ),
        ("blacks", |a, v| a.global.blacks = v, NONE),
        ("mask blacks", |a, v| a.mask_adjustments[2].blacks = v, NONE),
        ("clarity", |a, v| a.global.clarity = v, NONE),
        (
            "mask clarity",
            |a, v| a.mask_adjustments[2].clarity = v,
            NONE,
        ),
        ("centré", |a, v| a.global.centré = v, NONE),
        ("halation", |a, v| a.global.halation_amount = v, NONE),
        (
            "mask halation",
            |a, v| a.mask_adjustments[2].halation_amount = v,
            NONE,
        ),
        ("structure", |a, v| a.global.structure = v, NONE),
        (
            "mask structure",
            |a, v| a.mask_adjustments[2].structure = v,
            NONE,
        ),
        ("glow", |a, v| a.global.glow_amount = v, NONE),
        (
            "mask glow",
            |a, v| a.mask_adjustments[2].glow_amount = v,
            NONE,
        ),
        ("dehaze", |a, v| a.global.dehaze = v, NONE),
        ("mask dehaze", |a, v| a.mask_adjustments[2].dehaze = v, NONE),
        ("highlights", |a, v| a.global.highlights = v, NONE),
        (
            "mask highlights",
            |a, v| a.mask_adjustments[2].highlights = v,
            NONE,
        ),
        ("contrast", |a, v| a.global.contrast = v, NONE),
        (
            "mask contrast",
            |a, v| a.mask_adjustments[2].contrast = v,
            NONE,
        ),
        ("whites", |a, v| a.global.whites = v, NONE),
        ("mask whites", |a, v| a.mask_adjustments[2].whites = v, NONE),
        ("exposure", |a, v| a.global.exposure = v, NONE),
        (
            "sharpness threshold",
            |a, v| a.global.sharpness_threshold = v,
            NONE,
        ),
        ("flare", |a, v| a.global.flare_amount = v, NONE),
        ("luma nr", |a, v| a.global.luma_noise_reduction = v, NONE),
    ];
    for &(name, set, expected) in table {
        for v in [1.0, -1.0, 0.001] {
            let mut a = with_masks(3);
            set(&mut a, v);
            assert_eq!(needs(&a), expected, "{name} = {v}");
        }
        let mut a = with_masks(3);
        set(&mut a, 0.0);
        assert_eq!(needs(&a), NONE, "{name} = 0");
    }
}

#[test]
fn blur_needs_combines_global_and_masks() {
    assert_eq!(needs(&AllAdjustments::default()), NONE);
    let mut grain = AllAdjustments::default();
    grain.global.grain_softness = 0.5;
    assert!(needs(&grain));

    let mut a = with_masks(2);
    a.global.halation_amount = 0.5;
    a.mask_adjustments[1].glow_amount = 0.5;
    assert_eq!(needs(&a), NONE);

    // Global and mask values can cancel in the shader only where the mask's
    // influence is 1, so the blur still has to run.
    let mut a = with_masks(1);
    a.global.sharpness = 0.5;
    a.mask_adjustments[0].sharpness = -0.5;
    assert_eq!(needs(&a), SHARPEN);

    // Masks at or beyond mask_count are not read by the shader.
    let mut a = with_masks(2);
    a.mask_adjustments[2].structure = 1.0;
    a.mask_adjustments[31].sharpness = 1.0;
    assert_eq!(needs(&a), NONE);
}

#[test]
fn display_texture_allocation_tracks_frame_size_and_shrinks_oversized_buffers() {
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let max_dim = 16384;

    // First allocation for a 1920x1280 preview rounds up to 512 px steps (2048x1536),
    // giving growth headroom without allocating full processor dimensions.
    let preview = display_texture_allocation(None, format, 1920, 1280, max_dim);
    assert_eq!(preview, Some((2048, 1536)));

    // Reused for same, slightly larger (within 512 px headroom), or tiny frames.
    assert_eq!(
        display_texture_allocation(Some((format, 2048, 1536)), format, 1920, 1280, max_dim),
        None
    );
    assert_eq!(
        display_texture_allocation(Some((format, 2048, 1536)), format, 2040, 1500, max_dim),
        None
    );
    assert_eq!(
        display_texture_allocation(Some((format, 512, 512)), format, 4, 4, max_dim),
        None
    );

    // An oversized 9728x6400 texture shrinks back down for a 1920x1280 frame (>4x area).
    let shrunk =
        display_texture_allocation(Some((format, 9728, 6400)), format, 1920, 1280, max_dim);
    assert_eq!(shrunk, Some((2048, 1536)));

    // Format change or growth beyond headroom triggers reallocation in 512 px steps.
    assert_eq!(
        display_texture_allocation(
            Some((format, 2048, 1536)),
            wgpu::TextureFormat::Rgba16Float,
            1920,
            1280,
            max_dim
        ),
        Some((2048, 1536))
    );
    assert_eq!(
        display_texture_allocation(Some((format, 2048, 1536)), format, 2400, 1600, max_dim),
        Some((2560, 2048))
    );
}

#[test]
#[ignore = "requires a GPU adapter"]
fn display_textures_stay_preview_sized_on_a_full_resolution_processor() {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
    let max_dim = device.limits().max_texture_dimension_2d;
    let context = GpuContext {
        limits: device.limits(),
        backend: adapter.get_info().backend,
        instance,
        adapter,
        device: Arc::new(device),
        queue: Arc::new(queue),
        display: Default::default(),
        pending_surface_size: Default::default(),
        viewer_display: Default::default(),
        pipelines: Default::default(),
        compute: Default::default(),
        motion_blur: Arc::new(std::sync::OnceLock::new()),
    };
    let proc_w = 9728u32.min(max_dim);
    let proc_h = 6400u32.min(max_dim);
    let processor = GpuProcessor::new(context, proc_w, proc_h).unwrap();
    let textures = processor.display_textures(wgpu::TextureFormat::Rgba8Unorm, 1920, 1280);
    assert!(textures.width <= 2048 && textures.height <= 1536);
    assert_eq!(textures.output_texture.width(), textures.width);
    assert_eq!(textures.output_texture.height(), textures.height);
}
