use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, RwLock};

#[derive(Debug, Clone)]
pub struct RemoteImage {
    pub asset_id: String,
    pub listed_asset_id: String,
    pub album_id: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct AssetDetails {
    pub modified: Option<String>,
    pub checksum: Option<String>,
    pub original_path: Option<String>,
}

impl From<super::client::Asset> for AssetDetails {
    fn from(asset: super::client::Asset) -> Self {
        Self {
            modified: asset.file_modified_at,
            checksum: asset.checksum,
            original_path: asset.original_path,
        }
    }
}

static ENTRIES: LazyLock<RwLock<HashMap<PathBuf, RemoteImage>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

static DETAILS: LazyLock<RwLock<HashMap<String, AssetDetails>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

pub fn set_details(asset_id: &str, details: AssetDetails) {
    DETAILS
        .write()
        .unwrap()
        .insert(asset_id.to_string(), details);
}

pub fn details(asset_id: &str) -> Option<AssetDetails> {
    DETAILS.read().unwrap().get(asset_id).cloned()
}

/// The `thumbhash` of each listed photo.
static PICTURES: LazyLock<RwLock<HashMap<String, String>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

pub fn set_picture(asset_id: &str, thumbhash: Option<&str>) {
    let mut pictures = PICTURES.write().unwrap();
    match thumbhash {
        Some(hash) => pictures.insert(asset_id.to_string(), hash.to_string()),
        None => pictures.remove(asset_id),
    };
}

pub fn picture(asset_id: &str) -> Option<String> {
    PICTURES.read().unwrap().get(asset_id).cloned()
}

pub fn insert(path: PathBuf, image: RemoteImage) {
    ENTRIES.write().unwrap().insert(path, image);
}

pub fn get(path: &Path) -> Option<RemoteImage> {
    ENTRIES.read().unwrap().get(path).cloned()
}

/// The album that each photo was last listed in.
pub fn albums() -> HashMap<PathBuf, String> {
    let entries = ENTRIES.read().unwrap();
    entries
        .iter()
        .filter_map(|(path, entry)| Some((path.clone(), entry.album_id.clone()?)))
        .collect()
}

pub fn set_listed_asset(path: &Path, listed_asset_id: &str) {
    if let Some(entry) = ENTRIES.write().unwrap().get_mut(path) {
        entry.listed_asset_id = listed_asset_id.to_string();
    }
}

pub fn is_placeholder(path: &Path) -> bool {
    let known = ENTRIES
        .read()
        .map(|entries| entries.contains_key(path))
        .unwrap_or(false);
    known && !path.exists()
}

pub fn remove(path: &Path) {
    ENTRIES.write().unwrap().remove(path);
}

static TRASHING: LazyLock<RwLock<HashSet<String>>> = LazyLock::new(|| RwLock::new(HashSet::new()));

pub fn mark_trashing(asset_ids: &[String]) {
    TRASHING.write().unwrap().extend(asset_ids.iter().cloned());
}

pub fn done_trashing(asset_ids: &[String]) {
    let mut trashing = TRASHING.write().unwrap();
    for id in asset_ids {
        trashing.remove(id);
    }
}

pub fn is_trashing(asset_id: &str) -> bool {
    TRASHING.read().unwrap().contains(asset_id)
}

pub fn clear() {
    ENTRIES.write().unwrap().clear();
    DETAILS.write().unwrap().clear();
    PICTURES.write().unwrap().clear();
}
