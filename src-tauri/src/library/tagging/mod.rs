use crate::metadata::xmp::rapidroom as xmp;
pub mod candidates;
pub mod embeddings;
pub mod hierarchy;
pub mod search;

use anyhow::Result;
use futures::stream::{self, StreamExt};
use image::{DynamicImage, imageops::FilterType};
use ndarray::{Array, Axis, Ix2};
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
#[path = "rapidroom_mod.rs"]
mod rapidroom_mod;
use rapidroom_mod::*;
pub use rapidroom_mod::{clip_image_embedding, clip_text_embedding};
// Re-exported so `tagging::generate_tags_and_embedding_with_clip` stays. Callers are tests.
#[allow(unused_imports)]
pub use rapidroom_mod::generate_tags_and_embedding_with_clip;

use crate::ai::models::ClipModels;
use crate::catalog::keywords::{Moves, clean_name, path_key, rewrite_lists};
pub use crate::metadata::sidecar::{COLOR_TAG_PREFIX, USER_TAG_PREFIX};

const CLIP_INPUT_SIZE: usize = 224;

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

fn needs_ai_tags(path: &Path) -> bool {
    let (_, sidecar_path) = parse_virtual_path(&path.to_string_lossy());
    match crate::metadata::sidecar::load_sidecar(&sidecar_path).legacy_tags() {
        None => true,
        Some(tags) => !tags
            .iter()
            .any(|tag| !tag.starts_with(COLOR_TAG_PREFIX) && !tag.starts_with(USER_TAG_PREFIX)),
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
        let since = crate::library::rapidroom_moved_photos::now();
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
                let _ = app_handle_clone.emit("indexing-error", e.to_string());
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
            since,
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

pub(crate) fn modify_tags_for_path(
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
            let mut tags = current.legacy_tags().unwrap_or_default();
            let before = xmp::xmp_label(&tags);
            if xmp_sync.is_some() {
                xmp::import_xmp_subjects(&source_path, &sidecar_path, &mut tags, current);
            }
            modify_fn(&mut tags);
            tags.sort_unstable();
            tags.dedup();
            label_changed.set(before != xmp::xmp_label(&tags));
            current.set_legacy_tags(tags);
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
pub async fn clear_ai_tags(
    root_path: String,
    app_handle: AppHandle,
) -> Result<Option<usize>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if crate::library::offline::is_away(&root_path) {
            return Ok(None);
        }
        clear_ai_tags_in_tree(&root_path, xmp_sync_setting(&app_handle)).map(Some)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn clear_all_tags(
    root_path: String,
    app_handle: AppHandle,
) -> Result<Option<usize>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if crate::library::offline::is_away(&root_path) {
            return Ok(None);
        }
        // Keep only color tags, remove AI and user tags
        clear_tags_in_tree(&root_path, xmp_sync_setting(&app_handle), |tag| {
            tag.starts_with(COLOR_TAG_PREFIX)
        })
        .map(Some)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[cfg(test)]
#[path = "rapidroom_tagging_pruning_tests.rs"]
mod pruning_tests;

#[cfg(test)]
#[path = "rapidroom_tagging_card_mode_tests.rs"]
mod card_mode_tests;

#[cfg(test)]
#[path = "rapidroom_tagging_tag_write_tests.rs"]
mod tag_write_tests;

pub fn clip_embeddings(
    clip: &ClipModels,
    image: Option<&DynamicImage>,
    texts: &[String],
) -> Result<(Vec<f32>, Vec<Vec<f32>>)> {
    let image_input = match image {
        Some(image) => preprocess_clip_image(image),
        None => Array::zeros((1, 3, CLIP_INPUT_SIZE, CLIP_INPUT_SIZE)),
    };
    let text_inputs: Vec<String> = if texts.is_empty() {
        vec!["a photo".to_string()]
    } else {
        texts.to_vec()
    };

    let encodings = clip
        .tokenizer
        .encode_batch(text_inputs.clone(), true)
        .map_err(|e| anyhow::anyhow!(e.to_string()))?;

    let max_len = encodings
        .iter()
        .map(|e| e.get_ids().len())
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
        ids.resize(max_len, 0);
        mask.resize(max_len, 0);
        ids_data.extend_from_slice(&ids);
        mask_data.extend_from_slice(&mask);
    }

    let ids_array = Array::from_shape_vec((text_inputs.len(), max_len), ids_data)?;
    let mask_array = Array::from_shape_vec((text_inputs.len(), max_len), mask_data)?;

    let image_val = Tensor::from_array(image_input.into_dyn().as_standard_layout().into_owned())?;
    let ids_val = Tensor::from_array(ids_array.into_dyn().as_standard_layout().into_owned())?;
    let mask_val = Tensor::from_array(mask_array.into_dyn().as_standard_layout().into_owned())?;

    let (image_embeds, text_embeds) = clip.model.lock().unwrap().run(|session| {
        let outputs = session.run(ort::inputs![&ids_val, &image_val, &mask_val])?;
        let embeds = |name: &str| -> Result<Array<f32, Ix2>> {
            Ok(outputs[name]
                .try_extract_array::<f32>()?
                .to_owned()
                .into_dimensionality::<Ix2>()?)
        };
        Ok((embeds("image_embeds")?, embeds("text_embeds")?))
    })?;

    let image_embed = normalized(image_embeds.row(0).iter().copied());
    let text_embeds = if texts.is_empty() {
        Vec::new()
    } else {
        text_embeds
            .axis_iter(Axis(0))
            .map(|row| normalized(row.iter().copied()))
            .collect()
    };
    Ok((image_embed, text_embeds))
}

fn normalized(values: impl Iterator<Item = f32>) -> Vec<f32> {
    let values: Vec<f32> = values.collect();
    let norm = values.iter().map(|v| v * v).sum::<f32>().sqrt();
    if norm > 0.0 {
        values.iter().map(|v| v / norm).collect()
    } else {
        values
    }
}

fn normalize_keywords(keywords: Vec<Vec<String>>) -> Vec<Vec<String>> {
    let mut normalized: Vec<Vec<String>> = Vec::new();
    for keyword in keywords {
        let path: Vec<String> = keyword.iter().filter_map(|name| clean_name(name)).collect();
        if !path.is_empty() && !normalized.iter().any(|p| path_key(p) == path_key(&path)) {
            normalized.push(path);
        }
    }
    normalized
}

#[tauri::command(async)]
pub fn add_keywords_for_paths(
    paths: Vec<String>,
    keywords: Vec<Vec<String>>,
    from_ai: Option<bool>,
) -> Result<Vec<crate::library::sidecars::UnsavedPhoto>, String> {
    let keywords = normalize_keywords(keywords);
    let keys: HashSet<String> = keywords.iter().map(|k| path_key(k)).collect();
    let from_ai = from_ai.unwrap_or(false);
    let unsaved =
        crate::library::sidecars::update_keyword_metadata_for_paths(&paths, |metadata| {
            let meta = &mut metadata.meta;
            let present: HashSet<String> = meta.keywords.iter().map(|k| path_key(k)).collect();
            let fresh: Vec<Vec<String>> = keywords
                .iter()
                .filter(|keyword| !present.contains(&path_key(keyword)))
                .cloned()
                .collect();
            if from_ai {
                rewrite_lists(
                    &mut meta.keywords,
                    &mut meta.from_ai,
                    &Moves::default(),
                    &[],
                    &fresh,
                );
            } else {
                meta.keywords.extend(fresh);
                meta.from_ai
                    .retain(|keyword| !keys.contains(&path_key(keyword)));
            }
        })?;
    crate::catalog::keywords::note_added(keywords);
    Ok(unsaved)
}

#[tauri::command(async)]
pub fn remove_keywords_for_paths(
    paths: Vec<String>,
    keywords: Vec<Vec<String>>,
) -> Result<Vec<crate::library::sidecars::UnsavedPhoto>, String> {
    let keywords = normalize_keywords(keywords);
    let keys: HashSet<String> = keywords.iter().map(|k| path_key(k)).collect();
    let unsaved =
        crate::library::sidecars::update_keyword_metadata_for_paths(&paths, |metadata| {
            metadata
                .meta
                .keywords
                .retain(|keyword| !keys.contains(&path_key(keyword)));
            metadata
                .meta
                .from_ai
                .retain(|keyword| !keys.contains(&path_key(keyword)));
        })?;
    crate::catalog::changed("keywords");
    Ok(unsaved)
}
