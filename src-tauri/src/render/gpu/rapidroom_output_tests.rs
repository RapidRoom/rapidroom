use super::*;
use crate::render::source::SourceTransform;
use crate::render::uniforms::AllAdjustments;

#[test]
#[ignore = "requires a GPU adapter"]
fn oneshot_render_does_not_populate_shared_gpu_image_cache() {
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

    let gpu_processor = std::sync::Mutex::new(None);
    let shared_cache: std::sync::Mutex<Option<GpuImageCache>> = std::sync::Mutex::new(None);
    let adjustments = serde_json::Value::Null;

    // First render into the shared editor cache.
    let preview = DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
        32,
        24,
        image::Rgb([10, 20, 30]),
    ));
    let preview_source = RenderSource::new(&preview, 1, &adjustments, SourceTransform::default());
    process_and_get_dynamic_image_inner(
        &context,
        &gpu_processor,
        &preview_source,
        RenderRequest {
            adjustments: AllAdjustments::default(),
            mask_bitmaps: &[],
            mask_cache_key: None,
            lut: None,
            roi: None,
            hsl_probe: false,
            motion_blur: Default::default(),
        },
        "editor_preview_test",
        RenderOutputPrecision::EightBit,
        None,
        None,
        None,
        None,
        Some(&shared_cache),
    )
    .unwrap();
    let before_ids: Vec<(u64, u32, u32)> = shared_cache
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .entries
        .iter()
        .map(|e| (e.id, e.width, e.height))
        .collect();
    assert_eq!(before_ids.len(), 1);

    // One-shot render (image_cache = None) must drop its textures and leave the shared cache untouched.
    let image = DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
        64,
        48,
        image::Rgb([64, 128, 192]),
    ));
    let source = RenderSource::new(&image, 2, &adjustments, SourceTransform::default());
    let out = process_and_get_dynamic_image_inner(
        &context,
        &gpu_processor,
        &source,
        RenderRequest {
            adjustments: AllAdjustments::default(),
            mask_bitmaps: &[],
            mask_cache_key: None,
            lut: None,
            roi: None,
            hsl_probe: false,
            motion_blur: Default::default(),
        },
        "oneshot_test",
        RenderOutputPrecision::EightBit,
        None,
        None,
        None,
        None,
        None,
    )
    .unwrap();
    assert_eq!(out.width(), 64);
    assert_eq!(out.height(), 48);
    let after_ids: Vec<(u64, u32, u32)> = shared_cache
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .entries
        .iter()
        .map(|e| (e.id, e.width, e.height))
        .collect();
    assert_eq!(after_ids, before_ids);
}

#[test]
#[ignore = "requires a GPU adapter"]
fn defringe_probe_reads_the_colour_before_defringe() {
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
    let gpu_processor = std::sync::Mutex::new(None);
    let image = DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
        32,
        32,
        image::Rgb([150, 70, 190]),
    ));
    let json = serde_json::Value::Null;
    let render = |amount: f32, probe: u32| {
        let source = RenderSource::new(&image, 1, &json, SourceTransform::default());
        let mut adjustments = crate::render::uniforms::get_all_adjustments_from_json(
            &json,
            false,
            crate::decode::as_shot::AsShot::reference(),
            crate::render::options::resolve_render_options(&Default::default(), false),
        );
        adjustments.global.defringe = [[amount, 0.0, 1.0, 0.0]; 2];
        adjustments.global.defringe_input = probe;
        process_and_get_dynamic_image_inner(
            &context,
            &gpu_processor,
            &source,
            RenderRequest {
                adjustments,
                mask_bitmaps: &[],
                mask_cache_key: None,
                lut: None,
                roi: None,
                hsl_probe: false,
                motion_blur: Default::default(),
            },
            "defringe_probe_test",
            RenderOutputPrecision::SixteenBit,
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap()
    };

    let sample = |image: &DynamicImage| {
        crate::render::point_color::average_sample(image, 0.5, 0.5, 0.25).unwrap()
    };
    let off = render(0.0, 1);
    let on = render(1.0, 1);
    assert_eq!(off.as_bytes(), on.as_bytes());
    assert_ne!(render(0.0, 0).as_bytes(), render(1.0, 0).as_bytes());

    let picked = sample(&on);
    let fringes = crate::adjustments::defringe::fringes_from_json(&json);
    let patch =
        crate::adjustments::defringe::pick_patch(picked.hue / 360.0, picked.chroma, fringes)
            .expect("a purple patch is a fringe colour");
    assert_eq!(patch["defringePurpleAmount"], 5);
}

/// A grey photo with full-frame masks, through the whole render shader; the centre pixel.
#[test]
#[ignore = "requires a GPU adapter"]
fn overlapping_mask_lights_mix_instead_of_adding_up() {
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
    let gpu_processor = std::sync::Mutex::new(None);
    let grey = image::Rgb([0.2f32, 0.2, 0.2]);
    let image = DynamicImage::ImageRgb32F(image::Rgb32FImage::from_pixel(32, 32, grey));
    let render = |masks: &[(serde_json::Value, u8)]| {
        let masks_json: Vec<_> = masks
            .iter()
            .map(|(adjustments, _)| {
                serde_json::json!({"id":"m","name":"m","visible":true,"invert":false,"opacity":100,
                    "adjustments":adjustments,
                    "subMasks":[{"id":"s","type":"all","visible":true,"mode":"additive","parameters":{}}]})
            })
            .collect();
        let json = serde_json::json!({ "masks": masks_json });
        let source = RenderSource::new(&image, 1, &json, SourceTransform::default());
        let out = process_and_get_dynamic_image_inner(
            &context,
            &gpu_processor,
            &source,
            RenderRequest {
                adjustments: crate::render::uniforms::get_all_adjustments_from_json(
                    &json,
                    true,
                    crate::decode::as_shot::AsShot::reference(),
                    Default::default(),
                ),
                mask_bitmaps: &masks
                    .iter()
                    .map(|&(_, weight)| image::GrayImage::from_pixel(32, 32, image::Luma([weight])))
                    .collect::<Vec<_>>(),
                mask_cache_key: None,
                lut: None,
                roi: None,
                hsl_probe: false,
                motion_blur: Default::default(),
            },
            "mask_light_test",
            RenderOutputPrecision::SixteenBit,
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        out.to_rgb16().get_pixel(16, 16).0.map(i32::from)
    };
    let close = |a: [i32; 3], b: [i32; 3]| a.iter().zip(b).all(|(a, b)| (a - b).abs() <= 24);
    let light = |temperature: f64| serde_json::json!({"whiteBalanceMode":"absolute","whiteBalance":{"temperature":temperature,"tint":0.0}});
    let (lamp, window) = (light(2700.0), light(9000.0));

    let one = render(&[(lamp.clone(), 255)]);
    let plain = render(&[]);
    assert!(one[2] > plain[2] + 2000, "{one:?} {plain:?}");
    // Equal lights give that light, also where two soft edges meet.
    assert!(close(
        render(&[(lamp.clone(), 255), (lamp.clone(), 255)]),
        one
    ));
    assert!(close(
        render(&[(lamp.clone(), 128), (lamp.clone(), 128)]),
        one
    ));
    // Different lights: in between, whatever the order.
    let mixed = render(&[(lamp.clone(), 255), (window.clone(), 255)]);
    assert!(close(
        mixed,
        render(&[(window.clone(), 255), (lamp.clone(), 255)])
    ));
    let other = render(&[(window, 255)]);
    assert!(
        other[2] < mixed[2] && mixed[2] < one[2],
        "{other:?} {mixed:?} {one:?}"
    );
    // Relative masks still add up, among themselves and on top of a light.
    let warmer = serde_json::json!({"temperature": 20});
    let shift = render(&[(warmer.clone(), 255)]);
    let twice = render(&[(warmer.clone(), 255), (warmer.clone(), 255)]);
    assert!(
        twice[2] < shift[2] && shift[2] < plain[2],
        "{twice:?} {shift:?}"
    );
    assert!(render(&[(lamp, 255), (warmer, 255)])[2] < one[2] - 1000);
}

fn failure(out_of_memory: bool) -> Option<wgpu::Error> {
    let source: Box<dyn std::error::Error + Send + Sync> = "no room".into();
    Some(match out_of_memory {
        true => wgpu::Error::OutOfMemory { source },
        false => wgpu::Error::Internal {
            source,
            description: "broken".into(),
        },
    })
}

/// Runs a render whose tries end with `failures`, and counts the tries and the times memory was freed.
fn tries(failures: [Option<wgpu::Error>; 3]) -> (Result<usize, String>, usize, usize) {
    let mut failures = failures.into_iter();
    let (mut renders, mut freed) = (0, 0);
    let result = retry_out_of_memory(
        || {
            renders += 1;
            (Ok(renders), failures.next().unwrap())
        },
        || freed += 1,
    );
    (result, renders, freed)
}

#[test]
fn a_render_out_of_memory_is_tried_exactly_once_more() {
    assert_eq!(tries([None, None, None]), (Ok(1), 1, 0));
    assert_eq!(tries([failure(true), None, None]), (Ok(2), 2, 1));

    let message = failure(true).unwrap().to_string();
    assert_eq!(
        tries([failure(true), failure(true), None]),
        (Err(message), 2, 2)
    );

    let (other, renders, freed) = tries([failure(false), None, None]);
    assert!(other.is_err());
    assert_eq!((renders, freed), (1, 1));
}
