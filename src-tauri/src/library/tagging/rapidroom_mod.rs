use super::*;
use crate::ai::models::ModelSession;

/// CLIP's context length; longer token sequences break the position embeddings.
pub(super) const CLIP_CONTEXT_LENGTH: usize = 77;
pub(super) fn encode_clip_texts(
    tokenizer: &Tokenizer,
    texts: &[String],
) -> Result<(Array<i64, ndarray::Ix2>, Array<i64, ndarray::Ix2>)> {
    let encodings = tokenizer
        .encode_batch(texts.to_vec(), true)
        .map_err(|e| anyhow::anyhow!(e.to_string()))?;

    let max_len = encodings
        .iter()
        .map(|e| e.get_ids().len().min(CLIP_CONTEXT_LENGTH))
        .max()
        .unwrap_or(0);

    let mut ids_data = Vec::new();
    let mut mask_data = Vec::new();
    for encoding in encodings {
        let mut ids = encoding
            .get_ids()
            .iter()
            .map(|&i| i as i64)
            .collect::<Vec<_>>();
        let mut mask = encoding
            .get_attention_mask()
            .iter()
            .map(|&m| m as i64)
            .collect::<Vec<_>>();
        if ids.len() > CLIP_CONTEXT_LENGTH {
            // Keep the end-of-text token: CLIP pools the text at its position.
            let end = *ids.last().unwrap();
            ids.truncate(CLIP_CONTEXT_LENGTH);
            mask.truncate(CLIP_CONTEXT_LENGTH);
            ids[CLIP_CONTEXT_LENGTH - 1] = end;
        }
        ids.resize(max_len, 0);
        mask.resize(max_len, 0);
        ids_data.extend_from_slice(&ids);
        mask_data.extend_from_slice(&mask);
    }

    Ok((
        Array::from_shape_vec((texts.len(), max_len), ids_data)?,
        Array::from_shape_vec((texts.len(), max_len), mask_data)?,
    ))
}
pub(super) struct ClipOutputs {
    logits_per_image: Array<f32, ndarray::Ix2>,
    text_embeds: Array<f32, ndarray::Ix2>,
    image_embeds: Array<f32, ndarray::Ix2>,
}
/// One pass of the CLIP graph. It needs at least one text and one image, even when only one
/// side's embedding is wanted.
pub(super) fn run_clip(
    clip_session_mutex: &Mutex<ModelSession>,
    tokenizer: &Tokenizer,
    texts: &[String],
    image_input: Array<f32, ndarray::Ix4>,
) -> Result<ClipOutputs> {
    let (ids_array, mask_array) = encode_clip_texts(tokenizer, texts)?;

    let image_val = Tensor::from_array(image_input.as_standard_layout().into_owned().into_dyn())?;
    let ids_val = Tensor::from_array(ids_array.as_standard_layout().into_owned().into_dyn())?;
    let mask_val = Tensor::from_array(mask_array.as_standard_layout().into_owned().into_dyn())?;

    clip_session_mutex.lock().unwrap().run(|session| {
        let outputs = session.run(ort::inputs![&ids_val, &image_val, &mask_val])?;
        let extract = |name: &str| -> Result<Array<f32, ndarray::Ix2>> {
            Ok(outputs[name]
                .try_extract_array::<f32>()?
                .to_owned()
                .into_dimensionality::<ndarray::Ix2>()?)
        };
        Ok(ClipOutputs {
            logits_per_image: extract("logits_per_image")?,
            text_embeds: extract("text_embeds")?,
            image_embeds: extract("image_embeds")?,
        })
    })
}
/// Tags for `image` and its CLIP image embedding, from the same model run.
pub fn generate_tags_and_embedding_with_clip(
    image: &DynamicImage,
    clip_session_mutex: &Mutex<ModelSession>,
    tokenizer: &Tokenizer,
    custom_tags: Option<Vec<String>>,
    max_tags: usize,
) -> Result<(Vec<String>, Vec<f32>)> {
    let image_input = preprocess_clip_image(image);

    let is_custom = custom_tags.as_ref().map(|t| !t.is_empty()).unwrap_or(false);
    let text_inputs: Vec<String> = if is_custom {
        custom_tags.as_ref().unwrap().clone()
    } else {
        TAG_CANDIDATES.iter().map(|&s| s.to_string()).collect()
    };

    let outputs = run_clip(clip_session_mutex, tokenizer, &text_inputs, image_input)?;
    let probs = softmax(&outputs.logits_per_image);

    let confidence_threshold = 0.005;
    let mut scored_tags: Vec<(String, f32)> = Vec::new();

    let prob_row = probs.row(0);
    for (i, &prob) in prob_row.iter().enumerate() {
        if prob > confidence_threshold {
            scored_tags.push((text_inputs[i].clone(), prob));
        }
    }

    scored_tags.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap());
    let ranked_tags: Vec<String> = scored_tags.into_iter().map(|(tag, _)| tag).collect();

    let color_tags = if is_custom {
        Vec::new()
    } else {
        extract_color_tags(image)
    };

    Ok((
        limit_tags(&ranked_tags, !is_custom, color_tags, max_tags),
        outputs.image_embeds.row(0).to_vec(),
    ))
}
/// The CLIP image embedding alone, for photos that already have their tags.
pub fn clip_image_embedding(
    image: &DynamicImage,
    clip_session_mutex: &Mutex<ModelSession>,
    tokenizer: &Tokenizer,
) -> Result<Vec<f32>> {
    let outputs = run_clip(
        clip_session_mutex,
        tokenizer,
        &["a photo".to_string()],
        preprocess_clip_image(image),
    )?;
    Ok(outputs.image_embeds.row(0).to_vec())
}
/// The CLIP text embedding of a search query. The graph also needs an image; a blank one is
/// passed and its output ignored.
pub fn clip_text_embedding(
    text: &str,
    clip_session_mutex: &Mutex<ModelSession>,
    tokenizer: &Tokenizer,
) -> Result<Vec<f32>> {
    let outputs = run_clip(
        clip_session_mutex,
        tokenizer,
        &[text.to_string()],
        Array::zeros((1, 3, 224, 224)),
    )?;
    Ok(outputs.text_embeds.row(0).to_vec())
}
/// Embeddings are written to disk after this many new photos, so a cancelled pass keeps most of
/// its work.
pub(super) const EMBEDDING_SAVE_EVERY: usize = 32;
pub(super) struct IndexJob {
    pub(super) path: PathBuf,
    pub(super) needs_tags: bool,
    pub(super) fingerprint: Option<embeddings::Fingerprint>,
}
pub(super) fn file_name(path: &Path) -> Option<String> {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
}
/// What the tagging pass still has to do for `path`: tags, an embedding, or nothing.
pub(super) fn index_job(
    path: PathBuf,
    store: &embeddings::FolderEmbeddings,
    can_store_embeddings: bool,
) -> Option<IndexJob> {
    let needs_tags = needs_ai_tags(&path);
    let fingerprint = embeddings::Fingerprint::of(&path);
    let needs_embedding = can_store_embeddings
        && match (fingerprint, file_name(&path)) {
            (Some(fingerprint), Some(name)) => !store.is_current(&name, fingerprint),
            _ => false,
        };
    (needs_tags || needs_embedding).then_some(IndexJob {
        path,
        needs_tags,
        fingerprint,
    })
}
pub(super) fn prune_embeddings(
    store: &mut embeddings::FolderEmbeddings,
    names: &HashSet<String>,
    listing_complete: bool,
) -> bool {
    listing_complete && store.retain_names(|name| names.contains(name))
}
/// Everything one indexing run shares between its photos.
pub(super) struct IndexContext {
    /// When the paths of the jobs were listed.
    pub(super) since: crate::library::rapidroom_moved_photos::Since,
    pub(super) app_handle: AppHandle,
    pub(super) clip_models: Arc<crate::ai::models::ClipModels>,
    pub(super) gpu_context: Option<crate::render::gpu::context::GpuContext>,
    pub(super) custom_ai_tags: Option<Vec<String>>,
    pub(super) ai_tag_count: usize,
    pub(super) cache_dir: Option<PathBuf>,
    pub(super) folder: PathBuf,
    /// The folder's embeddings and how many were added since the last save.
    pub(super) store: Mutex<(embeddings::FolderEmbeddings, usize)>,
}
impl IndexContext {
    fn add_embedding(&self, path: &Path, fingerprint: embeddings::Fingerprint, embedding: &[f32]) {
        let (Some(name), Some(dir)) = (file_name(path), self.cache_dir.as_deref()) else {
            return;
        };
        let mut guard = self.store.lock().unwrap();
        let (store, unsaved) = &mut *guard;
        store.insert(name, fingerprint, embedding);
        *unsaved += 1;
        if *unsaved >= EMBEDDING_SAVE_EVERY {
            *unsaved = 0;
            if let Err(e) = embeddings::save(dir, &self.folder, store) {
                log::warn!("Could not save CLIP embeddings: {e}");
            }
        }
    }

    fn flush(&self) {
        let Some(dir) = self.cache_dir.as_deref() else {
            return;
        };
        let mut guard = self.store.lock().unwrap();
        let (store, unsaved) = &mut *guard;
        if *unsaved > 0 {
            *unsaved = 0;
            if let Err(e) = embeddings::save(dir, &self.folder, store) {
                log::warn!("Could not save CLIP embeddings: {e}");
            }
        }
    }
}
/// Tags (when the photo needs them) and the CLIP embedding for one photo, from one model run.
pub(super) fn index_one(ctx: &IndexContext, job: IndexJob) {
    let path_str = ctx.since.path_now(&job.path.to_string_lossy());
    let image = match thumbnails::get_cached_or_generate_thumbnail_image(
        &path_str,
        &ctx.app_handle,
        ctx.gpu_context.as_ref(),
    ) {
        Ok(image) => image,
        Err(e) => {
            eprintln!("Could not get or generate image for tagging {path_str}: {e}");
            return;
        }
    };
    let models = &ctx.clip_models;
    let (tags, embedding) = if job.needs_tags {
        match generate_tags_and_embedding_with_clip(
            &image,
            &models.model,
            &models.tokenizer,
            ctx.custom_ai_tags.clone(),
            ctx.ai_tag_count,
        ) {
            Ok((tags, embedding)) => (Some(tags), Some(embedding)),
            Err(e) => {
                log::warn!("CLIP failed for {path_str}: {e}");
                (None, None)
            }
        }
    } else {
        let embedding = clip_image_embedding(&image, &models.model, &models.tokenizer)
            .map_err(|e| log::warn!("CLIP embedding failed for {path_str}: {e}"))
            .ok();
        (None, embedding)
    };

    if let (Some(embedding), Some(fingerprint)) = (embedding, job.fingerprint) {
        let path = ctx.since.path_now(&job.path.to_string_lossy());
        ctx.add_embedding(Path::new(&path), fingerprint, &embedding);
    }

    if let Some(ai_tags) = tags {
        println!("Found AI tags for {}: {:?}", path_str, ai_tags);
        let saved = ctx.since.write(&job.path.to_string_lossy(), |path| {
            let (_, sidecar_path) = parse_virtual_path(path);
            crate::metadata::sidecar::update_sidecar_file(&sidecar_path, |current| {
                let mut tags: HashSet<String> = current
                    .legacy_tags()
                    .clone()
                    .unwrap_or_default()
                    .into_iter()
                    .collect();
                tags.extend(ai_tags.iter().cloned());
                let mut final_tags: Vec<String> = tags.into_iter().collect();
                final_tags.sort_unstable();
                current.set_legacy_tags(final_tags);
            })
        });
        if let Err(error) = saved {
            log::error!("Failed to save generated tags: {error}");
        }
    }
}
/// Phase 1: photos without AI tags, with the usual "indexing" progress. The search box is
/// disabled while this runs, so it does only the tag jobs.
pub(super) async fn run_tag_jobs(ctx: &IndexContext, jobs: Vec<IndexJob>, concurrency: usize) {
    let total_images = jobs.len();
    let _ = ctx.app_handle.emit(
        "indexing-started",
        serde_json::json!({ "current": 0, "total": total_images }),
    );
    println!(
        "Starting background indexing of {} images in: {}",
        total_images,
        ctx.folder.display()
    );
    let processed_count = Mutex::new(0usize);
    stream::iter(jobs)
        .for_each_concurrent(concurrency, |job| {
            let processed_count = &processed_count;
            async move {
                index_one(ctx, job);
                let mut count = processed_count.lock().unwrap();
                *count += 1;
                let _ = ctx.app_handle.emit(
                    "indexing-progress",
                    serde_json::json!({ "current": *count, "total": total_images }),
                );
            }
        })
        .await;
    ctx.flush();
    println!("Background indexing finished for: {}", ctx.folder.display());
    let _ = ctx.app_handle.emit("indexing-finished", ());
}
/// Phase 2: the one-off search-index backfill for photos that already had tags. It runs as its
/// own job, one photo at a time off the async runtime, can be cancelled, and waits while the
/// editor is open.
pub(super) async fn run_search_index_backfill(ctx: Arc<IndexContext>, jobs: Vec<IndexJob>) {
    let control = &search::SEARCH_INDEX;
    let run = control.begin();
    let total = jobs.len();
    let folder = ctx.folder.to_string_lossy().into_owned();
    let _ = ctx.app_handle.emit(
        search::SEARCH_INDEX_STARTED,
        serde_json::json!({ "current": 0, "total": total, "folder": folder }),
    );
    let mut done = 0;
    for job in jobs {
        while control.is_paused() && !control.should_stop(run) {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        }
        if control.should_stop(run) {
            break;
        }
        let ctx_inner = Arc::clone(&ctx);
        if tokio::task::spawn_blocking(move || index_one(&ctx_inner, job))
            .await
            .is_err()
        {
            break;
        }
        done += 1;
        let _ = ctx.app_handle.emit(
            search::SEARCH_INDEX_PROGRESS,
            serde_json::json!({ "current": done, "total": total, "folder": folder }),
        );
    }
    ctx.flush();
    if control.should_stop(run) {
        let _ = ctx.app_handle.emit(
            search::SEARCH_INDEX_CANCELLED,
            serde_json::json!({ "user": true }),
        );
    } else {
        let _ = ctx.app_handle.emit(search::SEARCH_INDEX_FINISHED, ());
    }
}
/// `Some(create_if_missing)` when XMP sync is on.
pub(super) fn xmp_sync_setting(app_handle: &AppHandle) -> Option<bool> {
    let settings = crate::app::settings::load_settings(app_handle.clone()).ok()?;
    settings
        .enable_xmp_sync
        .unwrap_or(false)
        .then(|| settings.create_xmp_if_missing.unwrap_or(false))
}
/// Applies `modify_fn` to every path. Returns the paths whose sidecar could not be written, so
/// the UI only shows the change on photos where it really was saved.
pub(super) fn modify_tags_for_paths(
    paths: &[String],
    xmp_sync: Option<bool>,
    action: &str,
    removed_tag: Option<&str>,
    modify_fn: impl Fn(&mut Vec<String>) + Sync,
) -> Vec<String> {
    paths
        .par_iter()
        .filter_map(|path| {
            modify_tags_for_path(path, xmp_sync, removed_tag, &modify_fn)
                .err()
                .map(|e| {
                    eprintln!("Failed to {} for {}: {}", action, path, e);
                    path.clone()
                })
        })
        .collect()
}
pub(super) fn clear_ai_tags_in_tree(
    root_path: &str,
    xmp_sync: Option<bool>,
) -> Result<usize, String> {
    clear_tags_in_tree(root_path, xmp_sync, |tag| {
        tag.starts_with(COLOR_TAG_PREFIX) || tag.starts_with(USER_TAG_PREFIX)
    })
}
pub(super) fn clear_tags_in_tree(
    root_path: &str,
    xmp_sync: Option<bool>,
    keep: impl Fn(&str) -> bool,
) -> Result<usize, String> {
    crate::library::file_ops::ensure_card_writable(Path::new(root_path))?;
    if !Path::new(root_path).exists() {
        return Err(format!("Root path does not exist: {}", root_path));
    }
    let _action = crate::library::rapidroom_file_actions::begin(&[root_path])?;

    let mut updated_count = 0;
    let walker = WalkDir::new(root_path).into_iter();

    for entry in walker.filter_map(|e| e.ok()) {
        let path = entry.path();
        if !path.is_file() || path.extension().and_then(|s| s.to_str()) != Some("rrdata") {
            continue;
        }
        let Ok(_guard) = crate::metadata::sidecar::lock_sidecar(path) else {
            continue;
        };
        if let Ok(content) = fs::read_to_string(path)
            && let Ok(mut document) = serde_json::from_str::<serde_json::Value>(&content)
            && let Ok(mut metadata) = serde_json::from_value::<ImageMetadata>(document.clone())
        {
            // Read a RapidReady-saved label (`user:color:*`, top-level `color`) as `color:*`, so
            // `keep` sees it as the label it is and a colour-keeping clear cannot drop it.
            crate::metadata::rapidroom_sidecar::adopt_rapidready_color_label(&mut metadata);
            let xmp = xmp_sync.zip(rrdata_source_path(path));
            let mut tags = metadata.legacy_tags().unwrap_or_default();
            let keep_subjects = keep(USER_TAG_PREFIX);
            if keep_subjects && let Some((_, source)) = &xmp {
                xmp::import_xmp_subjects(source, path, &mut tags, &mut metadata);
                if let Some(base) = metadata.extra.get(xmp::SYNC_BASE_KEY) {
                    document[xmp::SYNC_BASE_KEY] = base.clone();
                }
            }
            tags.retain(|tag| keep(tag));
            let changed = tags != metadata.legacy_tags().as_deref().unwrap_or_default();
            if changed {
                let before = metadata.meta.clone();
                metadata.set_legacy_tags(tags);
                crate::metadata::xmp::mark_cleared(&before, &mut metadata.meta);
                document["tags"] = serde_json::json!(metadata.legacy_tags());
                document["cleared"] = serde_json::json!(metadata.meta.cleared);
                let Ok(bytes) = serde_json::to_vec_pretty(&document) else {
                    continue;
                };
                if crate::library::file_ops::write_file_atomic_unmerged(path, &bytes).is_err() {
                    continue;
                }
                if rrdata_source_path(path).is_some() {
                    crate::metadata::sidecar::note_rapidroom_sidecar_written(path, &metadata);
                }
                updated_count += 1;
            }
            if let Some((create_if_missing, source)) = xmp
                && (changed || !keep_subjects)
            {
                xmp::sync_xmp_retaining_subjects(
                    &source,
                    path,
                    &metadata,
                    changed && create_if_missing,
                    xmp::XmpCullingUpdate::Preserve,
                    &keep,
                );
            }
        }
    }

    if updated_count > 0 {
        crate::catalog::changed("keywords");
    }
    Ok(updated_count)
}
