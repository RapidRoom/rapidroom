use super::*;

#[tauri::command]
pub async fn sample_point_color_input(
    path: String,
    mask_id: Option<String>,
    adjustments: serde_json::Value,
    x: f32,
    y: f32,
    radius: f32,
    app_handle: tauri::AppHandle,
) -> Result<crate::render::point_color::Sample, String> {
    if adjustments["monochromeEnabled"].as_bool().unwrap_or(false) {
        return Err("Point Color sampling is unavailable in Black & White mode".into());
    }
    if !valid_sample(x, y, radius) {
        return Err("Invalid Point Color sample coordinates".into());
    }
    tokio::task::spawn_blocking(move || {
        let (output, roi, (width, height)) = render_shader_input(
            &app_handle,
            &path,
            adjustments,
            "sample_point_color_input",
            |width, height| {
                let half = (radius * width as f32).max(1.0);
                roi_around([x * width as f32, y * height as f32], half, (width, height))
            },
            |global, adjustments| {
                global.point_color_input = 1;
                if let Some(id) = mask_id {
                    let definitions = parse_mask_definitions(adjustments);
                    if !definitions.iter().any(|mask| mask.id == id) {
                        return Err("Selected mask changed".into());
                    }
                    let index = definitions
                        .iter()
                        .filter(|mask| mask.visible && !mask.sub_masks.is_empty())
                        .take(crate::render::uniforms::MAX_MASKS)
                        .position(|mask| mask.id == id)
                        .ok_or("Selected mask is hidden, empty, or unavailable")?;
                    global.point_color_input = index as u32 + 2;
                }
                Ok(())
            },
        )?;
        let (roi_width, roi_height) = (roi.width as f32, roi.height as f32);
        crate::render::point_color::average_sample(
            &output,
            (x * width as f32 - roi.x as f32) / roi_width,
            (y * height as f32 - roi.y as f32) / roi_height,
            radius * width as f32 / roi_width,
        )
    })
    .await
    .map_err(|error| format!("Point Color sampling task failed: {error}"))?
}

/// The Defringe eyedropper: the slider values for the fringe within `radius`
/// (a share of the preview width) of `x`, `y`, as it enters the Defringe stage,
/// or `None` when there is no fringe there.
#[tauri::command]
pub async fn pick_defringe_color(
    path: String,
    adjustments: serde_json::Value,
    x: f32,
    y: f32,
    radius: f32,
    app_handle: tauri::AppHandle,
) -> Result<Option<serde_json::Value>, String> {
    use crate::adjustments::defringe;
    if !valid_sample(x, y, radius) {
        return Err("Invalid sample coordinates".into());
    }
    tokio::task::spawn_blocking(move || {
        let fringes = defringe::fringes_from_json(&adjustments);
        let (output, roi, (width, height)) = render_shader_input(
            &app_handle,
            &path,
            adjustments,
            "pick_defringe_color",
            |width, height| {
                let margin = defringe::region_margin(radius * width as f32);
                roi_around(
                    [x * width as f32, y * height as f32],
                    margin,
                    (width, height),
                )
            },
            |global, _| {
                global.defringe_input = 1;
                Ok(())
            },
        )?;
        // The probe stores Oklab as L / 4 and (a, b + 1) / 2 in 16 bits.
        let channel = |value: u16| f32::from(value) / f32::from(u16::MAX);
        let pixels: Vec<[f32; 3]> = output
            .to_rgba16()
            .pixels()
            .map(|p| {
                [
                    channel(p[0]) * 4.0,
                    channel(p[1]) * 2.0 - 1.0,
                    channel(p[2]) * 2.0 - 1.0,
                ]
            })
            .collect();
        Ok(defringe::pick_region(
            &pixels,
            roi.width as usize,
            [
                x * width as f32 - roi.x as f32,
                y * height as f32 - roi.y as f32,
            ],
            radius * width as f32,
            fringes,
        ))
    })
    .await
    .map_err(|error| format!("Defringe sampling task failed: {error}"))?
}

/// Compiles the 16-bit pipeline when the Defringe picker is switched on, so the
/// first click does not wait for it. It is kept for the rest of the session.
#[tauri::command]
pub async fn prepare_defringe_picker(app_handle: tauri::AppHandle) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        let state = app_handle.state::<AppState>();
        let context = get_or_init_gpu_context(&state, &app_handle)?;
        // Without the processor lock: renders go on while this compiles.
        if let Some(pipelines) = context.pipelines.get() {
            crate::render::gpu::processor::GpuProcessor::high_precision_pipeline_of(
                &context.device,
                pipelines,
                RenderOutputPrecision::SixteenBit,
            );
        }
        Ok(())
    })
    .await
    .map_err(|error| format!("Defringe picker preparation failed: {error}"))?
}

fn valid_sample(x: f32, y: f32, radius: f32) -> bool {
    [x, y, radius].iter().all(|value| value.is_finite())
        && (0.0..=1.0).contains(&x)
        && (0.0..=1.0).contains(&y)
        && (0.0..=0.1).contains(&radius)
}

/// The square of `half` pixels each way around a point, cut to the image.
fn roi_around(
    [x, y]: [f32; 2],
    half: f32,
    (width, height): (u32, u32),
) -> crate::render::gpu::processor::Roi {
    let x0 = (x - half).clamp(0.0, width as f32 - 1.0) as u32;
    let y0 = (y - half).clamp(0.0, height as f32 - 1.0) as u32;
    let x1 = ((x + half).ceil() as u32).clamp(x0 + 1, width);
    let y1 = ((y + half).ceil() as u32).clamp(y0 + 1, height);
    crate::render::gpu::processor::Roi {
        x: x0,
        y: y0,
        width: x1 - x0,
        height: y1 - y0,
    }
}

/// The preview a picker reads. The prepared one can belong to the other side of a
/// comparison, which is drawn last. Then the edit's own is made for this one
/// reading, in the same size and with the same gain map. It is not kept, so the
/// comparison stays prepared.
pub(super) fn edit_preview(
    app_handle: &tauri::AppHandle,
    context: &crate::render::gpu::context::GpuContext,
    loaded_image: &LoadedImage,
    adjustments: &serde_json::Value,
) -> Result<PreviewSource, String> {
    let state = app_handle.state::<AppState>();
    let transform_hash =
        loaded_image_cache_hash(loaded_image, calculate_transform_hash(adjustments));
    let cached = state
        .cached_preview_for(PreviewTarget::Editor)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .ok_or("Editor preview is not ready")?;
    matching_preview(cached, transform_hash, |preview_dim, gain_weight| {
        prepare_preview_source(
            &state,
            context,
            loaded_image,
            adjustments,
            preview_dim,
            image_loader::gain_layer_at(&loaded_image.path, gain_weight).as_ref(),
        )
    })
}

fn matching_preview(
    cached: CachedPreview,
    transform_hash: u64,
    prepare: impl FnOnce(u32, u32) -> Result<PreviewSource, String>,
) -> Result<PreviewSource, String> {
    if cached.transform_hash == transform_hash {
        return Ok(cached.preview);
    }
    prepare(cached.preview_dim, cached.gain_weight)
}

/// A region of the editor preview read where `probe` makes the shader stop and
/// write its input, with that region and the preview's size.
fn render_shader_input(
    app_handle: &tauri::AppHandle,
    path: &str,
    mut adjustments: serde_json::Value,
    label: &'static str,
    region: impl FnOnce(u32, u32) -> crate::render::gpu::processor::Roi,
    probe: impl FnOnce(
        &mut crate::render::uniforms::GlobalAdjustments,
        &serde_json::Value,
    ) -> Result<(), String>,
) -> Result<(DynamicImage, crate::render::gpu::processor::Roi, (u32, u32)), String> {
    let state = app_handle.state::<AppState>();
    let context = get_or_init_gpu_context(&state, app_handle)?;
    let active_image = || {
        state
            .original_image
            .lock()
            .map_err(|_| "Image state unavailable".to_string())
            .map(|image| image.as_ref().filter(|image| image.path == path).cloned())
    };
    let loaded_image = active_image()?.ok_or("Active image changed")?;
    hydrate_adjustments(&state, &mut adjustments);
    // The compared side can have another lens colour correction, which is part of the decode.
    let loaded_image = crate::decode::rapidroom_image_loader::match_lateral_ca(
        app_handle,
        &state,
        loaded_image,
        &adjustments,
    )?;
    crate::video::frame_adjustments(app_handle, &loaded_image, &mut adjustments);
    crate::masks::anchor::resolve_loaded(&mut adjustments, &loaded_image, None);

    let preview = edit_preview(app_handle, &context, &loaded_image, &adjustments)?;
    let source = preview.render_source(&adjustments).retouched(
        preview.scale,
        (
            preview.unscaled_crop_offset.0 * preview.scale,
            preview.unscaled_crop_offset.1 * preview.scale,
        ),
        loaded_image.is_raw,
    );

    let (width, height) = source.size();
    let roi = region(width, height);

    let editor_render = EditorRender::prepare(
        &state,
        &loaded_image,
        &source,
        &adjustments,
        (width, height),
        preview.scale,
        preview.unscaled_crop_offset,
        resolve_render_options_from_handle(app_handle, loaded_image.is_raw),
        state.load_image_generation.load(Ordering::SeqCst),
    );
    let mut request = editor_render.request(Some(roi), false);
    probe(&mut request.adjustments.global, &adjustments)?;
    let output = process_and_get_dynamic_image_with_precision(
        &context,
        &state,
        &source,
        request,
        label,
        RenderOutputPrecision::SixteenBit,
    )?;
    if active_image()?.is_none() {
        return Err("Active image changed".into());
    }
    Ok((output, roi, (width, height)))
}
#[tauri::command]
pub async fn generate_culling_preview_for_path(
    path: String,
    js_adjustments: Value,
    generation: usize,
    app_handle: tauri::AppHandle,
) -> Result<Response, String> {
    match render_preview_for_path(
        path,
        js_adjustments,
        0,
        PreviewRenderOptions {
            cancel_token: Some(culling_preview::token(generation)),
            reuse_decoded: true,
            ..PreviewRenderOptions::default()
        },
        app_handle,
    )
    .await?
    {
        RenderedPreview::Jpeg { bytes, .. } => Ok(Response::new(bytes)),
        #[cfg(feature = "mcp")]
        RenderedPreview::Pixels(_) => Err("Expected encoded preview".into()),
    }
}
#[tauri::command]
pub async fn warm_culling_decode(
    path: String,
    generation: usize,
    app_handle: tauri::AppHandle,
) -> Result<(), String> {
    let token = Some(culling_preview::token(generation));
    let semaphore = app_handle.state::<AppState>().decode_permit.clone();
    let permit = culling_preview::acquire_decode_permit(semaphore, &token).await?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        culling_preview::ensure_current(&token)?;
        let state = app_handle.state::<AppState>();
        let (source, _) = parse_virtual_path(&path);
        if !state
            .decoded_image_cache
            .lock()
            .unwrap()
            .retains_culling_path(&source.to_string_lossy())
        {
            return Ok(());
        }

        let settings = crate::adjustments::rapidroom_lateral_ca::editor_settings(
            &load_settings(app_handle.clone()).unwrap_or_default(),
            &path,
        );
        decode_reusable_pristine(
            &state.decoded_image_cache,
            &state.decode_flights,
            &source,
            &settings,
            token,
        )?;
        Ok(())
    })
    .await
    .map_err(|err| err.to_string())?
}
#[derive(Default)]
pub(super) struct PreviewRenderOptions {
    pub(super) reuse_decoded: bool,
    #[cfg(feature = "mcp")]
    pub(super) mask_id: Option<String>,
    pub(super) native_region: Option<(u32, u32, u32, u32)>,
    pub(super) raw_pixels: bool,
    pub(super) cancel_token: Option<culling_preview::CancelToken>,
    /// Comparison rendering must not cause source metadata/cache persistence.
    pub(super) read_only: bool,
}
pub(super) enum RenderedPreview {
    Jpeg {
        bytes: Vec<u8>,
        finished_dimensions: (u32, u32),
    },
    #[cfg(feature = "mcp")]
    Pixels(DynamicImage),
}
pub async fn generate_preview_bytes_for_path(
    path: String,
    js_adjustments: Value,
    target_resolution: u32,
    app_handle: tauri::AppHandle,
) -> Result<Vec<u8>, String> {
    generate_preview_with_geometry_for_path(path, js_adjustments, target_resolution, app_handle)
        .await
        .map(|(bytes, _)| bytes)
}
pub(crate) async fn generate_preview_with_geometry_for_path(
    path: String,
    js_adjustments: Value,
    target_resolution: u32,
    app_handle: tauri::AppHandle,
) -> Result<(Vec<u8>, (u32, u32)), String> {
    match render_preview_for_path(
        path,
        js_adjustments,
        target_resolution,
        PreviewRenderOptions::default(),
        app_handle,
    )
    .await?
    {
        RenderedPreview::Jpeg {
            bytes,
            finished_dimensions,
        } => Ok((bytes, finished_dimensions)),
        #[cfg(feature = "mcp")]
        RenderedPreview::Pixels(_) => Err("Expected encoded preview".into()),
    }
}
#[cfg(feature = "mcp")]
pub(crate) async fn generate_mask_pixels_for_path(
    path: String,
    js_adjustments: Value,
    mask_id: String,
    target_resolution: u32,
    app_handle: tauri::AppHandle,
) -> Result<DynamicImage, String> {
    match render_preview_for_path(
        path,
        js_adjustments,
        target_resolution,
        PreviewRenderOptions {
            mask_id: Some(mask_id),
            raw_pixels: true,
            ..Default::default()
        },
        app_handle,
    )
    .await?
    {
        RenderedPreview::Pixels(image) => Ok(image),
        _ => Err("Expected mask pixels".into()),
    }
}
#[cfg(feature = "mcp")]
pub(crate) async fn generate_measurement_pixels_for_path(
    path: String,
    js_adjustments: Value,
    target_resolution: u32,
    native_region: Option<(u32, u32, u32, u32)>,
    app_handle: tauri::AppHandle,
) -> Result<DynamicImage, String> {
    match render_preview_for_path(
        path,
        js_adjustments,
        target_resolution,
        PreviewRenderOptions {
            native_region,
            raw_pixels: true,
            ..PreviewRenderOptions::default()
        },
        app_handle,
    )
    .await?
    {
        RenderedPreview::Pixels(image) => Ok(image),
        RenderedPreview::Jpeg { .. } => Err("Expected uncompressed rendered pixels".into()),
    }
}

/// The values that give the photo at `path` a light and colour like `reference`, a photo with its
/// saved edit or any picture file. Both are only read. `adjustments` are those of the photo,
/// without the values that the answer replaces.
#[tauri::command]
pub async fn match_look(
    path: String,
    adjustments: Value,
    reference: String,
    app_handle: tauri::AppHandle,
) -> Result<Value, String> {
    use crate::adjustments::rapidroom_match_look::{PICTURE_SIZE, look_json};

    let (source, sidecar) = crate::library::sidecars::parse_virtual_path(&reference);
    let app = app_handle.clone();
    // Not `load_metadata`: that one may write, it takes in changes from XMP and Immich.
    let saved = tokio::task::spawn_blocking(move || {
        let settings = crate::app::settings::load_settings(app).unwrap_or_default();
        let mut saved = crate::library::sidecars::load_sidecar_with_raw_defaults(
            &sidecar,
            &source,
            &settings,
            crate::adjustments::lens_correction::database(),
        );
        crate::library::sidecars::resolve_for_editor(&mut saved.adjustments, &source);
        saved.adjustments
    })
    .await
    .map_err(|error| format!("Match Look failed: {error}"))?;
    let with_color = !adjustments["monochromeEnabled"].as_bool().unwrap_or(false);
    // Opening another photo ends this: the next photo would wait for the only decode slot.
    let generation = app_handle.state::<AppState>().load_image_generation.clone();
    let opened = generation.load(std::sync::atomic::Ordering::SeqCst);
    let picture = |path: String, adjustments: Value| {
        let options = PreviewRenderOptions {
            read_only: true,
            cancel_token: Some((generation.clone(), opened)),
            ..Default::default()
        };
        let app_handle = app_handle.clone();
        async move {
            match render_preview_for_path(path, adjustments, PICTURE_SIZE, options, app_handle)
                .await?
            {
                RenderedPreview::Jpeg { bytes, .. } => Ok::<_, String>(bytes),
                #[cfg(feature = "mcp")]
                RenderedPreview::Pixels(_) => Err("Expected encoded preview".into()),
            }
        }
    };
    let photo = picture(path, adjustments).await?;
    let reference = picture(reference, saved).await.map_err(|error| {
        if error.contains("cancelled") {
            return error;
        }
        log::warn!("Match Look could not read the picked picture: {error}");
        "unreadable picture".to_string()
    })?;
    tokio::task::spawn_blocking(move || look_json(&photo, &reference, with_color))
        .await
        .map_err(|error| format!("Match Look failed: {error}"))?
}
pub(super) fn decode_reusable_pristine(
    decoded_cache: &Mutex<DecodedImageCache>,
    decode_flights: &DecodeFlights,
    source_path: &Path,
    settings: &AppSettings,
    cancel_token: Option<(Arc<AtomicUsize>, usize)>,
) -> Result<Arc<DynamicImage>, String> {
    Ok(image_loader::get_or_decode_pristine_in(
        decoded_cache,
        decode_flights,
        source_path,
        settings,
        cancel_token,
        PristineCachePolicy::StoreCulling,
    )?
    .0)
}
pub(super) async fn render_preview_for_path(
    path: String,
    js_adjustments: Value,
    target_resolution: u32,
    options: PreviewRenderOptions,
    app_handle: tauri::AppHandle,
) -> Result<RenderedPreview, String> {
    let PreviewRenderOptions {
        reuse_decoded,
        native_region,
        raw_pixels,
        cancel_token,
        read_only,
        #[cfg(feature = "mcp")]
        mask_id,
    } = options;
    let decode_permit = app_handle.state::<AppState>().decode_permit.clone();
    let decode_permit =
        culling_preview::acquire_decode_permit(decode_permit, &cancel_token).await?;

    tokio::task::spawn_blocking(move || {
        let _decode_permit = decode_permit;
        culling_preview::ensure_current(&cancel_token)?;
        let state = app_handle.state::<AppState>();
        let context = get_or_init_gpu_context(&state, &app_handle)?;
        let (source_path, _) = parse_virtual_path(&path);
        let source_path_str = source_path.to_string_lossy().to_string();
        #[cfg(feature = "mcp")]
        let js_adjustments = {
            let mut adjustments = js_adjustments;
            if mask_id.is_some() {
                hydrate_adjustments(&state, &mut adjustments);
            }
            adjustments
        };
        let is_raw = is_raw_file(&source_path_str);
        let settings = load_settings(app_handle.clone()).unwrap_or_default();

        let final_image = {
            let load_span = perf_trace::span("full.decode_raw");
            let decoded = if reuse_decoded && !read_only {
                Some(decode_reusable_pristine(
                    &state.decoded_image_cache,
                    &state.decode_flights,
                    &source_path,
                    &crate::adjustments::rapidroom_lateral_ca::settings_for(
                        &settings,
                        &path,
                        &js_adjustments,
                    ),
                    cancel_token.clone(),
                )?)
            } else {
                None
            };
            let (base_image, base_scale) = if let Some(decoded) = &decoded {
                let prepared = prepare_base_image(decoded, &source_path_str, &js_adjustments);
                let scale = crate::ai::upscale::scale_between(decoded, &prepared);
                (prepared, scale)
            } else {
                let (img, scale) = match read_file_mapped(&source_path) {
                    Ok(mmap) => (if read_only {
                        crate::decode::rapidroom_image_loader::load_and_prepare_read_only
                    } else {
                        load_and_prepare
                    })(
                        &mmap,
                        &source_path_str,
                        &js_adjustments,
                        false,
                        &settings,
                        cancel_token.clone(),
                    )
                    .map_err(|e| e.to_string())?,
                    Err(e) => {
                        log::warn!(
                            "Failed to memory-map file '{}': {}. Falling back to standard read.",
                            source_path_str,
                            e
                        );
                        let bytes = fs::read(&source_path).map_err(|io_err| io_err.to_string())?;
                        (if read_only {
                            crate::decode::rapidroom_image_loader::load_and_prepare_read_only
                        } else {
                            load_and_prepare
                        })(
                            &bytes,
                            &source_path_str,
                            &js_adjustments,
                            false,
                            &settings,
                            cancel_token.clone(),
                        )
                        .map_err(|e| e.to_string())?
                    }
                };
                (Cow::Owned(img), scale)
            };

            culling_preview::ensure_current(&cancel_token)?;
            drop(load_span);
            let original_dims = match &decoded {
                Some(decoded) => decoded.dimensions(),
                None => crate::masks::anchor::original_dims(&base_image, base_scale),
            };
            let mut js_adjustments = js_adjustments;
            crate::masks::anchor::resolve_anchors(&mut js_adjustments, None, &path, original_dims);
            let (fitted, fit_scale) = crate::render::source::fit_to_gpu(&context, &base_image);
            let scale = fit_scale * base_scale;
            let source = RenderSource::edited(
                &fitted,
                crate::render::source::source_id(
                    "preview-for-path",
                    &source_path_str,
                    &js_adjustments,
                ),
                &path,
                &js_adjustments,
            )
            .scaled(scale);
            let crop_offset = source.crop_offset();
            let source = source.retouched(scale, crop_offset, is_raw);
            let (img_w, img_h) = source.size();
            if raw_pixels && u64::from(img_w) * u64::from(img_h) > 100_000_000 {
                return Err("Measurement source exceeds 100 million rendered pixels".into());
            }
            if let Some((x, y, width, height)) = native_region
                && (width == 0
                    || height == 0
                    || width > 2048
                    || height > 2048
                    || x.checked_add(width).is_none_or(|end| end > img_w)
                    || y.checked_add(height).is_none_or(|end| end > img_h))
            {
                return Err(
                    "Native region must fit the rendered image and be at most 2048 pixels per edge"
                        .into(),
                );
            }
            let mask_definitions: Vec<MaskDefinition> = parse_mask_definitions(&js_adjustments);

            #[cfg(feature = "mcp")]
            if let Some(mask_id) = mask_id {
                let definition = mask_definitions
                    .iter()
                    .find(|m| m.id == mask_id)
                    .ok_or("Mask id not found")?;
                let warped = build_warped_image_for_masks(
                    &base_image,
                    base_scale,
                    is_raw,
                    &path,
                    &js_adjustments,
                    std::slice::from_ref(definition),
                );
                let matte = generate_mask_bitmap(
                    definition,
                    img_w,
                    img_h,
                    scale,
                    crop_offset,
                    MaskContent::of(&js_adjustments, warped.as_ref()),
                )
                .unwrap_or_else(|| image::GrayImage::new(img_w, img_h));
                let matte = DynamicImage::ImageLuma8(matte);
                return Ok(RenderedPreview::Pixels(
                    if img_w > target_resolution || img_h > target_resolution {
                        matte.thumbnail(target_resolution, target_resolution)
                    } else {
                        matte
                    },
                ));
            }

            let warped_image = build_warped_image_for_masks(
                &base_image,
                base_scale,
                is_raw,
                &path,
                &js_adjustments,
                &mask_definitions,
            );
            let mask_bitmaps: Vec<ImageBuffer<Luma<u8>, Vec<u8>>> = mask_definitions
                .iter()
                .filter_map(|def| {
                    generate_mask_bitmap(
                        def,
                        img_w,
                        img_h,
                        scale,
                        crop_offset,
                        MaskContent::of(&js_adjustments, warped_image.as_ref()),
                    )
                })
                .collect();

            let render = resolve_render_options(&settings, is_raw);
            let mut all_adjustments = get_all_adjustments_from_json(
                &js_adjustments,
                is_raw,
                crate::decode::as_shot::as_shot_for(&source_path_str, &js_adjustments),
                render,
            );
            all_adjustments.global.show_clipping = 0;
            let lut_path = js_adjustments["lutPath"].as_str();
            let lut = lut_path
                .and_then(|p| crate::adjustments::lut_processing::get_or_load_lut(&state, p).ok());
            culling_preview::ensure_current(&cancel_token)?;
            process_and_get_dynamic_image_oneshot(
                &context,
                &state,
                &source,
                RenderRequest {
                    adjustments: all_adjustments,
                    mask_bitmaps: &mask_bitmaps,
                    mask_cache_key: None,
                    lut,
                    camera_profile: crate::adjustments::dcp::library::table_lut(
                        &js_adjustments,
                        is_raw,
                        crate::decode::as_shot::as_shot_for(&source_path_str, &js_adjustments),
                    ),
                    roi: None,
                    hsl_probe: false,
                    motion_blur: crate::effects::motion_blur::MotionBlurs::new(
                        &source,
                        (img_w, img_h),
                        crop_offset,
                        base_image.width().max(base_image.height()) as f32 * fit_scale,
                    ),
                },
                "generate_preview_for_path",
            )?
        };

        let finished_dimensions = final_image.dimensions();
        let (width, height) = finished_dimensions;
        let final_image = if let Some((x, y, width, height)) = native_region {
            final_image.crop_imm(x, y, width, height)
        } else if target_resolution > 0 && (width > target_resolution || height > target_resolution)
        {
            downscale_f32_image(&final_image, target_resolution, target_resolution)
        } else {
            final_image
        };
        #[cfg(feature = "mcp")]
        if raw_pixels {
            return Ok(RenderedPreview::Pixels(DynamicImage::ImageRgb8(
                final_image.to_rgb8(),
            )));
        }
        let _encode_span = perf_trace::span("full.jpeg_encode");
        let rgba = final_image.into_rgba8();
        let (width, height) = rgba.dimensions();
        let pixels = ImgRef::new(rgba.as_raw().as_rgba(), width as usize, height as usize);
        let bytes = crate::render::preview_jpeg::encode_rgba(pixels, 92, false)
            .map_err(|e| format!("Failed to encode with mozjpeg-rs: {}", e))?;

        culling_preview::ensure_current(&cancel_token)?;
        Ok(RenderedPreview::Jpeg {
            bytes,
            finished_dimensions,
        })
    })
    .await
    .map_err(|e| format!("Task execution failed: {}", e))?
}

/// Requests of which only the newest is worth its work.
pub struct NewestRequest {
    newest: std::sync::atomic::AtomicUsize,
    turn: std::sync::Mutex<()>,
}

/// A slider of the Crop & Transform panel asks for the uncropped preview at every step, and the
/// picture below it can take a second (AI Denoise mixed per mask, #314).
pub static UNCROPPED: NewestRequest = NewestRequest::new();

impl NewestRequest {
    const fn new() -> Self {
        Self {
            newest: std::sync::atomic::AtomicUsize::new(0),
            turn: std::sync::Mutex::new(()),
        }
    }

    pub fn enter(&self) -> usize {
        self.newest
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            + 1
    }

    /// One request at a time; `None` if a newer one came in while this one waited.
    pub fn turn(&self, request: usize) -> Option<std::sync::MutexGuard<'_, ()>> {
        let turn = self.turn.lock().unwrap_or_else(|e| e.into_inner());
        (self.newest.load(std::sync::atomic::Ordering::SeqCst) == request).then_some(turn)
    }
}

#[cfg(test)]
#[test]
fn a_request_that_waited_gives_way_to_a_newer_one() {
    let requests = NewestRequest::new();
    let first = requests.enter();
    let turn = requests.turn(first).unwrap();
    let (second, third) = (requests.enter(), requests.enter());
    drop(turn);
    assert!(requests.turn(second).is_none());
    assert!(requests.turn(third).is_some());
}

#[cfg(test)]
#[test]
fn a_picker_reads_the_edit_while_the_comparison_is_the_prepared_picture() {
    let preview = |id| PreviewSource {
        image: Arc::new(DynamicImage::new_rgb8(1, 1)),
        id,
        transform: SourceTransform::default(),
        scale: 1.0,
        unscaled_crop_offset: (0.0, 0.0),
    };
    let cached = CachedPreview {
        preview: preview(1),
        transform_hash: 10,
        preview_dim: 2560,
        source: 0,
        gain_weight: 7,
    };
    let own = matching_preview(cached.clone(), 10, |_, _| panic!("already prepared")).unwrap();
    assert_eq!(own.id, 1);
    let edit = matching_preview(cached, 11, |preview_dim, gain_weight| {
        assert_eq!(preview_dim, 2560, "the size of the picture on screen");
        assert_eq!(gain_weight, 7, "the gain map of the picture on screen");
        Ok(preview(2))
    });
    assert_eq!(edit.unwrap().id, 2);
}
