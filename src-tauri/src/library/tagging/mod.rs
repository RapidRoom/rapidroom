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
#[path = "rapidroom_mod.rs"]
mod rapidroom_mod;
use rapidroom_mod::*;
pub use rapidroom_mod::{clip_image_embedding, clip_text_embedding};
// Re-exported so `tagging::generate_tags_and_embedding_with_clip` stays. Callers are tests.
#[allow(unused_imports)]
pub use rapidroom_mod::generate_tags_and_embedding_with_clip;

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
    match crate::metadata::sidecar::load_sidecar(&sidecar_path).tags {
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

#[cfg(test)]
#[path = "rapidroom_tagging_pruning_tests.rs"]
mod pruning_tests;

#[cfg(test)]
#[path = "rapidroom_tagging_card_mode_tests.rs"]
mod card_mode_tests;

#[cfg(test)]
#[path = "rapidroom_tagging_tag_write_tests.rs"]
mod tag_write_tests;
