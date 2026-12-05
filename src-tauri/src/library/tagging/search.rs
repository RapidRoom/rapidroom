//! Text search and "Find similar" over the CLIP embeddings stored by the tagging pass.
//! Everything runs on this machine; nothing here downloads a model.

use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Manager, State};

use super::embeddings::{self, FolderEmbeddings};
use crate::app::state::AppState;
use crate::library::sidecars::parse_virtual_path;

/// At most this many photos are shown for one search.
const MAX_RESULTS: usize = 200;
/// Text results within this cosine distance of the best match are kept. CLIP's text-to-image
/// scores are bunched (on 43 real photos the best was 0.18-0.29 and the median only 0.02-0.05
/// below it), so a wider margin keeps almost everything.
const TEXT_MARGIN: f32 = 0.03;
/// "Find similar" keeps photos at least this similar to the chosen one. Unrelated photos still
/// score about 0.78 (median over 43 real photos), so the bar sits above that.
const SIMILAR_MIN_SCORE: f32 = 0.85;

pub const AI_SEARCH_UNAVAILABLE: &str = "ai-search-unavailable";

#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SimilarityMatch {
    pub path: String,
    pub score: f32,
}

#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SimilarityResults {
    pub matches: Vec<SimilarityMatch>,
    /// How many of the searched photos have an embedding yet.
    pub indexed: usize,
    pub total: usize,
}

/// Loads each folder's store once and looks up the photos in `paths`. Virtual copies share
/// their source file's embedding.
struct Lookup<'a> {
    cache_dir: &'a Path,
    stores: HashMap<PathBuf, FolderEmbeddings>,
}

impl<'a> Lookup<'a> {
    fn new(cache_dir: &'a Path) -> Self {
        Self {
            cache_dir,
            stores: HashMap::new(),
        }
    }

    fn embedding(&mut self, path: &str) -> Option<Vec<f32>> {
        let (source, _) = parse_virtual_path(path);
        let folder = source.parent()?.to_path_buf();
        let name = source.file_name()?.to_string_lossy().into_owned();
        let cache_dir = self.cache_dir;
        self.stores
            .entry(folder)
            .or_insert_with_key(|folder| embeddings::load(cache_dir, folder))
            .get(&name)
    }
}

fn rank_paths(
    cache_dir: &Path,
    query: &[f32],
    paths: &[String],
    keep: impl Fn(Vec<(String, f32)>) -> Vec<(String, f32)>,
) -> SimilarityResults {
    let mut lookup = Lookup::new(cache_dir);
    let candidates: Vec<(String, Vec<f32>)> = paths
        .iter()
        .filter_map(|path| Some((path.clone(), lookup.embedding(path)?)))
        .collect();
    let indexed = candidates.len();
    let matches = keep(embeddings::rank(query, candidates, MAX_RESULTS))
        .into_iter()
        .map(|(path, score)| SimilarityMatch { path, score })
        .collect();
    SimilarityResults {
        matches,
        indexed,
        total: paths.len(),
    }
}

pub fn rank_by_text_embedding(
    cache_dir: &Path,
    query: &[f32],
    paths: &[String],
) -> SimilarityResults {
    rank_paths(cache_dir, query, paths, |ranked| {
        embeddings::keep_close_to_best(ranked, TEXT_MARGIN)
    })
}

pub fn rank_by_image_embedding(
    cache_dir: &Path,
    query: &[f32],
    paths: &[String],
) -> SimilarityResults {
    rank_paths(cache_dir, query, paths, |mut ranked| {
        ranked.retain(|(_, score)| *score >= SIMILAR_MIN_SCORE);
        ranked
    })
}

fn cache_dir(app_handle: &AppHandle) -> Result<PathBuf, String> {
    app_handle.path().app_cache_dir().map_err(|e| e.to_string())
}

/// AI search is part of AI tagging: with tagging off, both commands refuse, even when
/// embeddings from an earlier pass are still in the cache.
fn require_ai_tagging(app_handle: &AppHandle) -> Result<(), String> {
    let settings = crate::app::settings::load_settings(app_handle.clone())?;
    if settings.enable_ai_tagging.unwrap_or(false) {
        Ok(())
    } else {
        Err(AI_SEARCH_UNAVAILABLE.to_string())
    }
}

/// The CLIP model, only when AI tagging is on and the model is already downloaded.
async fn local_clip_models(
    app_handle: &AppHandle,
    state: &State<'_, AppState>,
) -> Result<std::sync::Arc<crate::ai::models::ClipModels>, String> {
    require_ai_tagging(app_handle)?;
    if !crate::ai::models::clip_models_downloaded(app_handle) {
        return Err(AI_SEARCH_UNAVAILABLE.to_string());
    }
    crate::ai::models::get_or_init_clip_models(app_handle, &state.ai_state, &state.ai_init_lock)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn search_images_by_text(
    query: String,
    paths: Vec<String>,
    app_handle: AppHandle,
    state: State<'_, AppState>,
) -> Result<SimilarityResults, String> {
    let query = query.trim().to_string();
    if query.is_empty() {
        return Err("empty query".to_string());
    }
    let cache_dir = cache_dir(&app_handle)?;
    let clip_models = local_clip_models(&app_handle, &state).await?;
    tokio::task::spawn_blocking(move || {
        let mut text_embedding =
            super::clip_text_embedding(&query, &clip_models.model, &clip_models.tokenizer)
                .map_err(|e| e.to_string())?;
        embeddings::normalize(&mut text_embedding);
        Ok(rank_by_text_embedding(&cache_dir, &text_embedding, &paths))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn find_similar_images(
    path: String,
    paths: Vec<String>,
    app_handle: AppHandle,
    state: State<'_, AppState>,
) -> Result<SimilarityResults, String> {
    require_ai_tagging(&app_handle)?;
    let cache_dir = cache_dir(&app_handle)?;
    let stored = Lookup::new(&cache_dir).embedding(&path);
    let query = match stored {
        Some(query) => query,
        None => {
            // Not indexed yet: embed this one photo now, from its thumbnail.
            let clip_models = local_clip_models(&app_handle, &state).await?;
            let gpu_context =
                crate::render::gpu::context::get_or_init_gpu_context(&state, &app_handle).ok();
            let image = crate::library::thumbnails::get_cached_or_generate_thumbnail_image(
                &path,
                &app_handle,
                gpu_context.as_ref(),
            )
            .map_err(|e| e.to_string())?;
            let mut embedding =
                super::clip_image_embedding(&image, &clip_models.model, &clip_models.tokenizer)
                    .map_err(|e| e.to_string())?;
            embeddings::normalize(&mut embedding);
            store_one(&cache_dir, &path, &embedding);
            embedding
        }
    };
    let mut paths = paths;
    if !paths.contains(&path) {
        paths.push(path);
    }
    Ok(rank_by_image_embedding(&cache_dir, &query, &paths))
}

fn store_one(cache_dir: &Path, path: &str, embedding: &[f32]) {
    let (source, _) = parse_virtual_path(path);
    let (Some(folder), Some(name), Some(fingerprint)) = (
        source.parent(),
        source.file_name(),
        embeddings::Fingerprint::of(&source),
    ) else {
        return;
    };
    let mut store = embeddings::load(cache_dir, folder);
    store.insert(name.to_string_lossy().into_owned(), fingerprint, embedding);
    if let Err(e) = embeddings::save(cache_dir, folder, &store) {
        log::warn!("Could not save CLIP embedding: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use embeddings::{EMBEDDING_DIM, Fingerprint};

    fn axis(i: usize, j: usize, mix: f32) -> Vec<f32> {
        let mut v = vec![0.0; EMBEDDING_DIM];
        v[i] = 1.0;
        v[j] = mix;
        embeddings::normalize(&mut v);
        v
    }

    fn fp() -> Fingerprint {
        Fingerprint {
            size: 1,
            modified_ns: 1,
        }
    }

    fn library(cache: &Path) -> Vec<String> {
        let mut a = FolderEmbeddings::default();
        a.insert("dog.jpg".into(), fp(), &axis(0, 1, 0.1));
        a.insert("dog2.jpg".into(), fp(), &axis(0, 1, 0.3));
        a.insert("street.jpg".into(), fp(), &axis(2, 1, 0.1));
        embeddings::save(cache, Path::new("/lib/a"), &a).unwrap();
        let mut b = FolderEmbeddings::default();
        b.insert("dog3.ARW".into(), fp(), &axis(0, 1, 0.2));
        embeddings::save(cache, Path::new("/lib/b"), &b).unwrap();
        [
            "/lib/a/dog.jpg",
            "/lib/a/dog2.jpg",
            "/lib/a/street.jpg",
            "/lib/b/dog3.ARW",
            "/lib/b/dog3.ARW?vc=2",
            "/lib/b/new.jpg",
        ]
        .map(String::from)
        .to_vec()
    }

    #[test]
    fn text_search_ranks_across_folders_and_counts_unindexed_photos() {
        let cache = tempfile::tempdir().unwrap();
        let paths = library(cache.path());
        let results = rank_by_text_embedding(cache.path(), &axis(0, 1, 0.0), &paths);
        let found: Vec<&str> = results.matches.iter().map(|m| m.path.as_str()).collect();
        assert_eq!(
            found,
            // dog2 scores 0.958, more than TEXT_MARGIN below the best (0.995).
            ["/lib/a/dog.jpg", "/lib/b/dog3.ARW", "/lib/b/dog3.ARW?vc=2"]
        );
        assert_eq!(results.indexed, 5);
        assert_eq!(results.total, 6);
    }

    #[test]
    fn find_similar_drops_unrelated_photos() {
        let cache = tempfile::tempdir().unwrap();
        let paths = library(cache.path());
        let query = Lookup::new(cache.path())
            .embedding("/lib/a/dog.jpg")
            .unwrap();
        let results = rank_by_image_embedding(cache.path(), &query, &paths);
        assert_eq!(results.matches[0].path, "/lib/a/dog.jpg");
        assert!(
            results
                .matches
                .iter()
                .all(|m| m.path != "/lib/a/street.jpg")
        );
        assert_eq!(results.matches.len(), 4);
    }
}
