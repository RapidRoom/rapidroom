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

/// At most this many photos are shown for one search.
const MAX_RESULTS: usize = 200;
/// Text results within this cosine distance of the best match are kept. CLIP's text-to-image
/// scores are bunched (on 43 real photos the best was 0.18-0.29 and the median only 0.02-0.05
/// below it), so a wider margin keeps almost everything.
const TEXT_MARGIN: f32 = 0.03;
/// "Find similar" keeps photos at least this similar to the chosen one. Unrelated photos still
/// score about 0.78 (median over 43 real photos), so the bar sits above that.
const SIMILAR_MIN_SCORE: f32 = 0.85;

/// Below this best text score nothing really matches; the nearest photos are still shown, marked
/// as weak. On ~290 real photos, 20 queries had best scores of 0.21-0.30: clear subjects reached
/// 0.24-0.30, queries with likely no match ("giraffe", "birthday cake") 0.21-0.23. Wrapping the
/// query as "a photo of ..." did not separate matches better there (mean top-match z-score
/// 3.21 vs 3.20), so the query is used as typed.
const TEXT_MIN_SCORE: f32 = 0.22;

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
        embeddings::keep_close_to_best(ranked, TEXT_MARGIN)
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
        .map(|path| photo(path, MODIFIED))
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
