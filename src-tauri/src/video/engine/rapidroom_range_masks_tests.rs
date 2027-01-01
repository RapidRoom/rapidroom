use super::*;
use serde_json::json;

fn sub_mask(mode: &str, invert: bool, opacity: f32) -> SubMask {
    serde_json::from_value(json!({
        "id": "s", "type": "luminance", "visible": true, "invert": invert,
        "opacity": opacity, "mode": mode, "parameters": {}
    }))
    .unwrap()
}

#[test]
fn the_first_component_always_adds_and_later_ones_keep_their_mode() {
    for (mode, blend) in [("subtractive", 1.0), ("intersect", 2.0), ("additive", 0.0)] {
        let sub = sub_mask(mode, true, 50.0);
        let first = blend_params(0, &sub);
        assert_eq!(first[2], 0.0, "{mode} first");
        assert_eq!(first[0], 1.0, "invert kept");
        assert_eq!(first[1], 0.5, "opacity kept");
        assert_eq!(blend_params(1, &sub)[2], blend, "{mode} second");
    }
}

/// The version 2 maths exists twice: in Rust for stills and in WGSL for video.
#[test]
#[ignore = "requires a GPU"]
fn new_range_masks_select_the_same_colours_in_video_as_in_a_still() {
    use crate::masks::source::MaskSource;
    use crate::render::color_space::{srgb_decode, srgb_encode, srgb_to_working};
    use image::{DynamicImage, Rgb, Rgb32FImage, RgbImage};

    const PATCH: u32 = 64;
    const COLORS: [[u8; 3]; 16] = [
        [80, 120, 200],
        [90, 130, 190],
        [60, 100, 210],
        [120, 150, 200],
        [100, 140, 160],
        [40, 60, 110],
        [150, 90, 60],
        [200, 60, 50],
        [90, 140, 80],
        [128, 128, 128],
        [40, 40, 40],
        [220, 220, 220],
        [10, 12, 20],
        [180, 140, 120],
        [70, 90, 130],
        [100, 100, 140],
    ];
    let size = (PATCH * COLORS.len() as u32, PATCH);
    let still = RgbImage::from_fn(size.0, size.1, |x, _| Rgb(COLORS[(x / PATCH) as usize]));
    let frame = Rgb32FImage::from_fn(size.0, size.1, |x, _| {
        let linear = COLORS[(x / PATCH) as usize].map(|c| srgb_decode(c as f32 / 255.0));
        let working = srgb_to_working() * glam::Vec3::from(linear);
        Rgb(working.to_array().map(srgb_encode))
    });
    let source = MaskSource::full(std::sync::Arc::new(DynamicImage::ImageRgb8(still)));
    let context = crate::effects::denoise::tests::gpu();
    let input = compute::upload_image(&context, &DynamicImage::ImageRgb32F(frame));
    let picked = json!([{"x": 32, "y": 32, "reference": COLORS[0]}, {"x": 480, "y": 32}]);
    let color = json!({"rangeVersion": 2, "refine": 50, "samples": picked});
    let light = json!({"rangeVersion": 2, "minLuminance": 45, "maxLuminance": 58, "minFade": 12, "maxFade": 20});
    for (kind, parameters) in [("color", color), ("luminance", light)] {
        let definition: MaskDefinition = serde_json::from_value(json!({
            "id": "m", "name": "m", "visible": true, "invert": false, "adjustments": {},
            "subMasks": [{"id": "s", "type": kind, "visible": true, "parameters": parameters}]
        }))
        .unwrap();
        let space = MaskSpace {
            size,
            scale: 1.0,
            crop_offset: (0.0, 0.0),
        };
        let content = MaskContent {
            image: Some(&source),
            ..Default::default()
        };
        let expected =
            generate_mask_bitmap(&definition, size.0, size.1, 1.0, (0.0, 0.0), content).unwrap();
        let (_, ranges) = generate(&context, &[definition], space, content);
        let texture = context.device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 2,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        ranges
            .unwrap()
            .encode(&context, &input.view, &view)
            .unwrap();
        let layer = wgpu::Extent3d {
            width: size.0,
            height: size.1,
            depth_or_array_layers: 1,
        };
        let video_row = crate::render::gpu::processor::read_texture_rows(
            &context.device,
            &context.queue,
            &texture,
            wgpu::Origin3d::ZERO,
            layer,
            1,
            |bytes, row| bytes[row * (PATCH / 2) as usize..][..size.0 as usize].to_vec(),
        )
        .unwrap();
        let mut spread = (255, 0);
        for i in 0..COLORS.len() as u32 {
            let (x, y) = (i * PATCH + PATCH / 2, PATCH / 2);
            let (video, still) = (video_row[x as usize], expected.get_pixel(x, y).0[0]);
            assert!(
                video.abs_diff(still) <= 4,
                "{kind} {:?}: {video} {still}",
                COLORS[i as usize]
            );
            spread = (still.min(spread.0), still.max(spread.1));
        }
        assert_eq!(
            spread,
            (0, 255),
            "{kind}: the patches cover the whole range"
        );
    }
}
