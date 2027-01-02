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

/// The listed photos that Immich shows as one with others, such as a RAW with its JPEG.
static STACKED: LazyLock<RwLock<HashSet<String>>> = LazyLock::new(Default::default);

pub fn set_stacked(listed_asset_id: &str, is_stacked: bool) {
    let mut stacked = STACKED.write().unwrap();
    if is_stacked {
        stacked.insert(listed_asset_id.to_string());
    } else {
        stacked.remove(listed_asset_id);
    }
}

/// Whether a delete of this photo takes another one with it.
pub fn stands_for_two(path: &Path, whole_stack: bool) -> bool {
    get(path).is_some_and(|photo| {
        photo.asset_id != photo.listed_asset_id
            || (whole_stack && STACKED.read().unwrap().contains(&photo.listed_asset_id))
    })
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

pub fn clear() {
    ENTRIES.write().unwrap().clear();
    DETAILS.write().unwrap().clear();
    PICTURES.write().unwrap().clear();
    STACKED.write().unwrap().clear();
}
