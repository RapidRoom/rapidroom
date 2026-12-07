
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
