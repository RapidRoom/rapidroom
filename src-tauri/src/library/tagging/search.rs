//! Text search and "Find similar" over the CLIP embeddings stored by the tagging pass.
//! Everything runs on this machine; nothing here downloads a model.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use tauri::{AppHandle, Manager, State};

use super::embeddings::{self, FolderEmbeddings};
use crate::app::state::AppState;
use crate::library::sidecars::parse_virtual_path;

/// At most this many photos are shown for one text search.
const MAX_RESULTS: usize = 200;
/// At most this many nearest fallback photos are shown when a text search has no close matches
/// (`best < TEXT_MIN_SCORE`), so absent subjects do not flood the grid.
const WEAK_MAX_RESULTS: usize = 20;
/// Text results within this fraction below the best match (12%) are kept, clamped at
/// `TEXT_MIN_SCORE` whenever the best match clears the floor. Tuned on 2,000 real photos across
/// 32 hand-labelled queries (24 present, 8 absent): relative 12% + 0.25 floor lifted macro F1
/// from 0.610 to 0.700 while cutting absent-query results from 50.9 to 13.4 on average.
const TEXT_RELATIVE_MARGIN: f32 = 0.12;
/// Below this best text score nothing really matches; the nearest photos (up to
/// `WEAK_MAX_RESULTS`) are still shown, marked as weak. On 2,000 real photos, absent queries
/// peaked at 0.234-0.271 (so 0.22 flagged 0/8); 0.25 flags 5/8 absent queries and 1/24 present
/// queries. Wrapping the query as "a photo of ..." still gave no separation gain on 2,000 photos
/// (mean top-1 z-score 4.25 vs 4.25), so the query is used as typed.
const TEXT_MIN_SCORE: f32 = 0.25;
/// "Find similar" keeps photos at least this similar to the chosen one, capped at
/// `SIMILAR_MAX_RESULTS` (including the seed). On 2,000 real photos across 20 hand-labelled
/// seeds, 0.85 kept 0 false positives on singleton scenes while capping at 30 lifted strict F1
/// from 0.620 to 0.706 and broad F1 from 0.577 to 0.628 by trimming long-tail scene bleed.
const SIMILAR_MIN_SCORE: f32 = 0.85;
const SIMILAR_MAX_RESULTS: usize = 30;

pub const AI_SEARCH_UNAVAILABLE: &str = "ai-search-unavailable";

pub const SEARCH_INDEX_STARTED: &str = "search-index-started";
pub const SEARCH_INDEX_PROGRESS: &str = "search-index-progress";
pub const SEARCH_INDEX_FINISHED: &str = "search-index-finished";
pub const SEARCH_INDEX_CANCELLED: &str = "search-index-cancelled";

/// Cancel and pause for the search-index backfill. Each run takes a new generation, so a cancel
/// only stops the run it was meant for.
pub struct SearchIndexControl {
    generation: AtomicU64,
    cancelled: AtomicBool,
    paused: AtomicBool,
}

impl SearchIndexControl {
    const fn new() -> Self {
        Self {
            generation: AtomicU64::new(0),
            cancelled: AtomicBool::new(false),
            paused: AtomicBool::new(false),
        }
    }

    pub fn begin(&self) -> u64 {
        self.cancelled.store(false, Ordering::SeqCst);
        self.generation.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub fn should_stop(&self, run: u64) -> bool {
        self.cancelled.load(Ordering::SeqCst) || self.generation.load(Ordering::SeqCst) != run
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    pub fn set_tagging_enabled(&self, enabled: bool) {
        if !enabled {
            self.cancel();
        }
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::SeqCst)
    }

    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::SeqCst);
    }
}

pub static SEARCH_INDEX: SearchIndexControl = SearchIndexControl::new();

#[tauri::command]
pub fn cancel_search_index() {
    SEARCH_INDEX.cancel();
}

/// The library calls this when the editor opens or closes, so the backfill leaves the CPU and
/// GPU to editing.
#[tauri::command]
pub fn set_search_index_paused(paused: bool) {
    SEARCH_INDEX.set_paused(paused);
}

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
    /// Text search only: even the best photo scored below `TEXT_MIN_SCORE`.
    pub weak: bool,
}

/// A photo in view, with the modification time (seconds) the library listing shows for it.
#[derive(Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Photo {
    pub path: String,
    pub modified: u64,
}

/// Loads each folder's store once and looks up the photos in view. Virtual copies share their
/// source file's embedding. An embedding made from another version of the file counts as missing.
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

    fn store(&mut self, folder: PathBuf) -> &FolderEmbeddings {
        let cache_dir = self.cache_dir;
        self.stores
            .entry(folder)
            .or_insert_with_key(|folder| embeddings::load(cache_dir, folder))
    }

    /// Checked against the listing's modification time: no `stat` per photo.
    fn embedding(&mut self, photo: &Photo) -> Option<Vec<f32>> {
        let (source, _) = parse_virtual_path(&photo.path);
        let name = source.file_name()?.to_string_lossy().into_owned();
        self.store(source.parent()?.to_path_buf())
            .get_listed(&name, photo.modified)
    }

    /// Checked against the file's size and modification time, for the one photo a search starts from.
    fn current_embedding(&mut self, path: &str) -> Option<Vec<f32>> {
        let (source, _) = parse_virtual_path(path);
        let fingerprint = embeddings::Fingerprint::of(&source)?;
        let name = source.file_name()?.to_string_lossy().into_owned();
        self.store(source.parent()?.to_path_buf())
            .get_current(&name, fingerprint)
    }
}

fn rank_paths(
    cache_dir: &Path,
    query: &[f32],
    photos: &[Photo],
    keep: impl Fn(Vec<(String, f32)>) -> Vec<(String, f32)>,
) -> SimilarityResults {
    let mut lookup = Lookup::new(cache_dir);
    let candidates: Vec<(String, Vec<f32>)> = photos
        .iter()
        .filter_map(|photo| Some((photo.path.clone(), lookup.embedding(photo)?)))
        .collect();
    let indexed = candidates.len();
    let matches = keep(embeddings::rank(query, candidates, MAX_RESULTS))
        .into_iter()
        .map(|(path, score)| SimilarityMatch { path, score })
        .collect();
    SimilarityResults {
        matches,
        indexed,
        total: photos.len(),
        weak: false,
    }
}

pub fn rank_by_text_embedding(
    cache_dir: &Path,
    query: &[f32],
    photos: &[Photo],
) -> SimilarityResults {
    let mut results = rank_paths(cache_dir, query, photos, |ranked| {
        let weak = ranked
            .first()
            .is_some_and(|(_, score)| *score < TEXT_MIN_SCORE);
        let mut kept =
            embeddings::keep_within_relative_margin(ranked, TEXT_RELATIVE_MARGIN, TEXT_MIN_SCORE);
        if weak {
            kept.truncate(WEAK_MAX_RESULTS);
        }
        kept
    });
    results.weak = results
        .matches
        .first()
        .is_some_and(|best| best.score < TEXT_MIN_SCORE);
    results
}

pub fn rank_by_image_embedding(
    cache_dir: &Path,
    query: &[f32],
    photos: &[Photo],
) -> SimilarityResults {
    rank_paths(cache_dir, query, photos, |mut ranked| {
        ranked.retain(|(_, score)| *score >= SIMILAR_MIN_SCORE);
        ranked.truncate(SIMILAR_MAX_RESULTS);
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
    photos: Vec<Photo>,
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
        Ok(rank_by_text_embedding(&cache_dir, &text_embedding, &photos))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn find_similar_images(
    path: String,
    photos: Vec<Photo>,
    app_handle: AppHandle,
    state: State<'_, AppState>,
) -> Result<SimilarityResults, String> {
    require_ai_tagging(&app_handle)?;
    let cache_dir = cache_dir(&app_handle)?;
    let stored = Lookup::new(&cache_dir).current_embedding(&path);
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
    let mut photos = photos;
    if !photos.iter().any(|photo| photo.path == path) {
        let modified = embeddings::Fingerprint::of(&parse_virtual_path(&path).0)
            .map_or(0, |fingerprint| fingerprint.modified_secs());
        photos.push(Photo { path, modified });
    }
    Ok(rank_by_image_embedding(&cache_dir, &query, &photos))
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

    const MODIFIED: u64 = 1_700_000_000;

    fn fp() -> Fingerprint {
        Fingerprint {
            size: 1,
            modified_ns: MODIFIED * 1_000_000_000 + 123_456_789,
        }
    }

    fn photo(path: &str, modified: u64) -> Photo {
        Photo {
            path: path.into(),
            modified,
        }
    }

    fn library(cache: &Path) -> Vec<Photo> {
        let mut a = FolderEmbeddings::default();
        a.insert("dog.jpg".into(), fp(), &axis(0, 1, 0.1));
        a.insert("dog2.jpg".into(), fp(), &axis(0, 1, 0.6));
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
        .map(|path| photo(path, MODIFIED))
        .to_vec()
    }

    /// Unit vector whose cosine similarity with `axis(0, 1, 0.0)` is `cos`.
    fn with_cosine(cos: f32) -> Vec<f32> {
        let mut v = vec![0.0; EMBEDDING_DIM];
        v[0] = cos;
        v[1] = (1.0 - cos * cos).max(0.0).sqrt();
        embeddings::normalize(&mut v);
        v
    }

    #[test]
    fn text_search_ranks_across_folders_and_counts_unindexed_photos() {
        let cache = tempfile::tempdir().unwrap();
        let paths = library(cache.path());
        let results = rank_by_text_embedding(cache.path(), &axis(0, 1, 0.0), &paths);
        let found: Vec<&str> = results.matches.iter().map(|m| m.path.as_str()).collect();
        assert_eq!(
            found,
            // dog2 scores 0.857, more than TEXT_RELATIVE_MARGIN (12%) below the best (0.995).
            ["/lib/a/dog.jpg", "/lib/b/dog3.ARW", "/lib/b/dog3.ARW?vc=2"]
        );
        assert_eq!(results.indexed, 5);
        assert_eq!(results.total, 6);
    }

    #[test]
    fn text_search_uses_relative_margin_and_floor_on_clip_score_range() {
        let cache = tempfile::tempdir().unwrap();
        let query = axis(0, 1, 0.0);

        // High-confidence query (best = 0.34): 12% margin keeps 0.305 (0.035 below best), drops 0.29.
        let mut strong = FolderEmbeddings::default();
        strong.insert("best.jpg".into(), fp(), &with_cosine(0.34));
        strong.insert("good.jpg".into(), fp(), &with_cosine(0.305));
        strong.insert("tail.jpg".into(), fp(), &with_cosine(0.29));
        embeddings::save(cache.path(), Path::new("/strong"), &strong).unwrap();
        let strong_paths = ["/strong/best.jpg", "/strong/good.jpg", "/strong/tail.jpg"]
            .map(|path| photo(path, MODIFIED))
            .to_vec();
        let results = rank_by_text_embedding(cache.path(), &query, &strong_paths);
        assert!(!results.weak);
        let found: Vec<&str> = results.matches.iter().map(|m| m.path.as_str()).collect();
        assert_eq!(found, ["/strong/best.jpg", "/strong/good.jpg"]);

        // Borderline query (best = 0.26): floor clamps cut-off at 0.25, dropping 0.24 noise.
        let mut borderline = FolderEmbeddings::default();
        borderline.insert("hit.jpg".into(), fp(), &with_cosine(0.26));
        borderline.insert("noise.jpg".into(), fp(), &with_cosine(0.24));
        embeddings::save(cache.path(), Path::new("/border"), &borderline).unwrap();
        let border_paths = ["/border/hit.jpg", "/border/noise.jpg"]
            .map(|path| photo(path, MODIFIED))
            .to_vec();
        let results = rank_by_text_embedding(cache.path(), &query, &border_paths);
        assert!(!results.weak);
        let found: Vec<&str> = results.matches.iter().map(|m| m.path.as_str()).collect();
        assert_eq!(found, ["/border/hit.jpg"]);
    }

    #[test]
    fn weak_text_search_flags_absent_clip_range_and_caps_fallback_results() {
        let cache = tempfile::tempdir().unwrap();
        let query = axis(0, 1, 0.0);
        let mut store = FolderEmbeddings::default();
        let mut paths = Vec::new();
        for i in 0..35 {
            let name = format!("noise_{i:02}.jpg");
            let score = 0.235 - i as f32 * 0.0004;
            store.insert(name.clone(), fp(), &with_cosine(score));
            paths.push(photo(&format!("/absent/{name}"), MODIFIED));
        }
        embeddings::save(cache.path(), Path::new("/absent"), &store).unwrap();
        let results = rank_by_text_embedding(cache.path(), &query, &paths);
        assert!(results.weak, "0.235 best score should be flagged weak");
        assert_eq!(results.matches.len(), WEAK_MAX_RESULTS);
        assert_eq!(results.matches[0].path, "/absent/noise_00.jpg");
    }

    #[test]
    fn find_similar_caps_long_tail_while_keeping_best_matches() {
        let cache = tempfile::tempdir().unwrap();
        let query = axis(0, 1, 0.0);
        let mut store = FolderEmbeddings::default();
        let mut paths = Vec::new();
        for i in 0..45 {
            let name = format!("scene_{i:02}.jpg");
            let score = 1.0 - i as f32 * 0.003; // 1.000 down to 0.868, all >= SIMILAR_MIN_SCORE
            store.insert(name.clone(), fp(), &with_cosine(score));
            paths.push(photo(&format!("/trip/{name}"), MODIFIED));
        }
        embeddings::save(cache.path(), Path::new("/trip"), &store).unwrap();
        let results = rank_by_image_embedding(cache.path(), &query, &paths);
        assert_eq!(results.matches.len(), SIMILAR_MAX_RESULTS);
        assert_eq!(results.matches[0].path, "/trip/scene_00.jpg");
        assert_eq!(
            results.matches.last().unwrap().path,
            format!("/trip/scene_{:02}.jpg", SIMILAR_MAX_RESULTS - 1)
        );
    }

    #[test]
    fn a_weak_best_match_is_flagged() {
        let cache = tempfile::tempdir().unwrap();
        let paths = library(cache.path());
        assert!(!rank_by_text_embedding(cache.path(), &axis(0, 1, 0.0), &paths).weak);
        // Mostly off every stored vector: the best score is about 0.1.
        let unrelated = axis(5, 0, 0.1);
        let results = rank_by_text_embedding(cache.path(), &unrelated, &paths);
        assert!(results.weak);
        assert!(
            !results.matches.is_empty(),
            "the nearest photos are still shown"
        );
    }

    #[test]
    fn cancelling_stops_only_the_current_backfill_and_a_new_run_starts_clean() {
        let control = SearchIndexControl::new();
        let first = control.begin();
        assert!(!control.should_stop(first));
        control.cancel();
        assert!(control.should_stop(first));
        let second = control.begin();
        assert!(!control.should_stop(second));
        assert!(control.should_stop(first), "an older run never resumes");
        control.set_paused(true);
        assert!(control.is_paused() && !control.should_stop(second));
    }

    #[test]
    fn disabling_ai_tagging_stops_the_current_backfill() {
        let control = SearchIndexControl::new();
        let run = control.begin();
        control.set_tagging_enabled(true);
        assert!(!control.should_stop(run));
        control.set_tagging_enabled(false);
        assert!(control.should_stop(run));
    }

    #[test]
    fn find_similar_drops_unrelated_photos() {
        let cache = tempfile::tempdir().unwrap();
        let paths = library(cache.path());
        let query = Lookup::new(cache.path())
            .embedding(&photo("/lib/a/dog.jpg", MODIFIED))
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

    #[test]
    fn a_photo_whose_file_changed_since_it_was_indexed_counts_as_unindexed() {
        let cache = tempfile::tempdir().unwrap();
        let mut photos = library(cache.path());
        // dog.jpg was replaced under the same name: the listing shows a newer time.
        photos[0] = photo("/lib/a/dog.jpg", MODIFIED + 60);
        let results = rank_by_text_embedding(cache.path(), &axis(0, 1, 0.0), &photos);
        assert!(results.matches.iter().all(|m| m.path != "/lib/a/dog.jpg"));
        assert_eq!(results.indexed, 4);
        assert_eq!(results.total, 6);

        let query = axis(0, 1, 0.1);
        let results = rank_by_image_embedding(cache.path(), &query, &photos);
        assert!(results.matches.iter().all(|m| m.path != "/lib/a/dog.jpg"));
        assert_eq!(results.indexed, 4);
    }

    #[test]
    fn find_similar_does_not_start_from_a_stale_embedding() {
        let cache = tempfile::tempdir().unwrap();
        let photos = tempfile::tempdir().unwrap();
        let file = photos.path().join("IMG_0003.jpg");
        std::fs::write(&file, b"first photo").unwrap();
        let fingerprint = Fingerprint::of(&file).unwrap();
        let mut store = FolderEmbeddings::default();
        store.insert("IMG_0003.jpg".into(), fingerprint, &axis(0, 1, 0.1));
        embeddings::save(cache.path(), photos.path(), &store).unwrap();
        let path = file.to_string_lossy().into_owned();
        assert!(Lookup::new(cache.path()).current_embedding(&path).is_some());

        // Another photo takes the name: a different size, so a different fingerprint.
        std::fs::write(&file, b"a different, longer photo").unwrap();
        assert!(Lookup::new(cache.path()).current_embedding(&path).is_none());
    }
}
