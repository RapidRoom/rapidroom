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
            camera_profile: None,
            roi: None,
            hsl_probe: false,
            motion_blur: Default::default(),
        },
        "editor_preview_test",
        false,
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
            camera_profile: None,
            roi: None,
            hsl_probe: false,
            motion_blur: Default::default(),
        },
        "oneshot_test",
        false,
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
fn a_file_never_asks_for_a_specialized_shader() {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let Ok(adapter) = pollster::block_on(instance.request_adapter(&Default::default())) else {
        println!("skipped, no adapter");
        return;
    };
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
    if context.shares_one_gl_context() {
        println!("skipped, OpenGL has the general shader only");
        return;
    }
    let gpu_processor = std::sync::Mutex::new(None);
    let no_edit = serde_json::Value::Null;
    let image = DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
        64,
        48,
        image::Rgb([64, 128, 192]),
    ));
    let source = RenderSource::new(&image, 1, &no_edit, SourceTransform::default());
    let mut adjustments = AllAdjustments::default();
    adjustments.global.vignette_amount = -0.8;
    let specialized_shaders_after = |is_file: bool| {
        process_and_get_dynamic_image_inner(
            &context,
            &gpu_processor,
            &source,
            RenderRequest {
                adjustments,
                mask_bitmaps: &[],
                mask_cache_key: None,
                lut: None,
                camera_profile: None,
                roi: None,
                hsl_probe: false,
                motion_blur: Default::default(),
            },
            "file_test",
            is_file,
            RenderOutputPrecision::EightBit,
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let guard = gpu_processor.lock().unwrap();
        let pipelines = &guard.as_ref().unwrap().processor.pipelines;
        pipelines.specialized_pipelines.lock().unwrap().len()
    };
    assert_eq!(specialized_shaders_after(true), 0);
    // Previews of the same kind, such as thumbnails, keep the quick one.
    assert_eq!(specialized_shaders_after(false), 1);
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
                camera_profile: None,
                roi: None,
                hsl_probe: false,
                motion_blur: Default::default(),
            },
            "defringe_probe_test",
            false,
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
                camera_profile: None,
                roi: None,
                hsl_probe: false,
                motion_blur: Default::default(),
            },
            "mask_light_test",
            false,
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

/// Strong Colors through the whole render shader, for the photo and in a mask.
#[test]
#[ignore = "requires a GPU adapter"]
fn strong_colors_moves_only_strong_colours_and_keeps_their_hue() {
    use crate::render::color_space::{srgb_decode, srgb_encode, srgb_to_working};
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

    // Skin light, tan and brown, wood, sky; lantern, neon green, LED blue, neon pink, orange leaf.
    const COLOURS: [[u8; 3]; 10] = [
        [244, 208, 177],
        [198, 134, 90],
        [141, 85, 54],
        [140, 90, 50],
        [98, 122, 157],
        [235, 30, 20],
        [40, 250, 90],
        [30, 40, 250],
        [255, 30, 160],
        [240, 130, 20],
    ];
    const RAMP: u32 = 128;
    const HEIGHT: u32 = 48;
    // Below the colours a ramp from grey to a full red, then one from dark to bright in the bluest
    // colour there is, as Saturation leaves LED light.
    let image = image::Rgb32FImage::from_fn(RAMP, HEIGHT, |x, y| {
        if y >= 32 {
            let blue = 0.2 + 0.8 * x as f32 / (RAMP - 1) as f32;
            return image::Rgb([0.0, 0.0, srgb_encode(blue)]);
        }
        let srgb = if y < 16 {
            COLOURS[(x as usize * COLOURS.len()) / RAMP as usize].map(f32::from)
        } else {
            let t = x as f32 / (RAMP - 1) as f32;
            [240.0, 20.0, 20.0].map(|full| 127.0 + (full - 127.0) * t)
        };
        let linear = srgb_to_working() * glam::Vec3::from(srgb.map(|c| srgb_decode(c / 255.0)));
        image::Rgb(linear.to_array().map(srgb_encode))
    });
    let image = DynamicImage::ImageRgb32F(image);
    let render = |photo: i32, masked: Option<(i32, u8)>| {
        let mut json = serde_json::json!({ "strongColors": photo });
        if let Some((amount, _)) = masked {
            json["masks"] = serde_json::json!([{"id":"m","name":"m","visible":true,"invert":false,"opacity":100,
                "adjustments":{"strongColors": amount},
                "subMasks":[{"id":"s","type":"all","visible":true,"mode":"additive","parameters":{}}]}]);
        }
        let source = RenderSource::new(&image, 1, &json, SourceTransform::default());
        let weights: Vec<_> = masked
            .iter()
            .map(|&(_, weight)| image::GrayImage::from_pixel(RAMP, HEIGHT, image::Luma([weight])))
            .collect();
        process_and_get_dynamic_image_inner(
            &context,
            &gpu_processor,
            &source,
            RenderRequest {
                adjustments: crate::render::uniforms::get_all_adjustments_from_json(
                    &json,
                    false,
                    crate::decode::as_shot::AsShot::reference(),
                    Default::default(),
                ),
                mask_bitmaps: &weights,
                mask_cache_key: None,
                lut: None,
                camera_profile: None,
                roi: None,
                hsl_probe: false,
                motion_blur: Default::default(),
            },
            "strong_colors_test",
            false,
            RenderOutputPrecision::SixteenBit,
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap()
        .to_rgb32f()
    };
    let lch = |image: &image::Rgb32FImage, x: u32, y: u32| {
        let linear = image.get_pixel(x, y).0.map(srgb_decode);
        let root = |r: f32, g: f32, b: f32| (r * linear[0] + g * linear[1] + b * linear[2]).cbrt();
        let long = root(0.412_221_5, 0.536_332_5, 0.051_446);
        let middle = root(0.211_903_5, 0.680_699_5, 0.107_397);
        let short = root(0.088_302_5, 0.281_718_8, 0.629_978_7);
        let l = 0.210_454_3 * long + 0.793_617_8 * middle - 0.004_072 * short;
        let a = 1.977_998_5 * long - 2.428_592_2 * middle + 0.450_593_7 * short;
        let b = 0.025_904 * long + 0.782_771_8 * middle - 0.808_675_8 * short;
        (l, a.hypot(b), b.atan2(a).to_degrees())
    };
    let patch = |image: &image::Rgb32FImage, i: usize| {
        lch(
            image,
            ((2 * i + 1) * RAMP as usize / (2 * COLOURS.len())) as u32,
            8,
        )
    };

    let plain = render(0, None);
    let calm = render(-100, None);
    let stronger = [25, 50, 75, 100].map(|amount| render(amount, None));
    for (i, colour) in COLOURS.iter().enumerate() {
        let (before, after) = (patch(&plain, i), patch(&calm, i));
        let kept = after.1 / before.1;
        if i < 5 {
            assert!((kept - 1.0).abs() < 0.02, "{colour:?} kept {kept}");
        } else {
            assert!((0.35..0.8).contains(&kept), "{colour:?} kept {kept}");
            // A colour at the edge of sRGB gains at first, then the last fit holds it: never paler.
            assert!(patch(&stronger[0], i).1 > 1.01 * before.1, "{colour:?}");
            for image in &stronger {
                let gained = patch(image, i).1 / before.1;
                assert!(gained > 0.999, "{colour:?} to the right: {gained}");
            }
        }
        let turned = (after.2 - before.2 + 540.0).rem_euclid(360.0) - 180.0;
        assert!(turned.abs() < 1.5, "{colour:?} turned {turned}");
        assert!((after.0 - before.0).abs() < 0.01, "{colour:?}");
    }
    // No edge and no reversed order on the way from grey to red.
    let ramp: Vec<f32> = (0..RAMP).map(|x| lch(&calm, x, 24).1).collect();
    assert!(
        ramp.windows(2).all(|pair| pair[1] > pair[0] - 0.0005),
        "{ramp:?}"
    );
    // The bluest blue gets calmer at every brightness, without a line where the effect sets in.
    let slightly = render(-25, None);
    let blue: Vec<f32> = (0..RAMP)
        .map(|x| lch(&slightly, x, 40).1 / lch(&plain, x, 40).1)
        .collect();
    assert!(blue.iter().all(|kept| *kept < 0.99), "{blue:?}");
    assert!(
        blue.windows(2).all(|pair| (pair[1] - pair[0]).abs() < 0.01),
        "{blue:?}"
    );

    let difference = |a: &image::Rgb32FImage, b: &image::Rgb32FImage| {
        let pairs = a.as_raw().iter().zip(b.as_raw());
        pairs.map(|(a, b)| (a - b).abs()).fold(0.0, f32::max)
    };
    assert!(difference(&calm, &render(0, Some((-100, 255)))) < 0.0005);
    assert!(difference(&plain, &render(0, Some((-100, 0)))) < 0.0005);
    assert!(difference(&plain, &render(50, Some((-50, 255)))) < 0.0005);
}

/// The photo through the shader, against the CPU rendering that unedited thumbnails use and
/// against the profile itself at another white balance.
#[test]
#[ignore = "requires a GPU adapter"]
fn a_camera_profile_looks_the_same_on_the_gpu_and_the_cpu() {
    use crate::adjustments::dcp::library::{self, ProfileChoice, RawCamera, camera_id};
    use crate::adjustments::dcp::rapidroom_render_tests::{
        AS_SHOT, light, profile, white_balanced,
    };
    use crate::adjustments::dcp::render::ProfileRenderer;
    use crate::decode::white_balance::WhiteBalance;
    use crate::library::thumbnails::RawCurve;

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

    let mut made_up = profile();
    made_up.unique_camera_model = "GPU Test Camera".into();
    let choice = ProfileChoice {
        name: made_up.profile_name.clone(),
        digest: String::new(),
    };
    library::install_for_test(vec![made_up.clone()]);
    let as_shot = crate::decode::as_shot::AsShot {
        white_balance: AS_SHOT,
        camera: Some(RawCamera {
            id: camera_id("GPU Test Camera"),
            to_working: light(AS_SHOT).camera_to_working,
        }),
        exposure: crate::decode::baseline_exposure::RawExposure {
            dng_baseline: Some(0.0),
            camera_baseline: Some(0.0),
            ..Default::default()
        },
        ..crate::decode::as_shot::AsShot::reference()
    };
    let path = "/photos/camera-profile-gpu-test.ARW";
    crate::decode::as_shot::remember(path, as_shot);

    let image = image::Rgb32FImage::from_fn(48, 48, |x, y| {
        let grey = 0.003 * 2f32.powf(y as f32 / 6.0);
        let tint = (x as f32 / 47.0 - 0.5) * 1.2;
        image::Rgb([grey * (1.0 + tint), grey, grey * (1.0 - 0.7 * tint)])
    });
    let image = DynamicImage::ImageRgb32F(image);
    let gpu = |json: &serde_json::Value| {
        let source = RenderSource::new(&image, 1, json, SourceTransform::default());
        let options = crate::render::options::RenderOptions::default();
        process_and_get_dynamic_image_inner(
            &context,
            &gpu_processor,
            &source,
            RenderRequest {
                adjustments: crate::render::uniforms::get_all_adjustments_from_json(
                    json, true, as_shot, options,
                ),
                mask_bitmaps: &[],
                mask_cache_key: None,
                lut: None,
                camera_profile: library::table_lut(json, true, as_shot),
                roi: None,
                hsl_probe: false,
                motion_blur: Default::default(),
            },
            "camera_profile_test",
            false,
            RenderOutputPrecision::SixteenBit,
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap()
        .to_rgb32f()
    };
    let assert_same = |json: &serde_json::Value, expected: DynamicImage, tolerance: f32| {
        let shown = gpu(json);
        let mut expected = expected;
        crate::render::image_processing::apply_output_transform(
            &mut expected,
            &crate::render::rapidroom_color_fit::srgb_output(json, true),
        );
        let expected = expected.to_rgb32f();
        // The output is limited to what a file can hold, on both ways.
        let difference = |a: &image::Rgb<f32>, b: &image::Rgb<f32>| {
            let channel = |i: usize| (a[i] - b[i].clamp(0.0, 1.0)).abs();
            channel(0).max(channel(1)).max(channel(2))
        };
        let (x, y, worst) = shown
            .enumerate_pixels()
            .map(|(x, y, pixel)| (x, y, difference(pixel, expected.get_pixel(x, y))))
            .max_by(|a, b| a.2.total_cmp(&b.2))
            .unwrap();
        assert!(
            worst < tolerance,
            "{worst} at {x}, {y}: {:?} instead of {:?}",
            shown.get_pixel(x, y),
            expected.get_pixel(x, y)
        );
    };

    for amount in [100, 40] {
        let json = serde_json::json!({
            "baselineExposure": true, "toneMapper": "agx",
            "cameraProfile": choice, "cameraProfileAmount": amount
        });
        let cpu = crate::library::thumbnails::render_unedited(
            image.clone(),
            path,
            &json,
            &Default::default(),
            true,
            RawCurve::Editor,
        );
        assert_same(&json, cpu, 0.003);
    }

    // Neither a profile nor Match Camera: the neutral look, which the simple curve misses by 0.03.
    let neutral = serde_json::json!({ "baselineExposure": true });
    let cpu = crate::library::thumbnails::render_unedited(
        image.clone(),
        path,
        &neutral,
        &Default::default(),
        true,
        RawCurve::Editor,
    );
    assert_same(&neutral, cpu, 0.003);

    for (temperature, tint) in [(3600.0, 5.0), (2800.0, 50.0)] {
        let chosen = WhiteBalance { temperature, tint };
        let json = serde_json::json!({ "cameraProfile": choice, "whiteBalance": chosen });
        let renderer = ProfileRenderer::new(&made_up, &light(chosen), 0.0).unwrap();
        let mut expected = image.to_rgb32f();
        for pixel in expected.pixels_mut() {
            pixel.0 = renderer.apply(white_balanced(pixel.0, chosen));
        }
        assert_same(&json, DynamicImage::ImageRgb32F(expected), 0.02);
    }
}

fn gpu() -> GpuContext {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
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
        motion_blur: Arc::new(std::sync::OnceLock::new()),
    }
}

/// #1290 and #1291: an exported LUT on the unedited photo looks like the edit.
#[test]
#[ignore = "requires a GPU adapter"]
fn an_exported_lut_looks_like_the_edit() {
    use crate::adjustments::lut_processing::Lut;
    use crate::decode::as_shot::AsShot;
    use crate::export::rapidroom_lut::{LUT_SIZE, grid, lut_colors};
    use crate::render::uniforms::get_all_adjustments_from_json;

    let context = gpu();
    let processor = std::sync::Mutex::new(None);
    let render = |source: &RenderSource, adjustments: AllAdjustments, lut: Option<Arc<Lut>>| {
        process_and_get_dynamic_image_inner(
            &context,
            &processor,
            source,
            RenderRequest {
                adjustments,
                mask_bitmaps: &[],
                mask_cache_key: None,
                lut,
                camera_profile: None,
                roi: None,
                hsl_probe: false,
                motion_blur: Default::default(),
            },
            "exported_lut_test",
            true,
            RenderOutputPrecision::SixteenBit,
            None,
            None,
            None,
            None,
            None,
        )
    };
    // A dark photo of large even areas, one of them white. Working space. All stay within sRGB
    // with the edits below: what lies outside can't be in a CUBE file.
    const AREA: u32 = 240;
    const STRONG: usize = 5;
    let areas = [
        [0.004f32, 0.004, 0.005],
        [0.012, 0.010, 0.006],
        [0.03, 0.03, 0.03],
        [0.026, 0.035, 0.021],
        [0.09, 0.05, 0.035],
        [0.2, 0.06, 0.03],
        [0.045, 0.055, 0.09],
        [0.3, 0.28, 0.24],
        [1.0, 1.0, 1.0],
    ];
    let as_shot = AsShot::reference();
    // What a photo opened today carries.
    let marked = |mut json: serde_json::Value| {
        json["colorFitVersion"] = 1.into();
        json
    };
    let mut wrong = Vec::new();
    for is_raw in [false, true] {
        let photo = image::Rgb32FImage::from_fn(AREA * 3, AREA * 3, |x, y| {
            let area = areas[(y / AREA * 3 + x / AREA) as usize];
            image::Rgb(match is_raw {
                true => area,
                false => area.map(crate::render::color_space::srgb_encode),
            })
        });
        let photo = DynamicImage::ImageRgb32F(photo);
        let source = RenderSource::plain(&photo);
        let tone = measure_tone(&context, &processor, &source, is_raw).unwrap();
        let shown = |json: &serde_json::Value, lut: Option<Lut>| -> Vec<[f32; 3]> {
            let adjustments =
                get_all_adjustments_from_json(json, is_raw, as_shot, Default::default());
            let image = render(&source, adjustments, lut.map(Arc::new))
                .unwrap()
                .to_rgb32f();
            (0..areas.len() as u32)
                .map(|i| {
                    image
                        .get_pixel(i % 3 * AREA + AREA / 2, i / 3 * AREA + AREA / 2)
                        .0
                })
                .collect()
        };
        let lut_of = |json: &serde_json::Value| Lut {
            size: LUT_SIZE,
            data: lut_colors(
                json,
                is_raw,
                as_shot,
                Default::default(),
                tone,
                |_, source, adjustments| render(source, adjustments, None),
            )
            .unwrap()
            .iter()
            .flat_map(|color| color.to_array())
            .collect(),
            domain_min: [0.0; 3],
            domain_max: [1.0; 3],
        };

        // Without an edit it changes nothing, strong colours included.
        let neutral = lut_of(&marked(serde_json::json!({})));
        let largest = grid(LUT_SIZE)
            .iter()
            .flat_map(|color| color.to_array())
            .zip(&neutral.data)
            .map(|(expected, got)| (expected - got).abs())
            .fold(0.0f32, f32::max);
        eprintln!("raw {is_raw}: neutral {:.3} levels off", largest * 255.0);
        if largest * 255.0 >= 0.5 {
            wrong.push(format!("raw {is_raw}: neutral"));
        }

        for json in [
            serde_json::json!({"contrast": 50}),
            serde_json::json!({"shadows": 100}),
            serde_json::json!({"highlights": -100}),
            serde_json::json!({"strongColors": -100}),
            serde_json::json!({"exposure": 1.0, "contrast": 30, "shadows": 40, "saturation": 30}),
        ]
        .map(marked)
        {
            let lut = lut_of(&json);
            let unedited = marked(serde_json::json!({"lutPath": "exported", "lutIntensity": 100}));
            // The other edits take the strong colour out of sRGB.
            let strong = json.get("strongColors").is_some();
            let largest = shown(&json, None)
                .into_iter()
                .zip(shown(&unedited, Some(lut)))
                .enumerate()
                .filter(|(i, _)| strong || *i != STRONG)
                .map(|(_, (edit, given))| {
                    let off = [0, 1, 2].map(|c| (edit[c] - given[c]).abs() * 255.0);
                    (off[0].max(off[1]).max(off[2]), edit, given)
                })
                .max_by(|a, b| a.0.total_cmp(&b.0))
                .unwrap();
            eprintln!("raw {is_raw}: {json}: {largest:?}");
            let largest = largest.0;
            if largest >= 2.0 {
                wrong.push(format!("raw {is_raw}: {json}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:?}");
}
