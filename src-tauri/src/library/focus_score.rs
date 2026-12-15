//! A sharpness score for every photo, for sorting and filtering the library.
//!
//! The idea and the "score the embedded preview, cache it, fill it in behind the list"
//! shape follow Greycard's design note 559 (jessolmstead/greycard@ac07dea7, GPL-3.0-or-later).
//! The measure is RapidRoom's own: culling's tile Laplacian on a variance-stabilised
//! luminance, so grain at high ISO counts for less.

use crate::decode::formats::{is_raw_file, is_video_file};
use crate::decode::image_loader;
use crate::library::culling::{ANALYSIS_DIM, Sensitivity, peak_focus};
use crate::library::file_ops::{is_cloud_placeholder, read_file_mapped};
use crate::library::sidecars::parse_virtual_path;
use crate::library::thumbnails::try_load_embedded_raw_preview;
use crate::render::image_processing::downscale_f32_image_if_needed;
use image::{DynamicImage, GrayImage};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Condvar, LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, Manager};

/// Bump when the measure changes, so old caches are measured again.
const SCORE_VERSION: u32 = 1;
const SCORE_MAX_DIM: u32 = 2048;
const TILE: usize = 48;
const PEAK_SHARE: usize = 10;
/// log2 of the peak tile energy mapped onto 0-100: a missed focus reads about 15,
/// a sharp low-ISO frame 70-90.
const LEVEL_FLOOR: f64 = 3.0;
const LEVEL_SPAN: f64 = 11.0;
const EMIT_EVERY: usize = 16;
const EMIT_INTERVAL: Duration = Duration::from_secs(1);
const BUSY_POLL: Duration = Duration::from_millis(250);
/// Scores are saved this often while a long queue runs, so quitting loses little.
const FLUSH_INTERVAL: Duration = Duration::from_secs(20);
pub const FOCUS_SCORES_EVENT: &str = "focus-scores";

/// What the cache keeps for one file.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Measured {
    /// 0-100, higher is sharper.
    pub sharpness: f32,
    /// Culling's own focus value, so the blurry filter matches the culling modal.
    pub focus: f32,
}

/// What the library gets for one photo.
#[derive(Serialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FocusScore {
    pub sharpness: f32,
    /// 0 = not blurry; 1 = blurry at High culling sensitivity; 2 = at Medium; 3 = at Low.
    pub blur_level: u8,
}

impl From<Measured> for FocusScore {
    fn from(measured: Measured) -> Self {
        let focus = measured.focus as f64;
        let blur_level = [Sensitivity::Low, Sensitivity::Medium, Sensitivity::High]
            .iter()
            .position(|sensitivity| focus < sensitivity.blur_focus())
            .map_or(0, |index| 3 - index as u8);
        Self {
            sharpness: measured.sharpness,
            blur_level,
        }
    }
}

fn variance_stabilised(gray: &GrayImage) -> (Vec<f32>, usize, usize) {
    let (width, height) = (gray.width() as usize, gray.height() as usize);
    let factor = width.max(height).div_ceil(SCORE_MAX_DIM as usize).max(1);
    let (out_w, out_h) = (width / factor, height / factor);
    let pixels = gray.as_raw();
    let area = (factor * factor) as u32;
    let mut out = Vec::with_capacity(out_w * out_h);
    for y in 0..out_h {
        for x in 0..out_w {
            let mut sum = 0u32;
            for row in y * factor..(y + 1) * factor {
                let start = row * width + x * factor;
                sum += pixels[start..start + factor]
                    .iter()
                    .map(|&p| p as u32)
                    .sum::<u32>();
            }
            let mean = (sum + area / 2) / area;
            out.push((mean as f32).sqrt() * 16.0);
        }
    }
    (out, out_w, out_h)
}

fn tile_energy(values: &[f32], width: usize, x0: usize, y0: usize) -> f64 {
    let (mut sum, mut sum_sq) = (0f64, 0f64);
    for y in y0 + 1..y0 + TILE - 1 {
        let row = y * width;
        for i in row + x0 + 1..row + x0 + TILE - 1 {
            let value = (values[i - width] + values[i + width] + values[i - 1] + values[i + 1]
                - 4.0 * values[i]) as f64;
            sum += value;
            sum_sq += value * value;
        }
    }
    let count = ((TILE - 2) * (TILE - 2)) as f64;
    let mean = sum / count;
    (sum_sq / count - mean * mean).max(0.0)
}

/// 0-100 sharpness of a grey image: the mean Laplacian energy of the sharpest tenth of
/// its tiles, on square-root luminance (grain weighs about the same in shadows and
/// highlights), after a whole-factor box downscale to a long edge of 2048 or less.
pub fn sharpness_of(gray: &GrayImage) -> f32 {
    let (values, width, height) = variance_stabilised(gray);
    let mut tiles: Vec<f64> = (0..height / TILE)
        .flat_map(|ty| (0..width / TILE).map(move |tx| (tx * TILE, ty * TILE)))
        .map(|(x0, y0)| tile_energy(&values, width, x0, y0))
        .collect();
    if tiles.is_empty() {
        return 0.0;
    }
    tiles.sort_by(|a, b| b.total_cmp(a));
    let peak = (tiles.len() / PEAK_SHARE).max(1);
    let energy = tiles[..peak].iter().sum::<f64>() / peak as f64;
    let level = (energy.max(1.0).log2() - LEVEL_FLOOR) / LEVEL_SPAN * 100.0;
    ((level.clamp(0.0, 100.0) * 10.0).round() / 10.0) as f32
}

pub fn measure_image(image: &DynamicImage) -> Measured {
    let culling_gray = downscale_f32_image_if_needed(image, ANALYSIS_DIM, ANALYSIS_DIM)
        .map_or_else(|| image.to_luma8(), |small| small.to_luma8());
    Measured {
        sharpness: sharpness_of(&image.to_luma8()),
        focus: peak_focus(&culling_gray) as f32,
    }
}

/// The image the score is taken from: a raw's embedded preview (the one culling uses),
/// or the decoded file for other formats. `Ok(None)`: nothing to score (a video, or a
/// raw without a usable preview). This reads what thumbnails read: only the preview's
/// ranges for TIFF-style raws on a share; other raws (CR3, RAF, RW2) are read whole, and
/// rawler may decode the full image when the preview is smaller than 720 px.
fn score_source(source_path: &Path) -> Result<Option<DynamicImage>, String> {
    if is_video_file(source_path) {
        return Ok(None);
    }
    if is_raw_file(source_path) {
        return Ok(try_load_embedded_raw_preview(source_path, ANALYSIS_DIM));
    }
    let bytes = read_file_mapped(source_path).map_err(|e| e.to_string())?;
    image_loader::load_display_image(&bytes, &source_path.to_string_lossy(), None)
        .map(Some)
        .map_err(|e| e.to_string())
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
struct Fingerprint {
    size: u64,
    modified_ns: u64,
}

impl Fingerprint {
    fn read(path: &Path) -> Option<Self> {
        let metadata = path.metadata().ok()?;
        let modified = metadata.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
        Some(Self {
            size: metadata.len(),
            modified_ns: modified.as_nanos() as u64,
        })
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Entry {
    #[serde(flatten)]
    fingerprint: Fingerprint,
    /// None: read and found nothing to score; not read again until the file changes.
    score: Option<Measured>,
}

/// One folder's scores, kept in the app cache, never next to the photos.
#[derive(Serialize, Deserialize, Default, Debug)]
struct FolderCache {
    version: u32,
    folder: String,
    entries: HashMap<String, Entry>,
    #[serde(skip)]
    dirty: bool,
}

impl FolderCache {
    fn file_for(cache_dir: &Path, folder: &Path) -> PathBuf {
        // A fixed hash, so a toolchain update doesn't orphan every cache file.
        let hash = blake3::hash(folder.as_os_str().as_encoded_bytes());
        cache_dir.join(format!("{}.json", &hash.to_hex()[..32]))
    }

    fn load(cache_dir: &Path, folder: &Path) -> Self {
        let folder_text = folder.to_string_lossy().into_owned();
        std::fs::read(Self::file_for(cache_dir, folder))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<FolderCache>(&bytes).ok())
            .filter(|cache| cache.version == SCORE_VERSION && cache.folder == folder_text)
            .unwrap_or_else(|| FolderCache {
                version: SCORE_VERSION,
                folder: folder_text,
                ..Default::default()
            })
    }

    fn save(&mut self, cache_dir: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(cache_dir)?;
        let path = Self::file_for(cache_dir, Path::new(&self.folder));
        let temp = path.with_extension("json.tmp");
        std::fs::write(&temp, serde_json::to_vec(self)?)?;
        std::fs::rename(&temp, &path)?;
        self.dirty = false;
        Ok(())
    }

    /// The cached result for a file, if it was measured as it is now.
    fn lookup(&self, name: &str, fingerprint: Fingerprint) -> Option<Option<Measured>> {
        self.entries
            .get(name)
            .filter(|entry| entry.fingerprint == fingerprint)
            .map(|entry| entry.score)
    }

    fn store(&mut self, name: String, fingerprint: Fingerprint, score: Option<Measured>) {
        self.entries.insert(name, Entry { fingerprint, score });
        self.dirty = true;
    }

    fn retain_names(&mut self, names: &HashSet<String>) -> bool {
        let before = self.entries.len();
        self.entries.retain(|name, _| names.contains(name));
        let removed = self.entries.len() != before;
        self.dirty |= removed;
        removed
    }
}

/// Every name in `folder`, or None when the listing failed or came back empty (an
/// offline share), so cached scores are never pruned on a partial view.
fn listed_names(folder: &Path) -> Option<HashSet<String>> {
    let mut names = HashSet::new();
    for entry in std::fs::read_dir(folder).ok()? {
        names.insert(entry.ok()?.file_name().to_string_lossy().into_owned());
    }
    (!names.is_empty()).then_some(names)
}

fn split(source: &Path) -> Option<(PathBuf, String)> {
    Some((
        source.parent()?.to_path_buf(),
        source.file_name()?.to_string_lossy().into_owned(),
    ))
}

#[derive(Default)]
struct Scorer {
    caches: HashMap<PathBuf, FolderCache>,
    queue: VecDeque<String>,
    running: bool,
}

static SCORER: LazyLock<(Mutex<Scorer>, Condvar)> = LazyLock::new(Default::default);

fn cache_dir(app_handle: &AppHandle) -> Result<PathBuf, String> {
    app_handle
        .path()
        .app_cache_dir()
        .map(|dir| dir.join("focus-scores"))
        .map_err(|e| e.to_string())
}

pub fn clear_disk_cache(cache_dir: &Path) -> std::io::Result<()> {
    // Keep the queue: the library asked for those scores once and does not ask again, so
    // dropping them would leave a sharpness sort or filter without scores until the view changes.
    let mut scorer = SCORER.0.lock().unwrap_or_else(PoisonError::into_inner);
    scorer.caches.clear();
    drop(scorer);
    match std::fs::remove_dir_all(cache_dir.join("focus-scores")) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn cached_score(
    scorer: &mut Scorer,
    cache_dir: &Path,
    source: &Path,
    fingerprint: Option<Fingerprint>,
) -> Option<Option<Measured>> {
    let (folder, name) = split(source)?;
    let fingerprint = fingerprint?;
    scorer
        .caches
        .entry(folder.clone())
        .or_insert_with(|| FolderCache::load(cache_dir, &folder))
        .lookup(&name, fingerprint)
}

/// Thumbnails, exports and video work go first.
fn wait_for_idle(app_handle: &AppHandle) {
    let state = app_handle.state::<crate::app::state::AppState>();
    loop {
        crate::video::wait_while_busy();
        let thumbnails_busy = !state.thumbnail_manager.queue.lock().unwrap().is_empty()
            || !state
                .thumbnail_manager
                .processing_now
                .lock()
                .unwrap()
                .is_empty();
        let exporting = state.export_task_token.lock().unwrap().is_some();
        if !thumbnails_busy && !exporting {
            return;
        }
        std::thread::sleep(BUSY_POLL);
    }
}

fn flush(scorer: &mut Scorer, cache_dir: &Path) {
    for cache in scorer.caches.values_mut().filter(|cache| cache.dirty) {
        if let Err(error) = cache.save(cache_dir) {
            log::warn!(
                "Could not save focus scores for {}: {}",
                cache.folder,
                error
            );
            cache.dirty = false;
        }
    }
}

/// Lets the next request start a new scorer thread if this one ever dies.
struct RunningGuard;

impl Drop for RunningGuard {
    fn drop(&mut self) {
        SCORER
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .running = false;
    }
}

fn run_scorer(app_handle: AppHandle, cache_dir: PathBuf) {
    let _running = RunningGuard;
    let (lock, signal) = &*SCORER;
    let mut pending: HashMap<String, Option<FocusScore>> = HashMap::new();
    let mut last_emit = Instant::now();
    let mut last_flush = Instant::now();
    loop {
        let has_work = {
            let mut scorer = lock.lock().unwrap_or_else(PoisonError::into_inner);
            loop {
                if !scorer.queue.is_empty() {
                    break true;
                }
                flush(&mut scorer, &cache_dir);
                if !pending.is_empty() {
                    break false;
                }
                scorer = signal.wait(scorer).unwrap_or_else(PoisonError::into_inner);
            }
        };
        // Wait before taking a path, so a request that replaces the queue while
        // thumbnails are busy is not followed by one stale measurement.
        let next = if has_work {
            wait_for_idle(&app_handle);
            lock.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .queue
                .pop_front()
        } else {
            None
        };
        let drained = next.is_none();
        if let Some(path) = next {
            let (source, _) = parse_virtual_path(&path);
            if let Some(result) = measure_path(&source) {
                let mut scorer = lock.lock().unwrap_or_else(PoisonError::into_inner);
                if let Some((folder, name)) = split(&source)
                    && let Some(fingerprint) = result.0
                {
                    scorer
                        .caches
                        .entry(folder.clone())
                        .or_insert_with(|| FolderCache::load(&cache_dir, &folder))
                        .store(name, fingerprint, result.1);
                }
                if last_flush.elapsed() >= FLUSH_INTERVAL {
                    flush(&mut scorer, &cache_dir);
                    last_flush = Instant::now();
                }
                pending.insert(path, result.1.map(FocusScore::from));
            }
        }
        if !pending.is_empty()
            && (drained || pending.len() >= EMIT_EVERY || last_emit.elapsed() >= EMIT_INTERVAL)
        {
            let _ = app_handle.emit(FOCUS_SCORES_EVENT, std::mem::take(&mut pending));
            last_emit = Instant::now();
        }
    }
}

/// Measures one file. None: not measured now (unreadable, an iCloud placeholder, or it
/// changed while it was read); try again later.
fn measure_path(source: &Path) -> Option<(Option<Fingerprint>, Option<Measured>)> {
    if is_cloud_placeholder(source) {
        return None;
    }
    let before = Fingerprint::read(source)?;
    let outcome = std::panic::catch_unwind(|| {
        score_source(source).map(|image| image.as_ref().map(measure_image))
    });
    let score = match outcome {
        Ok(Ok(score)) => score,
        Ok(Err(error)) => {
            log::warn!(
                "Focus score: could not read {}: {}",
                source.display(),
                error
            );
            None
        }
        Err(_) => {
            log::warn!("Focus score: reading {} panicked", source.display());
            None
        }
    };
    (Fingerprint::read(source) == Some(before)).then_some((Some(before), score))
}

/// Scores for `paths`: cached ones now, the rest measured in the background and sent
/// with the `focus-scores` event. A path maps to null when it has nothing to score.
/// Each call replaces the previous call's queue (an empty list stops the scorer), unless
/// `front` is set: then the paths are measured first and the queue is kept.
#[tauri::command]
pub async fn request_focus_scores(
    paths: Vec<String>,
    front: Option<bool>,
    app_handle: AppHandle,
) -> Result<HashMap<String, Option<FocusScore>>, String> {
    let cache_dir = cache_dir(&app_handle)?;
    tauri::async_runtime::spawn_blocking(move || {
        let (lock, signal) = &*SCORER;
        let front = front.unwrap_or(false);
        let mut known = HashMap::new();
        let mut prepared = Vec::new();
        let mut folders = HashSet::new();
        let mut seen = HashSet::new();
        for path in paths {
            if !seen.insert(path.clone()) {
                continue;
            }
            let (source, _) = parse_virtual_path(&path);
            if is_video_file(&source) {
                known.insert(path, None);
                continue;
            }
            let fingerprint = Fingerprint::read(&source);
            if !front && let Some((folder, _)) = split(&source) {
                folders.insert(folder);
            }
            prepared.push((path, source, fingerprint));
        }
        let listings: Vec<(PathBuf, HashSet<String>)> = folders
            .into_iter()
            .filter_map(|folder| listed_names(&folder).map(|names| (folder, names)))
            .collect();
        {
            let mut scorer = lock.lock().unwrap_or_else(PoisonError::into_inner);
            for (folder, names) in listings {
                scorer
                    .caches
                    .entry(folder.clone())
                    .or_insert_with(|| FolderCache::load(&cache_dir, &folder))
                    .retain_names(&names);
            }
            let mut missing = Vec::new();
            for (path, source, fingerprint) in prepared {
                match cached_score(&mut scorer, &cache_dir, &source, fingerprint) {
                    Some(score) => {
                        known.insert(path, score.map(FocusScore::from));
                    }
                    None => missing.push(path),
                }
            }
            if front {
                scorer.queue.retain(|path| !seen.contains(path));
                for path in missing.into_iter().rev() {
                    scorer.queue.push_front(path);
                }
            } else {
                scorer.queue = missing.into();
            }
            let needs_flush = scorer.caches.values().any(|cache| cache.dirty);
            if (!scorer.queue.is_empty() || needs_flush) && !scorer.running {
                scorer.running = true;
                let handle = app_handle.clone();
                let dir = cache_dir.clone();
                std::thread::Builder::new()
                    .name("focus-scores".into())
                    .spawn(move || run_scorer(handle, dir))
                    .map_err(|e| {
                        scorer.running = false;
                        e.to_string()
                    })?;
            }
        }
        signal.notify_all();
        Ok(known)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageBuffer, Luma, Rgb, RgbImage};

    /// Deterministic texture with edges at every scale: a checker of 1-6 px cells with
    /// a pseudo-random grey per cell, the kind of detail a sharp photo has.
    fn textured(width: u32, height: u32) -> RgbImage {
        ImageBuffer::from_fn(width, height, |x, y| {
            let cell = 1 + ((x / 64 + y / 64) % 6);
            let (cx, cy) = (x / cell, y / cell);
            let v = ((cx.wrapping_mul(73_856_093) ^ cy.wrapping_mul(19_349_663)) % 200 + 30) as u8;
            Rgb([v, v.saturating_add(10), v])
        })
    }

    fn box_blur(image: &RgbImage, radius: u32) -> RgbImage {
        let (w, h) = image.dimensions();
        ImageBuffer::from_fn(w, h, |x, y| {
            let mut sum = [0u32; 3];
            let mut n = 0;
            for yy in y.saturating_sub(radius)..=(y + radius).min(h - 1) {
                for xx in x.saturating_sub(radius)..=(x + radius).min(w - 1) {
                    let p = image.get_pixel(xx, yy);
                    for c in 0..3 {
                        sum[c] += p[c] as u32;
                    }
                    n += 1;
                }
            }
            Rgb(sum.map(|s| ((s + n / 2) / n) as u8))
        })
    }

    #[test]
    fn score_falls_as_the_image_is_blurred() {
        let sharp = textured(1616, 1080);
        let scores: Vec<f32> = [0, 1, 2, 4]
            .iter()
            .map(|&r| {
                let image = if r == 0 {
                    sharp.clone()
                } else {
                    box_blur(&sharp, r)
                };
                measure_image(&DynamicImage::ImageRgb8(image)).sharpness
            })
            .collect();
        assert!(
            scores.windows(2).all(|pair| pair[0] > pair[1] + 3.0),
            "scores should fall with each blur: {scores:?}"
        );
    }

    #[test]
    fn same_image_same_score() {
        let image = DynamicImage::ImageRgb8(box_blur(&textured(1200, 800), 1));
        assert_eq!(measure_image(&image), measure_image(&image.clone()));
    }

    #[test]
    fn flat_image_scores_zero_and_counts_as_blurry() {
        let flat = DynamicImage::ImageLuma8(ImageBuffer::from_pixel(800, 600, Luma([128u8])));
        let measured = measure_image(&flat);
        assert_eq!(measured.sharpness, 0.0);
        assert_eq!(FocusScore::from(measured).blur_level, 3);
    }

    #[test]
    fn blur_level_uses_the_culling_thresholds() {
        let level = |focus: f32| {
            FocusScore::from(Measured {
                sharpness: 50.0,
                focus,
            })
            .blur_level
        };
        assert_eq!(level(100.0), 3);
        assert_eq!(level(400.0), 2);
        assert_eq!(level(900.0), 1);
        assert_eq!(level(5000.0), 0);
    }

    #[test]
    fn large_images_are_scored_at_a_whole_fraction_of_their_size() {
        let gray = GrayImage::new(7008, 4672);
        let (_, width, height) = variance_stabilised(&gray);
        assert_eq!((width, height), (1752, 1168));
        let (_, width, _) = variance_stabilised(&GrayImage::new(1616, 1080));
        assert_eq!(width, 1616);
    }

    #[test]
    fn cache_entry_is_dropped_when_the_file_changes() {
        let dir = std::env::temp_dir().join(format!("rr-focus-{}", std::process::id()));
        let photos = dir.join("photos");
        let cache_dir = dir.join("cache");
        std::fs::create_dir_all(&photos).unwrap();
        let photo = photos.join("a.jpg");
        std::fs::write(&photo, b"first").unwrap();

        let measured = Measured {
            sharpness: 61.5,
            focus: 900.0,
        };
        let mut scorer = Scorer::default();
        assert_eq!(
            cached_score(&mut scorer, &cache_dir, &photo, Fingerprint::read(&photo)),
            None
        );
        let (folder, name) = split(&photo).unwrap();
        let mut cache = FolderCache::load(&cache_dir, &folder);
        cache.store(name, Fingerprint::read(&photo).unwrap(), Some(measured));
        cache.save(&cache_dir).unwrap();
        assert!(!photos.join(".rrdata").exists());
        assert_eq!(std::fs::read_dir(&photos).unwrap().count(), 1);

        let mut scorer = Scorer::default();
        assert_eq!(
            cached_score(&mut scorer, &cache_dir, &photo, Fingerprint::read(&photo)),
            Some(Some(measured))
        );

        std::fs::write(&photo, b"second, longer").unwrap();
        let mut scorer = Scorer::default();
        assert_eq!(
            cached_score(&mut scorer, &cache_dir, &photo, Fingerprint::read(&photo)),
            None
        );

        let file = std::fs::File::options().write(true).open(&photo).unwrap();
        let mut scorer = Scorer::default();
        let (folder, name) = split(&photo).unwrap();
        let mut cache = FolderCache::load(&cache_dir, &folder);
        cache.store(name, Fingerprint::read(&photo).unwrap(), None);
        cache.save(&cache_dir).unwrap();
        assert_eq!(
            cached_score(&mut scorer, &cache_dir, &photo, Fingerprint::read(&photo)),
            Some(None)
        );
        file.set_modified(UNIX_EPOCH + Duration::from_secs(1_000_000))
            .unwrap();
        let mut scorer = Scorer::default();
        assert_eq!(
            cached_score(&mut scorer, &cache_dir, &photo, Fingerprint::read(&photo)),
            None
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn folder_cache_prunes_deleted_names_and_saves_the_pruned_result() {
        let dir = tempfile::tempdir().unwrap();
        let photos = dir.path().join("photos");
        let cache_dir = dir.path().join("cache");
        std::fs::create_dir_all(&photos).unwrap();
        let keep = photos.join("keep.jpg");
        let gone = photos.join("gone.jpg");
        std::fs::write(&keep, b"keep").unwrap();
        std::fs::write(&gone, b"gone").unwrap();
        let other = photos.join("other.jpg");
        std::fs::write(&other, b"other").unwrap();
        let measured = Measured {
            sharpness: 61.5,
            focus: 900.0,
        };
        let mut cache = FolderCache::load(&cache_dir, &photos);
        for path in [&keep, &gone, &other] {
            let (_, name) = split(path).unwrap();
            cache.store(name, Fingerprint::read(path).unwrap(), Some(measured));
        }
        cache.save(&cache_dir).unwrap();

        std::fs::remove_file(&gone).unwrap();
        // An album may request only keep.jpg; the folder listing still keeps other.jpg.
        let names = listed_names(&photos).unwrap();
        assert!(cache.retain_names(&names));
        assert!(cache.dirty);
        cache.save(&cache_dir).unwrap();
        let saved = FolderCache::load(&cache_dir, &photos);
        assert!(saved.entries.contains_key("keep.jpg"));
        assert!(saved.entries.contains_key("other.jpg"));
        assert!(!saved.entries.contains_key("gone.jpg"));
        assert!(!cache.retain_names(&names));
        assert!(listed_names(&dir.path().join("offline")).is_none());
    }

    #[test]
    fn clear_disk_cache_removes_focus_scores() {
        let dir = tempfile::tempdir().unwrap();
        let scores = dir.path().join("focus-scores");
        std::fs::create_dir_all(&scores).unwrap();
        std::fs::write(scores.join("folder.json"), b"cache").unwrap();
        clear_disk_cache(dir.path()).unwrap();
        assert!(!scores.exists());
        clear_disk_cache(dir.path()).unwrap();
    }

    #[test]
    fn unreadable_cache_file_starts_empty() {
        let dir = std::env::temp_dir().join(format!("rr-focus-bad-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let folder = Path::new("/photos/trip");
        std::fs::write(FolderCache::file_for(&dir, folder), b"{not json").unwrap();
        let cache = FolderCache::load(&dir, folder);
        assert!(cache.entries.is_empty());
        assert_eq!(cache.version, SCORE_VERSION);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Scores the embedded previews of a folder of raws and prints the time per file.
    /// `RR_FOCUS_DIR=/path/to/raws cargo test --lib focus_score::tests::probe -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn probe() {
        let Ok(dir) = std::env::var("RR_FOCUS_DIR") else {
            return;
        };
        let mut files: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.is_file())
            .collect();
        files.sort();
        let started = Instant::now();
        let (mut read, mut scored) = (Duration::ZERO, Duration::ZERO);
        for path in &files {
            let t0 = Instant::now();
            let image = score_source(path).ok().flatten();
            let t1 = Instant::now();
            let measured = image.as_ref().map(measure_image);
            read += t1 - t0;
            scored += t1.elapsed();
            println!(
                "{} {:?} {:?}",
                path.file_name().unwrap().to_string_lossy(),
                image.as_ref().map(|i| (i.width(), i.height())),
                measured
            );
        }
        let n = files.len().max(1) as u32;
        println!(
            "files {} total {:?} read+decode {:?}/file score {:?}/file",
            files.len(),
            started.elapsed(),
            read / n,
            scored / n
        );
    }
}
