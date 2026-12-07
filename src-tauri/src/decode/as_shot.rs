use crate::decode::baseline_exposure::RawExposure;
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

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct AsShot {
    pub white_balance: WhiteBalance,
    pub exposure: RawExposure,
    pub source_peak: f32,
}

impl AsShot {
    pub fn reference() -> Self {
        Self {
            white_balance: WhiteBalance::reference(),
            exposure: RawExposure::default(),
            source_peak: 1.0,
        }
    }
}

fn as_shot_cache() -> &'static Mutex<HashMap<String, (Fingerprint, AsShot)>> {
    static CACHE: OnceLock<Mutex<HashMap<String, (Fingerprint, AsShot)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn as_shot(path: &str) -> AsShot {
    cached_or_read(path, |source_path| {
        if is_raw_file(source_path) {
            return crate::decode::raw_processing::read_raw_header(
                Path::new(source_path),
                crate::decode::raw_processing::read_as_shot,
            );
        }
        let mmap = read_file_mapped(Path::new(source_path)).ok()?;
        read_from_bytes(source_path, &mmap)
    })
}

pub fn as_shot_from_bytes(path: &str, file_bytes: &[u8]) -> AsShot {
    cached_or_read(path, |source_path| read_from_bytes(source_path, file_bytes))
}

fn read_from_bytes(source_path: &str, file_bytes: &[u8]) -> Option<AsShot> {
    if is_raw_file(source_path) {
        return crate::decode::raw_processing::read_as_shot(file_bytes);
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
    update(path, |_| as_shot);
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
    let (source_path, _) = parse_virtual_path(path);
    let source_path = source_path.to_string_lossy().to_string();
    let fingerprint = fingerprint(&source_path);
    if let Some((cached_fingerprint, cached)) = as_shot_cache().lock().unwrap().get(&source_path)
        && *cached_fingerprint == fingerprint
    {
        return *cached;
    }

    let as_shot = read(&source_path).unwrap_or_else(AsShot::reference);

    insert_bounded(
        &mut as_shot_cache().lock().unwrap(),
        source_path,
        (fingerprint, as_shot),
    );
    as_shot
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_raw_replaced_in_place_is_read_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("IMG_0001.ARW");
        std::fs::write(&path, b"first capture").unwrap();
        let path = path.to_string_lossy().to_string();
        remember(
            &path,
            AsShot {
                source_peak: 2.0,
                ..AsShot::reference()
            },
        );
        assert_eq!(as_shot(&path).source_peak, 2.0);
        // Tethering writes the next capture to the same name.
        std::fs::write(&path, b"a different, longer capture").unwrap();
        assert_eq!(as_shot(&path).source_peak, AsShot::reference().source_peak);
    }

    #[test]
    fn the_cache_does_not_grow_without_bound() {
        let mut cache = HashMap::new();
        for index in 0..MAX_CACHED_PATHS + 10 {
            insert_bounded(
                &mut cache,
                format!("/missing/bound-{index}.arw"),
                (None, AsShot::reference()),
            );
        }
        assert!(cache.len() <= MAX_CACHED_PATHS);
        assert!(!cache.is_empty());
    }
}
