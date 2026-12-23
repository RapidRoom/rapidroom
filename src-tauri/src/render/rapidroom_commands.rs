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
    tokio::task::spawn_blocking(move || {
        sample_shader_input(
            &app_handle,
            &path,
            adjustments,
            [x, y, radius],
            "sample_point_color_input",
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
        )
    })
    .await
    .map_err(|error| format!("Point Color sampling task failed: {error}"))?
}

/// The Defringe eyedropper: the slider values for the colour at `x`, `y` as it
/// enters the Defringe stage, or `None` when it is not a fringe colour.
#[tauri::command]
pub async fn pick_defringe_color(
    path: String,
    adjustments: serde_json::Value,
    x: f32,
    y: f32,
    radius: f32,
    app_handle: tauri::AppHandle,
) -> Result<Option<serde_json::Value>, String> {
    tokio::task::spawn_blocking(move || {
        let fringes = crate::adjustments::defringe::fringes_from_json(&adjustments);
        let sample = sample_shader_input(
            &app_handle,
            &path,
            adjustments,
            [x, y, radius],
            "pick_defringe_color",
            |global, _| {
                global.defringe_input = 1;
                Ok(())
            },
        )?;
        Ok(crate::adjustments::defringe::pick_patch(
            sample.hue / 360.0,
            sample.chroma,
            fringes,
        ))
    })
    .await
    .map_err(|error| format!("Defringe sampling task failed: {error}"))?
}

/// The mean Oklab colour of a disc of the editor preview, read where `probe`
/// makes the shader stop and write its input.
fn sample_shader_input(
    app_handle: &tauri::AppHandle,
    path: &str,
    mut adjustments: serde_json::Value,
    [x, y, radius]: [f32; 3],
    label: &'static str,
    probe: impl FnOnce(
        &mut crate::render::uniforms::GlobalAdjustments,
        &serde_json::Value,
    ) -> Result<(), String>,
) -> Result<crate::render::point_color::Sample, String> {
    if ![x, y, radius].iter().all(|value| value.is_finite())
        || !(0.0..=1.0).contains(&x)
        || !(0.0..=1.0).contains(&y)
        || !(0.0..=0.1).contains(&radius)
    {
        return Err("Invalid sample coordinates".into());
    }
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
    crate::video::frame_adjustments(app_handle, &loaded_image, &mut adjustments);
    crate::masks::anchor::resolve_loaded(&mut adjustments, &loaded_image, None);

    let transform_hash =
        loaded_image_cache_hash(&loaded_image, calculate_transform_hash(&adjustments));
    let preview = state
        .cached_preview_for(PreviewTarget::Editor)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .filter(|cached| cached.transform_hash == transform_hash)
        .map(|cached| cached.preview.clone())
        .ok_or("Editor preview is not ready")?;
    let source = preview.render_source(&adjustments).retouched(
        preview.scale,
        (
            preview.unscaled_crop_offset.0 * preview.scale,
            preview.unscaled_crop_offset.1 * preview.scale,
        ),
        loaded_image.is_raw,
    );

    let (width, height) = source.size();
    let half = (radius * width as f32).max(1.0);
    let x0 = (x * width as f32 - half).clamp(0.0, width as f32 - 1.0) as u32;
    let y0 = (y * height as f32 - half).clamp(0.0, height as f32 - 1.0) as u32;
    let x1 = ((x * width as f32 + half).ceil() as u32).clamp(x0 + 1, width);
    let y1 = ((y * height as f32 + half).ceil() as u32).clamp(y0 + 1, height);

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
    let roi = crate::render::gpu::processor::Roi {
        x: x0,
        y: y0,
        width: x1 - x0,
        height: y1 - y0,
    };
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
    let (roi_width, roi_height) = (roi.width as f32, roi.height as f32);
    crate::render::point_color::average_sample(
        &output,
        (x * width as f32 - x0 as f32) / roi_width,
        (y * height as f32 - y0 as f32) / roi_height,
        radius * width as f32 / roi_width,
    )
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
