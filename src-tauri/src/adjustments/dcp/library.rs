//! The user's own camera profiles, and the table an edit is rendered through.
//!
//! Black-and-white profiles are left out: they come after colour grading, so toning would be lost.

use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, RwLock};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::{AppHandle, Manager};

use super::render::{ProfileRenderer, RawLight, TABLE_SIZE};
use super::{DcpProfile, parse_dcp};
use crate::adjustments::lut_processing::Lut;
use crate::adjustments::negative_conversion::effective_is_raw;
use crate::decode::as_shot::{AsShot, as_shot_for};
use crate::decode::white_balance::WhiteBalance;
use crate::render::hdr::MIDDLE_GREY;
use crate::render::uniforms::target_white_balance;

pub const CAMERA_PROFILE_KEY: &str = "cameraProfile";
pub const CAMERA_PROFILE_AMOUNT_KEY: &str = "cameraProfileAmount";
const FOLDER: &str = "camera-profiles";

/// What an edit stores: which profile, not the profile itself.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProfileChoice {
    pub name: String,
    /// Identity of the file's content. Another version of the same profile still counts, by name.
    #[serde(default)]
    pub digest: String,
}

impl ProfileChoice {
    pub fn of(adjustments: &Value) -> Option<Self> {
        Self::deserialize(&adjustments[CAMERA_PROFILE_KEY]).ok()
    }
}

/// A raw's camera as its profiles are made for: the model, and how its colours were developed.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct RawCamera {
    /// `camera_id` of the camera's name.
    pub id: u64,
    /// Camera RGB before white balance to working RGB at the as-shot white balance.
    pub to_working: [[f32; 3]; 3],
}

/// Camera names compared by letters and digits only: "NIKON Z 8" is "Nikon Z 8".
pub fn camera_id(name: &str) -> u64 {
    let plain: String = name
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    let hash = blake3::hash(plain.as_bytes());
    u64::from_le_bytes(hash.as_bytes()[..8].try_into().expect("eight bytes"))
}

pub struct InstalledProfile {
    pub profile: DcpProfile,
    pub digest: String,
    pub camera: u64,
}

impl InstalledProfile {
    fn new(profile: DcpProfile) -> Arc<Self> {
        Arc::new(Self {
            digest: profile.id.to_hex(),
            camera: camera_id(&profile.unique_camera_model),
            profile,
        })
    }
}

static PROFILES: RwLock<Vec<Arc<InstalledProfile>>> = RwLock::new(Vec::new());

/// Reads every profile in the app's own folder. Called at the start and after an import.
pub fn load(app_data_dir: &Path) {
    let installed = read_folder(&app_data_dir.join(FOLDER))
        .into_iter()
        .map(InstalledProfile::new)
        .collect();
    *PROFILES.write().unwrap_or_else(|e| e.into_inner()) = installed;
}

fn read_folder(folder: &Path) -> Vec<DcpProfile> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("dcp"))
        })
        .collect();
    files.sort();
    let mut profiles = Vec::new();
    for file in files {
        match parse_dcp(&file) {
            Ok(parsed) => profiles.extend(parsed.into_iter().filter(|p| !p.is_black_and_white())),
            Err(error) => log::warn!("Camera profile {} not read: {error}", file.display()),
        }
    }
    profiles
}

/// Adds profiles beside those of other tests, which run at the same time.
#[cfg(test)]
pub(crate) fn install_for_test(profiles: Vec<DcpProfile>) {
    let mut installed = PROFILES.write().unwrap_or_else(|e| e.into_inner());
    installed.extend(profiles.into_iter().map(InstalledProfile::new));
}

pub fn installed() -> Vec<Arc<InstalledProfile>> {
    PROFILES.read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// The exact file first, then this camera's profile of the same name. So an edit copied to a
/// photo from another camera uses that camera's version of the look, or none.
pub fn find(choice: &ProfileChoice, camera: u64) -> Option<Arc<InstalledProfile>> {
    let profiles = PROFILES.read().unwrap_or_else(|e| e.into_inner());
    let mut own = profiles.iter().filter(|p| p.camera == camera);
    own.clone()
        .find(|p| !choice.digest.is_empty() && p.digest == choice.digest)
        .or_else(|| own.find(|p| p.profile.profile_name == choice.name))
        .cloned()
}

/// The name of a profile this edit asks for and does not get, because this computer has none of
/// that name for the photo's camera.
/// A photo that can use no profile at all, such as a merged one, misses no file.
pub fn missing_profile(
    adjustments: &Value,
    is_raw: bool,
    as_shot: impl FnOnce() -> AsShot,
) -> Option<String> {
    let choice = ProfileChoice::of(adjustments)?;
    if !effective_is_raw(is_raw, adjustments) {
        return None;
    }
    let camera = as_shot().camera?;
    find(&choice, camera.id).is_none().then_some(choice.name)
}

/// Copies usable profiles into the app's folder. A file that is there already is left alone.
fn import_files(folder: &Path, sources: &[PathBuf]) -> std::io::Result<ProfileImport> {
    std::fs::create_dir_all(folder)?;
    let mut present: Vec<String> = read_folder(folder).iter().map(|p| p.id.to_hex()).collect();
    let mut result = ProfileImport::default();
    for source in sources {
        let file_name = || {
            let name = source.file_name().unwrap_or(source.as_os_str());
            name.to_string_lossy().into_owned()
        };
        let mut parsed = match parse_dcp(source) {
            Ok(parsed) => parsed,
            Err(error) => {
                log::warn!("Camera profile {} not imported: {error}", source.display());
                result.failed.push(file_name());
                continue;
            }
        };
        parsed.retain(DcpProfile::is_usable);
        if parsed.is_empty() {
            result.failed.push(file_name());
            continue;
        }
        let usable: Vec<_> = parsed.iter().filter(|p| !p.is_black_and_white()).collect();
        if usable.is_empty() {
            result.black_and_white.push(parsed[0].profile_name.clone());
            continue;
        }
        let digest = usable[0].id.to_hex();
        if !present.contains(&digest) {
            let stem = source.file_stem().unwrap_or_default().to_string_lossy();
            let target = folder.join(format!("{stem} {}.dcp", &digest[..8]));
            // Written under another name first, so a copy that breaks off is never read.
            let unfinished = target.with_extension("part");
            let copied = std::fs::copy(source, &unfinished)
                .and_then(|_| std::fs::rename(&unfinished, &target));
            if let Err(error) = copied {
                let _ = std::fs::remove_file(&unfinished);
                return Err(error);
            }
            present.push(digest);
        }
        result
            .imported
            .extend(usable.into_iter().map(|p| p.id.to_hex()));
    }
    Ok(result)
}

/// What became of the files the user picked. Digests for the first, names for the others.
#[derive(Default, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileImport {
    pub imported: Vec<String>,
    pub black_and_white: Vec<String>,
    pub failed: Vec<String>,
}

/// One entry of the profile menu.
#[derive(Debug, Serialize)]
pub struct ProfileEntry {
    pub name: String,
    pub digest: String,
    /// `camera_text` of its camera.
    pub camera: String,
}

/// A camera's identity as the interface gets it; its numbers cannot hold a u64.
pub fn camera_text(camera: Option<RawCamera>) -> Option<String> {
    camera.map(|camera| format!("{:016x}", camera.id))
}

fn entries() -> Vec<ProfileEntry> {
    let mut entries: Vec<_> = installed()
        .iter()
        .map(|p| ProfileEntry {
            name: p.profile.profile_name.clone(),
            digest: p.digest.clone(),
            camera: format!("{:016x}", p.camera),
        })
        .collect();
    entries.sort_by_key(|entry| entry.name.to_lowercase());
    entries
}

fn data_dir(app_handle: &AppHandle) -> Result<PathBuf, String> {
    app_handle.path().app_data_dir().map_err(|e| e.to_string())
}

#[tauri::command]
pub fn list_camera_profiles() -> Vec<ProfileEntry> {
    entries()
}

#[tauri::command]
pub async fn import_camera_profiles(
    app_handle: AppHandle,
    source_paths: Vec<PathBuf>,
) -> Result<ProfileImport, String> {
    let data_dir = data_dir(&app_handle)?;
    tokio::task::spawn_blocking(move || {
        let result = import_files(&data_dir.join(FOLDER), &source_paths);
        load(&data_dir);
        result.map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Deletes the app's copy of a profile. The file it was imported from stays.
#[tauri::command]
pub fn remove_camera_profile(app_handle: AppHandle, digest: String) -> Result<(), String> {
    let data_dir = data_dir(&app_handle)?;
    let removed = installed().into_iter().find(|p| p.digest == digest);
    if let Some(removed) = removed {
        match std::fs::remove_file(&removed.profile.file_path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                return Err(error.to_string());
            }
            _ => {}
        }
    }
    load(&data_dir);
    Ok(())
}

/// What to store for a profile that a Lightroom edit names, `None` when it is not installed for
/// the photo's camera. A preset is for any camera, so it stores the name alone.
pub fn choice_named(name: &str, photo: Option<&Path>) -> Option<ProfileChoice> {
    let of_that_name = installed()
        .into_iter()
        .filter(|p| p.profile.profile_name == name);
    let digest = match photo {
        None => of_that_name.map(|_| String::new()).next()?,
        Some(path) => {
            let candidates: Vec<_> = of_that_name.collect();
            if candidates.is_empty() {
                return None;
            }
            let camera = as_shot_for(&path.to_string_lossy(), &Value::Null)
                .camera?
                .id;
            candidates
                .iter()
                .find(|p| p.camera == camera)?
                .digest
                .clone()
        }
    };
    Some(ProfileChoice {
        name: name.to_string(),
        digest,
    })
}

/// Changes when a different file would be used for the profile an edit names. For cache keys.
pub fn installed_key(choice: &ProfileChoice) -> String {
    let mut digests: Vec<_> = installed()
        .iter()
        .filter(|p| p.digest == choice.digest || p.profile.profile_name == choice.name)
        .map(|p| p.digest.clone())
        .collect();
    digests.sort();
    digests.join(" ")
}

pub struct ProfileTable {
    pub lut: Arc<Lut>,
    /// Scene level at which a neutral colour reaches white, in EV as log2 of the working value.
    pub white_level: f32,
}

type TableKey = (String, String);
type Tables = Vec<(TableKey, Arc<ProfileTable>)>;

/// Baked tables. A drag of the white balance needs a new one for every step.
static TABLES: LazyLock<Mutex<Tables>> = LazyLock::new(Default::default);
const TABLES_KEPT: usize = 8;

/// How much of the profile shows over the neutral rendering, 0 to 1.
pub fn profile_amount(adjustments: &Value) -> f32 {
    adjustments[CAMERA_PROFILE_AMOUNT_KEY]
        .as_f64()
        .map_or(1.0, |percent| (percent / 100.0).clamp(0.0, 1.0) as f32)
}

/// Whether this edit is rendered through a profile. Without the file it is not, and the edit's
/// Match Camera setting applies.
pub fn has_profile(adjustments: &Value, is_raw: bool, as_shot: AsShot) -> bool {
    chosen_profile(adjustments, is_raw, as_shot).is_some()
}

fn chosen_profile(
    adjustments: &Value,
    is_raw: bool,
    as_shot: AsShot,
) -> Option<(Arc<InstalledProfile>, RawCamera)> {
    let choice = ProfileChoice::of(adjustments)?;
    let camera = as_shot
        .camera
        .filter(|_| effective_is_raw(is_raw, adjustments))?;
    let found = find(&choice, camera.id)?;
    let light = light(adjustments, as_shot, camera);
    ProfileRenderer::new(&found.profile, &light, 0.0).map(|_| (found.clone(), camera))
}

/// The white balance that makes a picked colour grey through the edit's profile, `None` when it
/// has none. `sample` is the colour at the as-shot white balance.
pub fn pick_white_balance(
    adjustments: &Value,
    is_raw: bool,
    as_shot: AsShot,
    sample: [f32; 3],
) -> Option<WhiteBalance> {
    let (found, camera) = chosen_profile(adjustments, is_raw, as_shot)?;
    let light = light(adjustments, as_shot, camera);
    found.profile.white_balance_for(&light, sample)
}

fn light(adjustments: &Value, as_shot: AsShot, camera: RawCamera) -> RawLight {
    RawLight {
        camera_to_working: camera.to_working,
        as_shot: as_shot.white_balance,
        chosen: target_white_balance(adjustments, as_shot.white_balance),
    }
}

/// The table for this edit, `None` when it is not rendered through a profile.
pub fn table(adjustments: &Value, is_raw: bool, as_shot: AsShot) -> Option<Arc<ProfileTable>> {
    let (found, camera) = chosen_profile(adjustments, is_raw, as_shot)?;
    let light = light(adjustments, as_shot, camera);
    let key = (found.digest.clone(), format!("{light:?}"));
    {
        let mut tables = TABLES.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(index) = tables.iter().position(|(cached, _)| *cached == key) {
            let used = tables.remove(index);
            let table = used.1.clone();
            tables.push(used);
            return Some(table);
        }
    }
    // The working colour the table is made for already holds the exposure.
    let renderer = ProfileRenderer::new(&found.profile, &light, 0.0)?;
    let table = Arc::new(ProfileTable {
        lut: Arc::new(renderer.bake(TABLE_SIZE)),
        white_level: white_level(&renderer),
    });
    let mut tables = TABLES.lock().unwrap_or_else(|e| e.into_inner());
    if tables.len() >= TABLES_KEPT {
        tables.remove(0);
    }
    tables.push((key, table.clone()));
    Some(table)
}

/// `table`'s 3D table alone, for a render request.
pub fn table_lut(adjustments: &Value, is_raw: bool, as_shot: AsShot) -> Option<Arc<Lut>> {
    table(adjustments, is_raw, as_shot).map(|table| table.lut.clone())
}

fn white_level(renderer: &ProfileRenderer) -> f32 {
    const WHITE_SHARE: f32 = 0.99;
    const BRIGHTEST: f32 = 8.0;
    let shown = |level: f32| renderer.apply([level.exp2(); 3])[1];
    let white = WHITE_SHARE * shown(BRIGHTEST.log2());
    let (mut dark, mut bright) = (MIDDLE_GREY.log2(), BRIGHTEST.log2());
    for _ in 0..24 {
        let middle = 0.5 * (dark + bright);
        if shown(middle) < white {
            dark = middle;
        } else {
            bright = middle;
        }
    }
    bright
}

#[cfg(test)]
#[path = "rapidroom_library_tests.rs"]
mod tests;
