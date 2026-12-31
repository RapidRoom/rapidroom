use super::*;
use half::f16;
use image::{DynamicImage, Rgb, Rgb32FImage};
use std::sync::Arc;

pub(crate) fn gpu() -> GpuContext {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .unwrap();
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_limits: adapter.limits(),
        required_features: adapter.features()
            & wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES,
        ..Default::default()
    }))
    .unwrap();
    GpuContext {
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
        motion_blur: Default::default(),
    }
}

fn render(context: &GpuContext, image: &DynamicImage, is_raw: bool, color: f32) -> Vec<[f32; 3]> {
    let size = (image.width(), image.height());
    let input = compute::upload_image(context, image);
    let mut adjustments = AllAdjustments::default();
    adjustments.global.color_noise_reduction = color;
    let denoise = Denoise::new(&adjustments, 0).unwrap();
    let profile = estimate(context, &input.view, size, is_raw).unwrap();
    let masks = context
        .device
        .create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d::default(),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: Some(wgpu::TextureViewDimension::D2Array),
        })
        .create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
    let row = (size.0 * 8).next_multiple_of(256);
    let buffer = context.device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: (row * size.1) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    compute::encode(context, |enc| {
        let scale = size.0.min(size.1) as f32 / 1080.0;
        let out = denoise.encode(enc, &input.view, size, scale, is_raw, &masks, &profile);
        enc.encoder.copy_texture_to_buffer(
            out.texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: None,
                },
            },
            out.texture.size(),
        );
    })
    .unwrap();
    read_buffer(context, &buffer, |bytes| {
        let pixels: &[[f16; 4]] = bytemuck::cast_slice(bytes);
        pixels
            .chunks_exact(row as usize / 8)
            .flat_map(|line| &line[..size.0 as usize])
            .map(|p| [p[0].to_f32(), p[1].to_f32(), p[2].to_f32()])
            .collect()
    })
    .unwrap()
}

/// Largest and mean squared difference from `clean` after colour noise reduction.
fn change(
    context: &GpuContext,
    image: &Rgb32FImage,
    clean: &Rgb32FImage,
    color: f32,
) -> (f32, f32) {
    let out = render(
        context,
        &DynamicImage::ImageRgb32F(image.clone()),
        false,
        color,
    );
    let off = out
        .as_flattened()
        .iter()
        .zip(clean.iter())
        .map(|(a, b)| (a - b).abs());
    (
        off.clone().fold(0.0, f32::max),
        off.map(|d| d * d).sum::<f32>() / clean.len() as f32,
    )
}

/// Even grey with fine colour stripes of equal brightness, as in a graphic or screenshot.
fn stripes() -> Rgb32FImage {
    Rgb32FImage::from_fn(1024, 768, |x, y| {
        let wave = match (x / 256 + y / 256) % 2 {
            0 => 0.024 * (x as f32 * std::f32::consts::TAU / 16.0).sin(),
            _ => 0.0,
        };
        let blue = 0.5 + wave / 0.565;
        Rgb([0.5, (0.5 - 0.2126 * 0.5 - 0.0722 * blue) / 0.7152, blue])
    })
}

#[test]
#[ignore = "requires a GPU adapter"]
fn color_noise_reduction_leaves_a_noise_free_picture_alone() {
    let context = gpu();
    let clean = stripes();
    for color in [0.5, 1.0] {
        let (max, _) = change(&context, &clean, &clean, color);
        assert!(
            max < 1.0 / 255.0,
            "color {color}: off by {}/255",
            max * 255.0
        );
    }
}

#[test]
#[ignore = "requires a GPU adapter"]
fn color_noise_reduction_still_works_on_faint_noise() {
    let context = gpu();
    let clean = Rgb32FImage::from_pixel(1024, 768, Rgb([0.5, 0.45, 0.4]));
    let mut seed = 1u32;
    let mut noisy = clean.clone();
    for v in noisy.iter_mut() {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        *v += ((seed >> 8) as f32 / 16777216.0 - 0.5) * 2.0 / 255.0;
    }
    let before = noisy
        .iter()
        .zip(clean.iter())
        .map(|(a, b)| (a - b).powi(2))
        .sum::<f32>()
        / clean.len() as f32;
    let (_, after) = change(&context, &noisy, &clean, 0.5);
    assert!(after < 0.6 * before, "{before} -> {after}");
}
