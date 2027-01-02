use crate::adjustments::dcp::library::RawCamera;
use crate::decode::baseline_exposure::RawExposure;
use crate::decode::camera_match::CameraMatch;
use crate::decode::formats::is_raw_file;
use crate::decode::white_balance::WhiteBalance;

use crate::library::file_ops::read_file_mapped;
use crate::library::sidecars::parse_virtual_path;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

type Fingerprint = Option<(u64, Option<SystemTime>)>;

const MAX_CACHED_PATHS: usize = 4096;

/// What a raw says about the light it was taken in. Without that, its `white_balance` is only assumed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Light {
    /// Also for a file that can't be read right now.
    #[default]
    Known,
    Unknown,
    /// The raw only shows its embedded preview. A later version may read what it says.
    Unreadable,
    /// A merged DNG from before #1370: other programs read the same assumed value from it.
    LostInMerge,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct AsShot {
    pub white_balance: WhiteBalance,
    #[serde(default)]
    pub light: Light,
    pub exposure: RawExposure,
    pub source_peak: f32,
    #[serde(default)]
    pub camera_match: Option<CameraMatch>,
    /// What a camera profile needs to know. None for files that are not raws.
    #[serde(default)]
    pub camera: Option<RawCamera>,
}

impl AsShot {
    pub fn is_white_balance_assumed(&self) -> bool {
        self.light != Light::Known
    }

    pub fn reference() -> Self {
        Self {
            white_balance: WhiteBalance::reference(),
            light: Light::Known,
            exposure: RawExposure::default(),
            source_peak: 1.0,
            camera_match: None,
            camera: None,
        }
    }

    fn unreadable() -> Self {
        Self {
            light: Light::Unreadable,
            ..Self::reference()
        }
    }
}

fn as_shot_cache() -> &'static Mutex<HashMap<String, (Fingerprint, AsShot)>> {
    static CACHE: OnceLock<Mutex<HashMap<String, (Fingerprint, AsShot)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn as_shot(path: &str) -> AsShot {
    let as_shot = cached(path).unwrap_or_else(|| {
        // A file that can't be read right now gets no entry, so the next call tries again.
        read_file_mapped(&parse_virtual_path(path).0).map_or_else(
            |_| AsShot::reference(),
            |bytes| as_shot_from_bytes(path, &bytes),
        )
    });
    with_camera(path, as_shot)
}

/// A timelapse prepared before camera profiles did not note the camera of its photos.
fn with_camera(path: &str, as_shot: AsShot) -> AsShot {
    let (source_path, _) = parse_virtual_path(path);
    if as_shot.camera.is_some() || !is_raw_file(&source_path) {
        return as_shot;
    }
    AsShot {
        camera: header(source_path.to_string_lossy().into_owned()).camera,
        ..as_shot
    }
}

/// `as_shot` for rendering `adjustments`. The camera match needs a decode of the whole raw, so
/// a recipe that does not use it only gets what the header holds (#714).
pub fn as_shot_for(path: &str, adjustments: &serde_json::Value) -> AsShot {
    let (source_path, _) = parse_virtual_path(path);
    let source_path = source_path.to_string_lossy().into_owned();
    if !is_raw_file(&source_path)
        || adjustments[crate::render::adjustment_utils::CAMERA_MATCH_KEY] == true
    {
        return as_shot(path);
    }
    match cached(path) {
        Some(cached) => with_camera(path, cached),
        None => header(source_path),
    }
}

/// What the raw's header holds, without the camera match.
fn header(source_path: String) -> AsShot {
    static HEADERS: OnceLock<Mutex<HashMap<String, (Fingerprint, AsShot)>>> = OnceLock::new();
    let headers = HEADERS.get_or_init(|| Mutex::new(HashMap::new()));
    let fingerprint = fingerprint(&source_path);
    if let Some((_, header)) = headers
        .lock()
        .unwrap()
        .get(&source_path)
        .filter(|(cached, _)| *cached == fingerprint)
    {
        return *header;
    }
    let Ok(header) = crate::decode::raw_processing::try_read_raw_header(
        Path::new(&source_path),
        crate::decode::raw_processing::read_as_shot,
    ) else {
        return AsShot::reference();
    };
    let header = header.unwrap_or_else(AsShot::unreadable);
    insert_bounded(
        &mut headers.lock().unwrap(),
        source_path,
        (fingerprint, header),
    );
    header
}

pub fn as_shot_from_bytes(path: &str, file_bytes: &[u8]) -> AsShot {
    cached_or_read(path, |source_path| read_from_bytes(source_path, file_bytes))
}

fn read_from_bytes(source_path: &str, file_bytes: &[u8]) -> Option<AsShot> {
    if is_raw_file(source_path) {
        return Some(AsShot {
            camera_match: crate::decode::raw_processing::read_camera_match(file_bytes),
            ..crate::decode::raw_processing::read_as_shot(file_bytes)
                .unwrap_or_else(AsShot::unreadable)
        });
    }
    if crate::decode::formats::is_video_file(source_path) {
        let source_peak = crate::video::ffmpeg::probe(Path::new(source_path))
            .map_or(1.0, |info| info.source_peak());
        return Some(AsShot {
            source_peak,
            ..AsShot::reference()
        });
    }
    Some(AsShot {
        source_peak: crate::decode::hdr_source::source_peak(file_bytes),
        ..AsShot::reference()
    })
}

fn fingerprint(source_path: &str) -> Fingerprint {
    std::fs::metadata(source_path)
        .ok()
        .map(|metadata| (metadata.len(), metadata.modified().ok()))
}

pub fn record_source_peak(path: &str, peak: f32) {
    update(path, |cached| AsShot {
        source_peak: peak,
        ..cached.unwrap_or_else(AsShot::reference)
    });
}

pub fn remember(path: &str, as_shot: AsShot) {
    update(path, |cached| cached.unwrap_or(as_shot));
}

pub fn has_camera_match(path: &str) -> bool {
    cached(path).is_some_and(|as_shot| as_shot.camera_match.is_some())
}

pub fn record_camera_match(path: &str, file_bytes: &[u8], camera_match: Option<CameraMatch>) {
    let as_shot = cached(path)
        .or_else(|| crate::decode::raw_processing::read_as_shot(file_bytes))
        .unwrap_or_else(AsShot::unreadable);
    update(path, |cached| AsShot {
        camera_match: camera_match.or(cached.and_then(|cached| cached.camera_match)),
        ..as_shot
    });
}

fn cached(path: &str) -> Option<AsShot> {
    let (source_path, _) = parse_virtual_path(path);
    let source_path = source_path.to_string_lossy();
    let fingerprint = fingerprint(&source_path);
    as_shot_cache()
        .lock()
        .unwrap()
        .get(source_path.as_ref())
        .filter(|(cached_fingerprint, _)| *cached_fingerprint == fingerprint)
        .map(|(_, as_shot)| *as_shot)
}

fn update(path: &str, change: impl FnOnce(Option<AsShot>) -> AsShot) {
    let (source_path, _) = parse_virtual_path(path);
    let source_path = source_path.to_string_lossy().to_string();
    let fingerprint = fingerprint(&source_path);
    let mut cache = as_shot_cache().lock().unwrap();
    let cached = cache
        .get(&source_path)
        .filter(|(cached_fingerprint, _)| *cached_fingerprint == fingerprint)
        .map(|(_, as_shot)| *as_shot);
    insert_bounded(&mut cache, source_path, (fingerprint, change(cached)));
}

fn insert_bounded(
    cache: &mut HashMap<String, (Fingerprint, AsShot)>,
    path: String,
    entry: (Fingerprint, AsShot),
) {
    if cache.len() >= MAX_CACHED_PATHS && !cache.contains_key(&path) {
        cache.clear();
    }
    cache.insert(path, entry);
}

fn cached_or_read(path: &str, read: impl FnOnce(&str) -> Option<AsShot>) -> AsShot {
    if let Some(cached) = cached(path) {
        return cached;
    }
    let (source_path, _) = parse_virtual_path(path);
    let as_shot = read(&source_path.to_string_lossy()).unwrap_or_else(AsShot::reference);
    update(path, |_| as_shot);
    as_shot
}

#[cfg(test)]
#[path = "rapidroom_as_shot_tests.rs"]
mod tests;
