//! The files of an Immich server lie in a folder that is named after its address, so a new address
//! begins with an empty one (#1421). What an earlier address has of a photo is copied into it.
//!
//! Immich has no id of its own, and a copied server or a restored backup looks like the first one.
//! What it says for sure is that a photo is there and whose it is. So the files are taken photo by
//! photo, when the server has just named the photo, and not from a folder that somebody else used.
//! They are copied and the folder of the earlier address is only read: nothing of two servers gets
//! mixed there, and an older version finds it as it was.

use futures::StreamExt;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use super::client::{Asset, ImmichClient, is_asset_id};
use super::{files, resolve, sync};

/// Lies in the folder of an address.
const ADDRESSES: &str = ".addresses.json";
/// Lies beside a photo: the addresses whose files it has got.
const TAKEN: &str = ".taken-from.json";
/// The last edits can still be on their way when the address is changed.
const OVERLAP: Duration = Duration::from_secs(60);

#[derive(Serialize, Deserialize, Default, Clone, PartialEq)]
#[serde(default)]
struct Addresses {
    /// The ids of the users whose photos were listed here.
    users: Vec<String>,
    /// The folders of earlier addresses, the last one first.
    earlier: Vec<String>,
}

impl Addresses {
    fn load(folder: &Path) -> io::Result<Option<Self>> {
        match fs::read(folder.join(ADDRESSES)) {
            Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn save(&self, folder: &Path) -> io::Result<()> {
        fs::create_dir_all(folder)?;
        let bytes = json!(self).to_string();
        crate::library::file_ops::write_file_atomic(&folder.join(ADDRESSES), bytes.as_bytes())
    }
}

fn is_server_folder(name: &str) -> bool {
    name.len() == 16 && name.bytes().all(|b| b.is_ascii_hexdigit())
}

fn names_in(folder: &Path) -> Vec<String> {
    let files = fs::read_dir(folder).into_iter().flatten().flatten();
    files
        .filter_map(|file| file.file_name().into_string().ok())
        .collect()
}

/// When edits were saved, sent or fetched in the folder of an address. Not the time of the photos,
/// which is that of Immich, and not that of their folders, which "Clear" changes.
fn edit_times(server: &Path) -> Vec<SystemTime> {
    let photos = names_in(server)
        .into_iter()
        .filter(|name| is_asset_id(name));
    photos
        .flat_map(|photo| {
            let folder = server.join(photo);
            let files = names_in(&folder).into_iter().filter(|name| {
                name == sync::STATE_FILE
                    || name.ends_with(".rrdata")
                    || name.ends_with(".rrhistory")
            });
            files
                .filter_map(|name| fs::metadata(folder.join(name)).ok()?.modified().ok())
                .collect::<Vec<_>>()
        })
        .collect()
}

/// The addresses that were given up before this one was used. Not one that is used in turn with this
/// one: that can be another server with the same photos, such as a copy to try things out.
fn find_earlier(root: &Path, own: &Path) -> Vec<String> {
    let mut others = names_in(root);
    others.retain(|name| is_server_folder(name) && Some(OsStr::new(name)) != own.file_name());
    if others.is_empty() {
        // The usual case, and the times of thousands of photos take long to read.
        return Vec::new();
    }
    let created = fs::metadata(own).and_then(|folder| folder.created()).ok();
    let began = edit_times(own).into_iter().chain(created).min();
    let latest = began.unwrap_or_else(SystemTime::now) + OVERLAP;
    let mut earlier: Vec<_> = others
        .into_iter()
        .map(|name| (edit_times(&root.join(&name)).into_iter().max(), name))
        .filter(|(last, _)| last.is_none_or(|last| last <= latest))
        .collect();
    earlier.sort_unstable();
    earlier.into_iter().rev().map(|(_, name)| name).collect()
}

/// The folders to take from. Which ones is decided once, before the new address is used.
fn earlier_folders(own: &Path, user: &str) -> io::Result<Vec<PathBuf>> {
    let Some(root) = own.parent() else {
        return Ok(Vec::new());
    };
    let known = Addresses::load(own)?;
    let mut addresses = known.clone().unwrap_or_else(|| Addresses {
        earlier: find_earlier(root, own),
        ..Default::default()
    });
    if !addresses.users.iter().any(|known| known == user) {
        addresses.users.push(user.to_string());
    }
    if known.as_ref() != Some(&addresses) {
        addresses.save(own)?;
    }
    let is_theirs = |folder: &PathBuf| match Addresses::load(folder) {
        Ok(Some(other)) => other.users.iter().any(|other| other != user),
        Ok(None) => false,
        Err(_) => true,
    };
    let folders = addresses.earlier.iter().map(|name| root.join(name));
    Ok(folders.filter(|folder| !is_theirs(folder)).collect())
}

/// Before `listed` is shown. Whatever goes wrong leaves a photo as it is, for the next list.
pub(super) async fn take_over(client: &ImmichClient, own: &Path, listed: &[&Asset]) {
    let user = match client.user_id().await {
        Ok(user) if !user.is_empty() => user,
        Ok(_) => return,
        Err(e) => return log::info!("The files of an earlier Immich address are not used: {e}"),
    };
    let found = {
        let (own, user) = (own.to_path_buf(), user.clone());
        tokio::task::spawn_blocking(move || earlier_folders(&own, &user)).await
    };
    let earlier = match found.unwrap_or_else(|e| Err(io::Error::other(e))) {
        Ok(earlier) if !earlier.is_empty() => earlier,
        Ok(_) => return,
        Err(e) => return log::warn!("{} was not read: {e}", own.display()),
    };
    let photos = listed.iter().filter(|asset| !asset.is_trashed);
    let mut photos: Vec<_> = photos.map(|asset| Photo::of(asset, own, &user)).collect();
    // One of a stack is named twice, and several are taken at the same time.
    photos.sort_unstable_by(|a, b| a.id.cmp(&b.id));
    photos.dedup_by(|a, b| a.id == b.id);
    take_photos(earlier.clone(), photos).await;
    if is_first_list(own) {
        // No list waits for these: the server can know none of them.
        let (client, own) = (client.clone(), own.to_path_buf());
        tokio::spawn(async move { take_unsent(&client, &own, earlier, &user).await });
    }
}

/// What the server says of a photo: its id, and where its file is under the new address.
struct Photo {
    id: String,
    path: PathBuf,
    is_own: bool,
}

impl Photo {
    fn of(asset: &Asset, own: &Path, user: &str) -> Self {
        Self {
            id: asset.id.clone(),
            path: resolve::cache_path(asset, own),
            is_own: asset.owner_id == user,
        }
    }
}

async fn take_photos(earlier: Vec<PathBuf>, photos: Vec<Photo>) {
    let taken = tokio::task::spawn_blocking(move || take_all(&earlier, &photos)).await;
    if let Err(e) = taken {
        log::warn!("The files of an earlier Immich address were not taken: {e}");
    }
}

fn is_first_list(own: &Path) -> bool {
    static LOOKED: LazyLock<Mutex<HashSet<PathBuf>>> = LazyLock::new(Default::default);
    LOOKED.lock().unwrap().insert(own.to_path_buf())
}

/// The photos with edits that never reached the server. They are sent without waiting until
/// somebody opens their album. Looked for once after the start.
async fn take_unsent(client: &ImmichClient, own: &Path, earlier: Vec<PathBuf>, user: &str) {
    let ids = {
        let (earlier, own) = (earlier.clone(), own.to_path_buf());
        tokio::task::spawn_blocking(move || unsent(&earlier, &own)).await
    };
    let mut assets = futures::stream::iter(ids.unwrap_or_default())
        .map(|id| async move { client.asset(&id).await })
        .buffer_unordered(super::AT_ONCE);
    let mut photos = Vec::new();
    while let Some(asset) = assets.next().await {
        if let Ok(asset) = asset
            && !asset.is_trashed
        {
            photos.push(Photo::of(&asset, own, user));
        }
    }
    take_photos(earlier, photos).await;
}

fn unsent(earlier: &[PathBuf], own: &Path) -> HashSet<String> {
    let mut ids = HashSet::new();
    for folder in earlier {
        let edits = sync::unsent_edits(folder).into_iter().map(|(id, _)| id);
        let server = name_of(folder);
        ids.extend(edits.filter(|id| !taken_from(&own.join(id)).contains(&server)));
    }
    ids
}

fn take_all(earlier: &[PathBuf], photos: &[Photo]) {
    // Two lists can be loaded at the same time.
    static TURN: Mutex<()> = Mutex::new(());
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let open = crate::catalog::app().map_or_else(Vec::new, files::open_files);
    for server in earlier {
        let there: HashSet<String> = names_in(server).into_iter().collect();
        photos.par_iter().for_each(|photo| {
            // The Editor would save over what comes to the photo that it shows.
            if !there.contains(&photo.id) || open.contains(&photo.path) {
                return;
            }
            if let Err(e) = take(server, photo) {
                let photo = photo.path.display();
                log::warn!("The files of {photo} stay with the earlier address: {e}");
            }
        });
    }
}

fn name_of(server: &Path) -> String {
    let name = server.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

fn taken_from(folder: &Path) -> Vec<String> {
    let note = fs::read(folder.join(TAKEN)).unwrap_or_default();
    serde_json::from_slice(&note).unwrap_or_default()
}

/// Copies what is missing beside `photo`. Nothing there is replaced, so a second try after a crash
/// goes on where the first one stopped.
fn take(server: &Path, listed: &Photo) -> Result<(), String> {
    let photo = listed.path.as_path();
    let (from, Some(to)) = (server.join(&listed.id), photo.parent()) else {
        return Ok(());
    };
    let mut taken = taken_from(to);
    if taken.contains(&name_of(server)) {
        return Ok(());
    }
    let Some(name) = photo.file_name().and_then(OsStr::to_str) else {
        return Ok(());
    };
    let source = from.join(name);
    // Under another name it is not sure what belongs to the photo. And the owner of a photo doesn't
    // get what somebody else did with it.
    let is_of_guest = listed.is_own && sync::is_shared_by_others(&source);
    if files::original_name(&from).as_deref() != Some(name) || is_of_guest {
        return Ok(());
    }
    let failed = |e: io::Error| e.to_string();
    fs::create_dir_all(to).map_err(failed)?;
    files::note_name_of(&source, photo);

    let (edits, mut others): (Vec<_>, Vec<_>) = names_in(&from)
        .into_iter()
        .filter(|file| !file.starts_with('.') && file != name)
        .partition(|file| is_of_edits(file, name));
    // The photo or the History before the edits that go with it.
    others.sort_by_key(|file| file.ends_with(".rrdata"));
    for file in others {
        files::take_file(&from.join(&file), &to.join(&file)).map_err(failed)?;
    }
    files::link_original(&source, photo);
    sync::take_edits(&source, photo, &edits)?;

    taken.push(name_of(server));
    taken.extend(taken_from(&from));
    let note = json!(taken).to_string();
    crate::library::file_ops::write_file_atomic(&to.join(TAKEN), note.as_bytes()).map_err(failed)
}

/// Whether `file` belongs to the edits of the photo `name`, and not to a virtual copy of it or to a
/// photo that was made from it.
fn is_of_edits(file: &str, name: &str) -> bool {
    if crate::decode::formats::is_supported_image_file(file) {
        return false;
    }
    if let Some(ending) = file.strip_prefix(name).and_then(|f| f.strip_prefix('.')) {
        let id = ending.split_once('.').map(|(id, _)| id);
        return !id.is_some_and(crate::library::sidecars::is_virtual_copy_id);
    }
    let of = |path| (Path::new(path).file_stem(), Path::new(path).extension());
    let (stem, ending) = of(file);
    stem == of(name).0 && ending.is_some_and(|ending| ending.eq_ignore_ascii_case("xmp"))
}

#[cfg(test)]
#[path = "rapidroom_addresses_tests.rs"]
mod tests;
