pub mod candidates;
pub mod embeddings;
pub mod hierarchy;
pub mod search;

use anyhow::Result;
use futures::stream::{self, StreamExt};
use image::{DynamicImage, imageops::FilterType};
use ndarray::{Array, Axis};
use ort::session::Session;
use ort::value::Tensor;
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager, State};
use tokenizers::Tokenizer;
use tokio::task::JoinHandle;
use walkdir::WalkDir;

use crate::app::settings::load_settings;
use crate::app::state::AppState;
use crate::decode::formats::is_supported_image_file;
use crate::library::sidecars::parse_virtual_path;
use crate::library::tagging::candidates::TAG_CANDIDATES;
use crate::library::tagging::hierarchy::TAG_HIERARCHY;
use crate::library::thumbnails;
use crate::metadata::sidecar::ImageMetadata;
use crate::metadata::xmp;

pub const COLOR_TAG_PREFIX: &str = "color:";
pub const USER_TAG_PREFIX: &str = "user:";

fn preprocess_clip_image(image: &DynamicImage) -> Array<f32, ndarray::Ix4> {
    let input_size = 224;
    let resized = image.resize_to_fill(input_size, input_size, FilterType::Triangle);
    let rgb_image = resized.to_rgb8();

    let mean = [0.48145466, 0.4578275, 0.40821073];
    let std = [0.26862954, 0.261_302_6, 0.275_777_1];

    let mut array = Array::zeros((1, 3, input_size as usize, input_size as usize));
    for (x, y, pixel) in rgb_image.enumerate_pixels() {
        array[[0, 0, y as usize, x as usize]] = (pixel[0] as f32 / 255.0 - mean[0]) / std[0];
        array[[0, 1, y as usize, x as usize]] = (pixel[1] as f32 / 255.0 - mean[1]) / std[1];
        array[[0, 2, y as usize, x as usize]] = (pixel[2] as f32 / 255.0 - mean[2]) / std[2];
    }
    array
}

fn softmax(array: &Array<f32, ndarray::Dim<[usize; 2]>>) -> Array<f32, ndarray::Dim<[usize; 2]>> {
    let mut new_array = array.clone();
    for mut row in new_array.axis_iter_mut(Axis(0)) {
        let max_val = row.iter().fold(f32::NEG_INFINITY, |a, &b| a.max(b));
        row.mapv_inplace(|x| (x - max_val).exp());
        let sum = row.sum();
        if sum > 0.0 {
            row.mapv_inplace(|x| x / sum);
        }
    }
    new_array
}

fn rgb_to_hsv((r, g, b): (u8, u8, u8)) -> (f32, f32, f32) {
    let r = r as f32 / 255.0;
    let g = g as f32 / 255.0;
    let b = b as f32 / 255.0;

    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;

    let h = if delta.abs() < f32::EPSILON {
        0.0
    } else if (max - r).abs() < f32::EPSILON {
        60.0 * (((g - b) / delta) % 6.0)
    } else if (max - g).abs() < f32::EPSILON {
        60.0 * (((b - r) / delta) + 2.0)
    } else {
        60.0 * (((r - g) / delta) + 4.0)
    };
    let h = if h < 0.0 { h + 360.0 } else { h };

    let s = if max.abs() < f32::EPSILON {
        0.0
    } else {
        delta / max
    };
    let v = max;

    (h, s, v)
}

pub fn extract_color_tags(image: &DynamicImage) -> Vec<String> {
    let resized = image.resize(100, 100, FilterType::Triangle);
    let rgb_image = resized.to_rgb8();
    let mut color_counts: HashMap<String, u32> = HashMap::new();

    for pixel in rgb_image.pixels() {
        let rgb = (pixel[0], pixel[1], pixel[2]);
        let (h, s, v) = rgb_to_hsv(rgb);

        let color_name = if v < 0.2 {
            "black".to_string()
        } else if s < 0.1 {
            if v > 0.8 {
                "white".to_string()
            } else {
                "gray".to_string()
            }
        } else {
            match h {
                _ if !(20.0..340.0).contains(&h) => "red".to_string(),
                _ if (20.0..45.0).contains(&h) => "orange".to_string(),
                _ if (45.0..70.0).contains(&h) => "yellow".to_string(),
                _ if (70.0..160.0).contains(&h) => "green".to_string(),
                _ if (160.0..260.0).contains(&h) => "blue".to_string(),
                _ if (260.0..340.0).contains(&h) => "purple".to_string(),
                _ => "unknown".to_string(),
            }
        };

        if (color_name == "orange" || color_name == "red") && v < 0.6 && s < 0.7 {
            *color_counts.entry("brown".to_string()).or_insert(0) += 1;
        } else {
            *color_counts.entry(color_name).or_insert(0) += 1;
        }
    }

    let mut colorful_tags: Vec<(String, u32)> = color_counts
        .iter()
        .filter(|(name, _)| !matches!(name.as_str(), "black" | "white" | "gray"))
        .map(|(name, &count)| (name.clone(), count))
        .collect();

    colorful_tags.sort_by_key(|b| std::cmp::Reverse(b.1));

    if !colorful_tags.is_empty() {
        colorful_tags
            .into_iter()
            .take(2)
            .map(|(name, _)| name)
            .collect()
    } else {
        color_counts
            .into_iter()
            .max_by_key(|&(_, count)| count)
            .map(|(name, _)| vec![name])
            .unwrap_or_default()
    }
}

/// CLIP's context length; longer token sequences break the position embeddings.
const CLIP_CONTEXT_LENGTH: usize = 77;

fn encode_clip_texts(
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

struct ClipOutputs {
    logits_per_image: Array<f32, ndarray::Ix2>,
    text_embeds: Array<f32, ndarray::Ix2>,
    image_embeds: Array<f32, ndarray::Ix2>,
}

/// One pass of the CLIP graph. It needs at least one text and one image, even when only one
/// side's embedding is wanted.
fn run_clip(
    clip_session_mutex: &Mutex<Session>,
    tokenizer: &Tokenizer,
    texts: &[String],
    image_input: Array<f32, ndarray::Ix4>,
) -> Result<ClipOutputs> {
    let (ids_array, mask_array) = encode_clip_texts(tokenizer, texts)?;

    let image_val = Tensor::from_array(image_input.as_standard_layout().into_owned().into_dyn())?;
    let ids_val = Tensor::from_array(ids_array.as_standard_layout().into_owned().into_dyn())?;
    let mask_val = Tensor::from_array(mask_array.as_standard_layout().into_owned().into_dyn())?;

    let mut clip_session = clip_session_mutex.lock().unwrap();
    let outputs = crate::ai::models::gpu_inference(
        clip_session.run(ort::inputs![ids_val, image_val, mask_val]),
    )?;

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
}

/// Tags for `image` and its CLIP image embedding, from the same model run.
pub fn generate_tags_and_embedding_with_clip(
    image: &DynamicImage,
    clip_session_mutex: &Mutex<Session>,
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
    clip_session_mutex: &Mutex<Session>,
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
    clip_session_mutex: &Mutex<Session>,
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

fn limit_tags(
    ranked_tags: &[String],
    add_parents: bool,
    color_tags: Vec<String>,
    max_tags: usize,
) -> Vec<String> {
    let mut final_tags: Vec<String> = Vec::new();
    let mut add_tag = |tag: &str| {
        if final_tags.len() < max_tags && !final_tags.iter().any(|t| t == tag) {
            final_tags.push(tag.to_string());
        }
    };

    for tag in ranked_tags {
        add_tag(tag);
        if add_parents && let Some(parents) = TAG_HIERARCHY.get(tag.as_str()) {
            for parent in parents {
                add_tag(parent);
            }
        }
    }
    for color_tag in &color_tags {
        add_tag(color_tag);
    }

    final_tags
}

/// Embeddings are written to disk after this many new photos, so a cancelled pass keeps most of
/// its work.
const EMBEDDING_SAVE_EVERY: usize = 32;

struct IndexJob {
    path: PathBuf,
    needs_tags: bool,
    fingerprint: Option<embeddings::Fingerprint>,
}

fn file_name(path: &Path) -> Option<String> {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
}

/// What the tagging pass still has to do for `path`: tags, an embedding, or nothing.
fn index_job(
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

fn needs_ai_tags(path: &Path) -> bool {
    let (_, sidecar_path) = parse_virtual_path(&path.to_string_lossy());
    match crate::metadata::sidecar::load_sidecar(&sidecar_path).tags {
        None => true,
        Some(tags) => !tags
            .iter()
            .any(|tag| !tag.starts_with(COLOR_TAG_PREFIX) && !tag.starts_with(USER_TAG_PREFIX)),
    }
}

fn prune_embeddings(
    store: &mut embeddings::FolderEmbeddings,
    names: &HashSet<String>,
    listing_complete: bool,
) -> bool {
    listing_complete && store.retain_names(|name| names.contains(name))
}

/// Everything one indexing run shares between its photos.
struct IndexContext {
    app_handle: AppHandle,
    clip_models: Arc<crate::ai::models::ClipModels>,
    gpu_context: Option<crate::render::gpu::context::GpuContext>,
    custom_ai_tags: Option<Vec<String>>,
    ai_tag_count: usize,
    cache_dir: Option<PathBuf>,
    folder: PathBuf,
    /// The folder's embeddings and how many were added since the last save.
    store: Mutex<(embeddings::FolderEmbeddings, usize)>,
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
fn index_one(ctx: &IndexContext, job: IndexJob) {
    let path_str = job.path.to_string_lossy().to_string();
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
        ctx.add_embedding(&job.path, fingerprint, &embedding);
    }

    if let Some(ai_tags) = tags {
        println!("Found AI tags for {}: {:?}", path_str, ai_tags);
        let (_, sidecar_path) = parse_virtual_path(&path_str);
        if let Err(error) =
            crate::metadata::sidecar::update_sidecar_file(&sidecar_path, |current| {
                let mut tags: HashSet<String> = current
                    .tags
                    .clone()
                    .unwrap_or_default()
                    .into_iter()
                    .collect();
                tags.extend(ai_tags.iter().cloned());
                let mut final_tags: Vec<String> = tags.into_iter().collect();
                final_tags.sort_unstable();
                current.tags = Some(final_tags);
            })
        {
            log::error!("Failed to save generated tags: {error}");
        }
    }
}

/// Phase 1: photos without AI tags, with the usual "indexing" progress. The search box is
/// disabled while this runs, so it does only the tag jobs.
async fn run_tag_jobs(ctx: &IndexContext, jobs: Vec<IndexJob>, concurrency: usize) {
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
async fn run_search_index_backfill(ctx: Arc<IndexContext>, jobs: Vec<IndexJob>) {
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

#[tauri::command]
pub async fn start_background_indexing(
    folder_path: String,
    app_handle: AppHandle,
    state: State<'_, AppState>,
) -> Result<(), String> {
    crate::library::file_ops::ensure_card_writable(Path::new(&folder_path))?;
    if let Some(handle) = state.indexing_task_handle.lock().unwrap().take() {
        println!("Cancelling previous indexing task.");
        handle.abort();
        let _ = app_handle.emit("indexing-cancelled", ());
        let _ = app_handle.emit(
            search::SEARCH_INDEX_CANCELLED,
            serde_json::json!({ "user": false }),
        );
    }

    let settings = load_settings(app_handle.clone())?;
    if !settings.enable_ai_tagging.unwrap_or(false) {
        return Ok(());
    }

    let max_concurrent_tasks = settings.tagging_thread_count.unwrap_or(3).max(1) as usize;
    let custom_ai_tags = settings.custom_ai_tags.clone();
    let ai_tag_count = settings.ai_tag_count.unwrap_or(10) as usize;

    let clip_models = crate::ai::models::get_or_init_clip_models(
        &app_handle,
        &state.ai_state,
        &state.ai_init_lock,
    )
    .await
    .map_err(|e| e.to_string())?;

    let app_handle_clone = app_handle.clone();
    let cache_dir = app_handle.path().app_cache_dir().ok();

    let task: JoinHandle<()> = tokio::spawn(async move {
        let clear_handle = |app_handle: &AppHandle| {
            *app_handle
                .state::<AppState>()
                .indexing_task_handle
                .lock()
                .unwrap() = None;
        };
        let folder = PathBuf::from(&folder_path);
        let mut embedding_store = cache_dir
            .as_deref()
            .map(|dir| embeddings::load(dir, &folder))
            .unwrap_or_default();
        let pruned;
        let jobs: Vec<IndexJob> = match fs::read_dir(&folder_path) {
            Ok(entries) => {
                let mut files = Vec::new();
                let mut names = HashSet::new();
                let mut listing_complete = true;
                for entry in entries {
                    match entry {
                        Ok(entry) => {
                            let path = entry.path();
                            names.extend(file_name(&path));
                            if path.is_file()
                                && is_supported_image_file(path.to_string_lossy().as_ref())
                            {
                                files.push(path);
                            }
                        }
                        Err(_) => listing_complete = false,
                    }
                }
                pruned = prune_embeddings(&mut embedding_store, &names, listing_complete);
                files
                    .into_iter()
                    .filter_map(|path| index_job(path, &embedding_store, cache_dir.is_some()))
                    .collect()
            }
            Err(e) => {
                eprintln!("Failed to read directory '{}': {}", folder_path, e);
                let _ = app_handle_clone
                    .emit("indexing-error", format!("Failed to read directory: {}", e));
                clear_handle(&app_handle_clone);
                return;
            }
        };

        // New photos get their tags first; the search-index backfill for tagged photos follows
        // as its own job.
        let (tag_jobs, backfill_jobs): (Vec<IndexJob>, Vec<IndexJob>) =
            jobs.into_iter().partition(|job| job.needs_tags);
        if tag_jobs.is_empty() && backfill_jobs.is_empty() {
            if pruned
                && let Some(dir) = cache_dir.as_deref()
                && let Err(error) = embeddings::save(dir, &folder, &embedding_store)
            {
                log::warn!("Could not save pruned CLIP embeddings: {error}");
            }
            clear_handle(&app_handle_clone);
            return;
        }

        let state_clone = app_handle_clone.state::<AppState>();
        let gpu_context =
            crate::render::gpu::context::get_or_init_gpu_context(&state_clone, &app_handle).ok();
        let ctx = Arc::new(IndexContext {
            app_handle: app_handle_clone.clone(),
            clip_models,
            gpu_context,
            custom_ai_tags,
            ai_tag_count,
            cache_dir,
            folder,
            store: Mutex::new((embedding_store, usize::from(pruned))),
        });

        if !tag_jobs.is_empty() {
            run_tag_jobs(&ctx, tag_jobs, max_concurrent_tasks).await;
        }
        if !backfill_jobs.is_empty() {
            run_search_index_backfill(Arc::clone(&ctx), backfill_jobs).await;
        }

        clear_handle(&app_handle_clone);
    });

    *state.indexing_task_handle.lock().unwrap() = Some(task);

    Ok(())
}

/// `Some(create_if_missing)` when XMP sync is on.
fn xmp_sync_setting(app_handle: &AppHandle) -> Option<bool> {
    let settings = crate::app::settings::load_settings(app_handle.clone()).ok()?;
    settings
        .enable_xmp_sync
        .unwrap_or(false)
        .then(|| settings.create_xmp_if_missing.unwrap_or(false))
}

fn modify_tags_for_path(
    path_str: &str,
    xmp_sync: Option<bool>,
    removed_tag: Option<&str>,
    modify_fn: impl Fn(&mut Vec<String>),
) -> Result<(), String> {
    let (source_path, sidecar_path) = parse_virtual_path(path_str);
    crate::library::file_ops::ensure_card_writable(&source_path)?;

    let label_changed = std::cell::Cell::new(false);
    crate::metadata::sidecar::update_sidecar_file_with(
        &sidecar_path,
        |current| {
            let mut tags = current.tags.clone().unwrap_or_default();
            let before = xmp::xmp_label(&tags);
            if xmp_sync.is_some() {
                xmp::import_xmp_subjects(&source_path, &sidecar_path, &mut tags, current);
            }
            modify_fn(&mut tags);
            tags.sort_unstable();
            tags.dedup();
            label_changed.set(before != xmp::xmp_label(&tags));
            current.tags = if tags.is_empty() { None } else { Some(tags) };
        },
        |metadata| {
            if let Some(create_if_missing) = xmp_sync {
                xmp::sync_xmp_retaining_subjects(
                    &source_path,
                    &sidecar_path,
                    metadata,
                    create_if_missing,
                    if label_changed.get()
                        || removed_tag.is_some_and(|tag| tag.starts_with(COLOR_TAG_PREFIX))
                    {
                        xmp::XmpCullingUpdate::Label
                    } else {
                        xmp::XmpCullingUpdate::Preserve
                    },
                    |tag| Some(tag) != removed_tag,
                );
            }
        },
    )?;

    Ok(())
}

/// Applies `modify_fn` to every path. Returns the paths whose sidecar could not be written, so
/// the UI only shows the change on photos where it really was saved.
fn modify_tags_for_paths(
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

/// Returns the paths that could not be written.
#[tauri::command]
pub async fn add_tag_for_paths(
    paths: Vec<String>,
    tag: String,
    app_handle: AppHandle,
) -> Result<Vec<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let xmp_sync = xmp_sync_setting(&app_handle);
        Ok(modify_tags_for_paths(
            &paths,
            xmp_sync,
            "add tag",
            None,
            |tags| {
                if !tags.contains(&tag) {
                    tags.push(tag.clone());
                }
            },
        ))
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Returns the paths that could not be written.
#[tauri::command]
pub async fn remove_tag_for_paths(
    paths: Vec<String>,
    tag: String,
    app_handle: AppHandle,
) -> Result<Vec<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let xmp_sync = xmp_sync_setting(&app_handle);
        Ok(modify_tags_for_paths(
            &paths,
            xmp_sync,
            "remove tag",
            Some(&tag),
            |tags| tags.retain(|t| t != &tag),
        ))
    })
    .await
    .map_err(|error| error.to_string())?
}

fn rrdata_source_path(rrdata: &Path) -> Option<PathBuf> {
    let name = rrdata.file_name()?.to_str()?;
    let (source_filename, _) = crate::library::sidecars::parse_sidecar_name(name)?;

    Some(rrdata.with_file_name(source_filename))
}

#[tauri::command]
pub async fn clear_ai_tags(root_path: String, app_handle: AppHandle) -> Result<usize, String> {
    tauri::async_runtime::spawn_blocking(move || {
        clear_ai_tags_in_tree(&root_path, xmp_sync_setting(&app_handle))
    })
    .await
    .map_err(|error| error.to_string())?
}

fn clear_ai_tags_in_tree(root_path: &str, xmp_sync: Option<bool>) -> Result<usize, String> {
    clear_tags_in_tree(root_path, xmp_sync, |tag| {
        tag.starts_with(COLOR_TAG_PREFIX) || tag.starts_with(USER_TAG_PREFIX)
    })
}

#[tauri::command]
pub async fn clear_all_tags(root_path: String, app_handle: AppHandle) -> Result<usize, String> {
    tauri::async_runtime::spawn_blocking(move || {
        // Keep only color tags, remove AI and user tags
        clear_tags_in_tree(&root_path, xmp_sync_setting(&app_handle), |tag| {
            tag.starts_with(COLOR_TAG_PREFIX)
        })
    })
    .await
    .map_err(|error| error.to_string())?
}

fn clear_tags_in_tree(
    root_path: &str,
    xmp_sync: Option<bool>,
    keep: impl Fn(&str) -> bool,
) -> Result<usize, String> {
    crate::library::file_ops::ensure_card_writable(Path::new(root_path))?;
    if !Path::new(root_path).exists() {
        return Err(format!("Root path does not exist: {}", root_path));
    }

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
            let mut tags = metadata.tags.clone().unwrap_or_default();
            let keep_subjects = keep(USER_TAG_PREFIX);
            if keep_subjects && let Some((_, source)) = &xmp {
                xmp::import_xmp_subjects(source, path, &mut tags, &mut metadata);
                if let Some(base) = metadata.extra.get(xmp::SYNC_BASE_KEY) {
                    document[xmp::SYNC_BASE_KEY] = base.clone();
                }
            }
            tags.retain(|tag| keep(tag));
            let changed = tags != metadata.tags.as_deref().unwrap_or_default();
            if changed {
                metadata.tags = (!tags.is_empty()).then_some(tags);
                document["tags"] = serde_json::json!(metadata.tags);
                let Ok(bytes) = serde_json::to_vec_pretty(&document) else {
                    continue;
                };
                if crate::library::file_ops::write_file_atomic_unmerged(path, &bytes).is_err() {
                    continue;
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

    Ok(updated_count)
}

#[cfg(test)]
mod pruning_tests {
    use super::*;

    #[test]
    fn incomplete_listing_preserves_embeddings_and_complete_pruning_is_dirty() {
        let mut store = embeddings::FolderEmbeddings::default();
        let fingerprint = embeddings::Fingerprint {
            size: 1,
            modified_ns: 1,
        };
        let vector = vec![1.0; embeddings::EMBEDDING_DIM];
        store.insert("keep.jpg".into(), fingerprint, &vector);
        store.insert("other.jpg".into(), fingerprint, &vector);
        let names = HashSet::from(["keep.jpg".to_string()]);

        assert!(!prune_embeddings(&mut store, &names, false));
        assert_eq!(store.len(), 2);
        assert!(prune_embeddings(&mut store, &names, true));
        assert_eq!(store.len(), 1);
        assert!(!prune_embeddings(&mut store, &names, true));
    }
}

#[cfg(test)]
mod card_mode_tests {
    use super::*;
    use crate::library::file_ops::CARD_READ_ONLY_ERROR;
    use crate::library::file_ops::card_mode_test_support::{CardMode, folders, path_str, snapshot};

    fn tags_in(sidecar: &Path) -> Vec<String> {
        crate::metadata::sidecar::load_sidecar(sidecar)
            .tags
            .unwrap_or_default()
    }

    #[test]
    fn clearing_ai_tags_preserves_keywords_from_an_unopened_xmp() {
        let _card = CardMode::off();
        let dir = tempfile::tempdir().unwrap();
        let photo = dir.path().join("photo.jpg");
        fs::write(&photo, b"photo").unwrap();
        let sidecar = photo.with_extension("jpg.rrdata");
        fs::write(
            &sidecar,
            serde_json::to_vec(&ImageMetadata {
                tags: Some(vec!["Paris".into(), "ai-only".into(), "user:beach".into()]),
                ..Default::default()
            })
            .unwrap(),
        )
        .unwrap();
        let xmp = photo.with_extension("xmp");
        fs::write(
            &xmp,
            r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:xmp="http://ns.adobe.com/xap/1.0/"><rdf:Description rdf:about="" xmp:Rating="4" xmp:Label="Blue"><dc:subject><rdf:Bag><rdf:li>Paris</rdf:li><rdf:li>client-x</rdf:li></rdf:Bag></dc:subject></rdf:Description></rdf:RDF>"#,
        )
        .unwrap();

        assert_eq!(
            clear_ai_tags_in_tree(&path_str(dir.path()), Some(false)).unwrap(),
            1
        );
        assert_eq!(
            tags_in(&sidecar),
            ["user:Paris", "user:beach", "user:client-x"]
        );
        let written = fs::read_to_string(&xmp).unwrap();
        assert_eq!(
            xmp::extract_xmp_tags(&written),
            ["Paris", "client-x", "beach"]
        );
        assert_eq!(xmp::extract_xmp_rating(&written), Some(4));
        assert_eq!(xmp::extract_xmp_label(&written).as_deref(), Some("Blue"));
        assert_eq!(
            clear_ai_tags_in_tree(&path_str(dir.path()), Some(false)).unwrap(),
            0
        );
    }

    #[test]
    fn new_literal_prefix_round_trips_and_removes_without_touching_culling() {
        let _card = CardMode::off();
        let dir = tempfile::tempdir().unwrap();
        let photo = dir.path().join("photo.jpg");
        fs::write(&photo, b"photo").unwrap();
        let rrdata = photo.with_extension("jpg.rrdata");
        let xmp_path = photo.with_extension("xmp");
        let packet = crate::metadata::xmp_dom::update(
            crate::metadata::xmp_dom::SKELETON,
            4,
            Some("Blue"),
            &["Paris".into(), "beach".into()],
        )
        .unwrap();
        fs::write(&xmp_path, packet).unwrap();

        modify_tags_for_path(&path_str(&photo), Some(false), None, |tags| {
            tags.push("user:user:beach".into())
        })
        .unwrap();
        let packet = fs::read_to_string(&xmp_path).unwrap();
        assert_eq!(xmp::extract_xmp_rating(&packet), Some(4));
        assert_eq!(xmp::extract_xmp_label(&packet).as_deref(), Some("Blue"));
        assert_eq!(
            xmp::extract_xmp_tags(&packet),
            ["Paris", "beach", "user:beach"]
        );

        let loaded = xmp::load_sidecar_syncing_xmp(&photo, &rrdata);
        assert!(
            loaded
                .tags
                .as_ref()
                .unwrap()
                .contains(&"user:user:beach".into())
        );
        modify_tags_for_path(
            &path_str(&photo),
            Some(false),
            Some("user:user:beach"),
            |tags| {
                tags.retain(|tag| tag != "user:user:beach");
            },
        )
        .unwrap();
        let after = xmp::load_sidecar_syncing_xmp(&photo, &rrdata);
        assert_eq!(
            after.tags.unwrap(),
            ["color:blue", "user:Paris", "user:beach"]
        );
        assert_eq!(
            xmp::extract_xmp_tags(&fs::read_to_string(xmp_path).unwrap()),
            ["Paris", "beach"]
        );
    }

    #[test]
    fn known_legacy_double_prefix_is_migrated_once() {
        let _card = CardMode::off();
        let dir = tempfile::tempdir().unwrap();
        let photo = dir.path().join("photo.jpg");
        fs::write(&photo, b"photo").unwrap();
        let sidecar = photo.with_extension("jpg.rrdata");
        let xmp_path = photo.with_extension("xmp");
        let metadata = ImageMetadata {
            tags: Some(vec!["user:beach".into(), "user:user:beach".into()]),
            ..Default::default()
        };
        fs::write(&sidecar, serde_json::to_vec(&metadata).unwrap()).unwrap();
        fs::write(
            &xmp_path,
            crate::metadata::xmp_dom::update(
                &crate::metadata::xmp_dom::SKELETON
                    .replace("<x:xmpmeta ", "<x:xmpmeta x:xmptk=\"RapidRAW\" "),
                0,
                None,
                metadata.tags.as_deref().unwrap(),
            )
            .unwrap(),
        )
        .unwrap();

        let loaded = xmp::load_sidecar_syncing_xmp(&photo, &sidecar);
        assert_eq!(loaded.tags, metadata.tags);
        xmp::sync_metadata_to_xmp(&photo, &sidecar, &loaded, false);
        assert_eq!(
            xmp::extract_xmp_tags(&fs::read_to_string(&xmp_path).unwrap()),
            ["beach", "user:beach"]
        );
        assert_eq!(
            xmp::load_sidecar_syncing_xmp(&photo, &sidecar).tags,
            metadata.tags
        );
    }

    #[test]
    fn editor_reload_waits_for_the_xmp_keyword_removal_transaction() {
        use std::sync::mpsc;
        use std::time::Duration;

        let _card = CardMode::off();
        let dir = tempfile::tempdir().unwrap();
        let photo = dir.path().join("photo.jpg");
        fs::write(&photo, b"photo").unwrap();
        let sidecar = photo.with_extension("jpg.rrdata");
        let xmp_path = photo.with_extension("xmp");
        fs::write(
            &xmp_path,
            crate::metadata::xmp_dom::update(
                crate::metadata::xmp_dom::SKELETON,
                0,
                None,
                &["Paris".into()],
            )
            .unwrap(),
        )
        .unwrap();
        let (entered, in_transaction) = mpsc::channel();
        let (resume, release) = mpsc::channel();
        std::thread::scope(|scope| {
            let photo_ref = &photo;
            let writer = scope.spawn(move || {
                modify_tags_for_path(
                    &path_str(photo_ref),
                    Some(false),
                    Some("user:Paris"),
                    |tags| {
                        entered.send(()).unwrap();
                        release.recv().unwrap();
                        tags.retain(|tag| tag != "user:Paris");
                    },
                )
                .unwrap();
            });
            in_transaction.recv_timeout(Duration::from_secs(5)).unwrap();
            let (done, loaded) = mpsc::channel();
            let sidecar_ref = &sidecar;
            let reader = scope.spawn(move || {
                done.send(xmp::load_sidecar_syncing_xmp(photo_ref, sidecar_ref))
                    .unwrap()
            });
            let early = loaded.recv_timeout(Duration::from_millis(100));
            resume.send(()).unwrap();
            writer.join().unwrap();
            assert!(matches!(early, Err(mpsc::RecvTimeoutError::Timeout)));
            assert!(
                loaded
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap()
                    .tags
                    .is_none()
            );
            reader.join().unwrap();
        });
        assert!(xmp::extract_xmp_tags(&fs::read_to_string(xmp_path).unwrap()).is_empty());
        assert!(tags_in(&sidecar).is_empty());
    }

    #[test]
    fn removing_ordinary_tag_drops_its_unmarked_user_prefixed_keyword() {
        let _card = CardMode::off();
        let dir = tempfile::tempdir().unwrap();
        let photo = dir.path().join("photo.jpg");
        fs::write(&photo, b"photo").unwrap();
        let sidecar = photo.with_extension("jpg.rrdata");
        let xmp_path = photo.with_extension("xmp");
        let metadata = ImageMetadata {
            tags: Some(vec!["user:beach".into()]),
            ..Default::default()
        };
        fs::write(&sidecar, serde_json::to_vec(&metadata).unwrap()).unwrap();
        fs::write(
            &xmp_path,
            crate::metadata::xmp_dom::update(
                crate::metadata::xmp_dom::SKELETON,
                4,
                None,
                &["user:beach".into()],
            )
            .unwrap(),
        )
        .unwrap();

        modify_tags_for_path(&path_str(&photo), Some(false), Some("user:beach"), |tags| {
            tags.retain(|tag| tag != "user:beach");
        })
        .unwrap();
        let packet = fs::read_to_string(&xmp_path).unwrap();
        assert!(xmp::extract_xmp_tags(&packet).is_empty());
        assert!(
            xmp::load_sidecar_syncing_xmp(&photo, &sidecar)
                .tags
                .is_none()
        );
    }

    #[test]
    fn removing_ordinary_tag_drops_its_keyword_from_a_lightroom_packet() {
        let _card = CardMode::off();
        let dir = tempfile::tempdir().unwrap();
        let photo = dir.path().join("photo.jpg");
        fs::write(&photo, b"photo").unwrap();
        let sidecar = photo.with_extension("jpg.rrdata");
        let xmp_path = photo.with_extension("xmp");
        let metadata = ImageMetadata {
            tags: Some(vec!["user:beach".into()]),
            ..Default::default()
        };
        fs::write(&sidecar, serde_json::to_vec(&metadata).unwrap()).unwrap();
        fs::write(&xmp_path, crate::metadata::xmp_dom::ADOBE_USER_BEACH_PACKET).unwrap();

        modify_tags_for_path(&path_str(&photo), Some(false), Some("user:beach"), |tags| {
            tags.retain(|tag| tag != "user:beach");
        })
        .unwrap();
        let packet = fs::read_to_string(&xmp_path).unwrap();
        assert!(xmp::extract_xmp_tags(&packet).is_empty());
        assert!(tags_in(&sidecar).is_empty());
        assert!(
            xmp::load_sidecar_syncing_xmp(&photo, &sidecar)
                .tags
                .is_none()
        );
    }

    #[test]
    fn removing_a_keyword_keeps_other_xmp_keywords_after_a_stale_metadata_sync() {
        let _card = CardMode::off();
        let dir = tempfile::tempdir().unwrap();
        let photo = dir.path().join("photo.jpg");
        fs::write(&photo, b"photo").unwrap();
        let sidecar = photo.with_extension("jpg.rrdata");
        let xmp = photo.with_extension("xmp");
        let stale = ImageMetadata {
            tags: Some(vec!["user:beach".into()]),
            ..Default::default()
        };
        fs::write(&sidecar, serde_json::to_vec(&stale).unwrap()).unwrap();
        fs::write(
            &xmp,
            crate::metadata::xmp_dom::update(
                &crate::metadata::xmp_dom::SKELETON
                    .replace("<x:xmpmeta ", "<x:xmpmeta x:xmptk=\"RapidRAW\" "),
                0,
                None,
                &["user:beach".into(), "Paris".into()],
            )
            .unwrap(),
        )
        .unwrap();

        modify_tags_for_path(&path_str(&photo), Some(false), Some("user:beach"), |tags| {
            tags.retain(|tag| tag != "user:beach");
        })
        .unwrap();
        xmp::sync_metadata_to_xmp(&photo, &sidecar, &stale, false);
        assert_eq!(tags_in(&sidecar), ["user:Paris"]);
        assert_eq!(
            xmp::extract_xmp_tags(&fs::read_to_string(&xmp).unwrap()),
            ["Paris"]
        );
    }

    #[test]
    fn tag_cleanup_and_user_edits_share_one_sidecar_transaction() {
        use std::sync::{
            atomic::{AtomicBool, Ordering},
            mpsc,
        };
        use std::time::Duration;
        let _mode = CardMode::off();
        let f = folders();
        let sidecar = f.library.join("IMG_0001.jpg.rrdata");
        let mut original: serde_json::Value =
            serde_json::from_slice(&fs::read(&sidecar).unwrap()).unwrap();
        original["stack"] = serde_json::json!({"id":"burst", "position":0});
        original["appliedPreset"] = serde_json::json!({"id":"preset"});
        original["exportFraming"] = serde_json::json!({"version":1});
        original["denoise"] = serde_json::json!({"version":1});
        fs::write(&sidecar, serde_json::to_vec(&original).unwrap()).unwrap();
        let root = path_str(&f.library);
        let (entered_tx, entered_rx) = mpsc::channel();
        let (allow_tx, allow_rx) = mpsc::channel();
        let allow_rx = Mutex::new(allow_rx);
        let cleaner = std::thread::spawn(move || {
            let first = AtomicBool::new(true);
            clear_tags_in_tree(&root, None, |tag| {
                if first.swap(false, Ordering::SeqCst) {
                    entered_tx.send(()).unwrap();
                    allow_rx.lock().unwrap().recv().unwrap();
                }
                tag.starts_with(USER_TAG_PREFIX) || tag.starts_with(COLOR_TAG_PREFIX)
            })
            .unwrap()
        });
        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let target = sidecar.clone();
        let (ready_tx, ready_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let writer = std::thread::spawn(move || {
            ready_tx.send(()).unwrap();
            crate::metadata::sidecar::update_sidecar_file(&target, |m| {
                m.rating = 5;
                m.adjustments = serde_json::json!({"exposure":1.25});
                m.tags.get_or_insert_with(Vec::new).push("user:new".into());
            })
            .unwrap();
            done_tx.send(()).unwrap();
        });
        ready_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let premature = done_rx.recv_timeout(Duration::from_millis(150));
        allow_tx.send(()).unwrap();
        assert_eq!(cleaner.join().unwrap(), 1);
        writer.join().unwrap();
        assert!(
            premature.is_err(),
            "rating writer entered during tag transaction"
        );
        let saved: serde_json::Value = serde_json::from_slice(&fs::read(sidecar).unwrap()).unwrap();
        assert_eq!(saved["rating"], 5);
        assert_eq!(saved["adjustments"]["exposure"], 1.25);
        assert_eq!(
            saved["tags"],
            serde_json::json!(["user:keep", "color:red", "user:new"])
        );
        for key in crate::metadata::sidecar::SIDECAR_OWNED_FIELDS {
            assert_eq!(saved[key], original[key]);
        }
    }

    #[test]
    fn ai_tag_cleanup_never_touches_the_card() {
        let f = folders();
        let _mode = CardMode::on(&f.card);
        let before = snapshot(&f.card);
        let keep_user =
            |tag: &str| tag.starts_with(COLOR_TAG_PREFIX) || tag.starts_with(USER_TAG_PREFIX);

        assert_eq!(
            clear_tags_in_tree(&path_str(&f.dcim), Some(true), keep_user).unwrap_err(),
            CARD_READ_ONLY_ERROR
        );
        let parent = f.card.parent().unwrap();
        assert_eq!(
            clear_tags_in_tree(&path_str(parent), Some(true), keep_user).unwrap(),
            1
        );
        assert_eq!(snapshot(&f.card), before);
        assert_eq!(
            tags_in(&f.library.join("IMG_0001.jpg.rrdata")),
            vec!["user:keep", "color:red"]
        );
    }

    #[test]
    fn clearing_all_tags_keeps_a_label_that_rapidready_saved_as_a_user_tag() {
        let _card = CardMode::off();
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.jpg"), b"photo").unwrap();
        let sidecar = dir.path().join("a.jpg.rrdata");
        // As RapidReady leaves it: `user:` added to our `color:green`, no top-level `color`.
        fs::write(
            &sidecar,
            r#"{"version":1,"rating":0,"adjustments":null,"flag":null,"tags":["user:color:green","user:trip"]}"#,
        )
        .unwrap();

        let keep_color = |tag: &str| tag.starts_with(COLOR_TAG_PREFIX);
        assert_eq!(
            clear_tags_in_tree(&path_str(dir.path()), None, keep_color).unwrap(),
            1
        );
        assert_eq!(tags_in(&sidecar), vec!["color:green"]);
    }

    #[test]
    fn clearing_all_tags_never_touches_the_card() {
        let f = folders();
        let _mode = CardMode::on(&f.card);
        let before = snapshot(&f.card);
        let keep_color = |tag: &str| tag.starts_with(COLOR_TAG_PREFIX);

        assert_eq!(
            clear_tags_in_tree(&path_str(&f.card), None, keep_color).unwrap_err(),
            CARD_READ_ONLY_ERROR
        );
        let parent = f.card.parent().unwrap();
        assert_eq!(
            clear_tags_in_tree(&path_str(parent), None, keep_color).unwrap(),
            1
        );
        assert_eq!(snapshot(&f.card), before);
        assert_eq!(
            tags_in(&f.library.join("IMG_0001.jpg.rrdata")),
            vec!["color:red"]
        );
    }

    #[test]
    fn tag_edits_refuse_the_card() {
        let f = folders();
        let add = |tags: &mut Vec<String>| tags.push("user:new".to_string());
        {
            let _mode = CardMode::on(&f.card);
            let before = snapshot(&f.card);
            let photo = path_str(&f.dcim.join("IMG_0001.jpg"));
            assert_eq!(
                modify_tags_for_path(&photo, Some(true), None, add).unwrap_err(),
                CARD_READ_ONLY_ERROR
            );
            assert_eq!(snapshot(&f.card), before);
        }
        let _mode = CardMode::off();
        modify_tags_for_path(&path_str(&f.library.join("IMG_0001.jpg")), None, None, add).unwrap();
        assert!(tags_in(&f.library.join("IMG_0001.jpg.rrdata")).contains(&"user:new".to_string()));
    }
}

#[cfg(test)]
mod tag_write_tests {
    use super::*;

    #[test]
    fn paths_that_could_not_be_written_are_reported_and_the_rest_are_saved() {
        let dir = tempfile::tempdir().unwrap();
        let good_a = dir.path().join("a.jpg");
        let good_b = dir.path().join("b.jpg");
        let bad = dir.path().join("missing").join("c.jpg");
        std::fs::write(&good_a, b"x").unwrap();
        std::fs::write(&good_b, b"x").unwrap();
        let paths: Vec<String> = [&good_a, &bad, &good_b]
            .iter()
            .map(|p| p.to_string_lossy().to_string())
            .collect();

        let tag = "user:2026".to_string();
        let failed =
            modify_tags_for_paths(&paths, None, "add tag", None, |tags| tags.push(tag.clone()));
        assert_eq!(failed, vec![bad.to_string_lossy().to_string()]);
        for photo in [&good_a, &good_b] {
            let (_, sidecar) = parse_virtual_path(&photo.to_string_lossy());
            assert_eq!(
                crate::metadata::sidecar::load_sidecar(&sidecar).tags,
                Some(vec![tag.clone()])
            );
        }

        let failed = modify_tags_for_paths(&paths, None, "remove tag", Some(&tag), |tags| {
            tags.retain(|t| t != &tag)
        });
        assert_eq!(failed, vec![bad.to_string_lossy().to_string()]);
    }
}
