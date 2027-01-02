//! Photos that another program gave the names of each other, like after "no gaps in the numbers"
//! (#1347). Their `.rrdata` stay behind, so each photo finds the edit of another one. Before the
//! import reads them, they go to their photos, but only where it is proven which photo that is:
//! by `edit_of` and `exif_stamp` in the sidecar, or because it did not change since the last import
//! noted it. The rest stays where it is and is counted.

use super::*;
use crate::library::rapidroom_delete::TrashFn;
use crate::library::rapidroom_file_actions::begin_in;
use crate::library::sidecars::parse_sidecar_name;
use crate::library::two_phase_rename::{FileMove, execute_recoverable, recover_leftover};
use crate::metadata::rapidroom_edit_of::{self as edit_of, Owner, stamp_of};
use crate::metadata::rapidroom_sidecar::{note_rapidroom_sidecar_removed, update_primary_sidecar};
use crate::metadata::sidecar::lock_sidecars;

type FileStamp = (u64, u64);

/// A photo and its `.rrdata` when an import ended.
#[derive(Serialize, Deserialize, Debug, Clone)]
pub(super) struct Seen {
    photo: FileStamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sidecar: Option<FileStamp>,
    at: i64,
}

pub(super) fn seen(photo: &Path) -> Option<Seen> {
    Some(Seen {
        photo: stamp_of(photo)?,
        sidecar: stamp_of(&get_primary_sidecar_path(photo)),
        at: crate::metadata::history::now_ms(),
    })
}

#[derive(Default, Debug)]
pub(super) struct Renumbered {
    /// Photos that got their edit back.
    pub followed: usize,
    /// Photos with an edit beside them that can be that of another one, or whose own is elsewhere.
    pub unclear: HashSet<String>,
    /// For the albums: entries of deleted photos, and the other photos' old and new paths.
    pub gone: HashSet<String>,
    pub renamed: HashMap<String, String>,
}

impl Renumbered {
    pub fn pairs(&self) -> Vec<(PathBuf, PathBuf)> {
        let pair = |(old, new): (&String, &String)| (old.into(), new.into());
        self.renamed.iter().map(pair).collect()
    }
}

struct Moved {
    old: PathBuf,
    new: PathBuf,
    stamp: Option<FileStamp>,
}

#[derive(PartialEq, Debug)]
enum Fate {
    Stays,
    Moves(PathBuf),
    /// The edit of a photo that is gone from the catalog, at the place of another one.
    Trashed,
    /// Nothing but camera data, in the way of an edit.
    Dropped,
}

/// The files of one edit: of a photo itself (`copy` is `None`) or of a virtual copy.
struct Edit {
    place: PathBuf,
    copy: Option<String>,
    files: Vec<PathBuf>,
    owner: Option<String>,
    is_blank: bool,
    fate: Fate,
}

impl Edit {
    fn sidecar(&self) -> Option<&PathBuf> {
        let is_sidecar = |file: &&PathBuf| file.extension().is_some_and(|ext| ext == "rrdata");
        self.files.iter().find(is_sidecar)
    }

    fn moves(&self) -> bool {
        matches!(self.fate, Fate::Moves(_))
    }
}

fn moved_photos(
    source: &ImportSource,
    roots: &HashMap<String, PathBuf>,
    base: &Base,
) -> HashMap<String, Moved> {
    let moved = |image: &SourceImage| {
        let row = base.images.get(&image.key)?;
        let old = parse_virtual_path(&row.entity).0;
        if join_rel(roots.get(&image.root_key)?, &image.rel_path) == old {
            return None;
        }
        let new = locate(image, roots, Some(row)).filter(|new| *new != old)?;
        let stamp = stamp_of(&new);
        Some((image.key.clone(), Moved { old, new, stamp }))
    };
    source
        .images
        .par_iter()
        .filter(|image| image.master_key.is_none())
        .filter_map(moved)
        .collect()
}

/// The photo that each place had in the last import.
fn residents(base: &Base) -> HashMap<&Path, &str> {
    base.images
        .iter()
        .filter(|(_, row)| !row.entity.contains("?vc="))
        .map(|(key, row)| (Path::new(&row.entity), key.as_str()))
        .collect()
}

fn edits_at(places: &HashSet<&Path>) -> std::io::Result<Vec<Edit>> {
    let folders: HashSet<&Path> = places.iter().filter_map(|place| place.parent()).collect();
    let mut edits: HashMap<(PathBuf, Option<String>), Vec<PathBuf>> = HashMap::new();
    for folder in folders {
        let files = match std::fs::read_dir(folder) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            files => files?,
        };
        for file in files {
            let file = file?.path();
            let name = file.file_name().unwrap_or_default().to_string_lossy();
            let as_sidecar = match (
                name.strip_suffix(".rrhistory"),
                name.strip_suffix(".rrexif"),
            ) {
                (Some(stem), _) | (_, Some(stem)) => format!("{stem}.rrdata"),
                _ => name.into_owned(),
            };
            let Some((photo, copy)) = parse_sidecar_name(&as_sidecar) else {
                continue;
            };
            let place = folder.join(photo);
            if places.contains(place.as_path()) {
                let edit = edits.entry((place, copy.map(str::to_string)));
                edit.or_default().push(file);
            }
        }
    }
    let edit = |((place, copy), files)| Edit {
        place,
        copy,
        files,
        owner: None,
        is_blank: false,
        fate: Fate::Stays,
    };
    Ok(edits.into_iter().map(edit).collect())
}

fn find_owners(
    edits: &mut [Edit],
    base: &Base,
    moved: &HashMap<String, Moved>,
    residents: &HashMap<&Path, &str>,
) {
    let mut photos: HashMap<FileStamp, HashSet<&str>> = HashMap::new();
    let mut sidecars: HashMap<FileStamp, HashSet<&str>> = HashMap::new();
    for (key, seen) in &base.seen {
        photos.entry(seen.photo).or_default().insert(key);
        if let Some(sidecar) = seen.sidecar {
            sidecars.entry(sidecar).or_default().insert(key);
        }
    }
    for (key, photo) in moved {
        if let Some(stamp) = photo.stamp {
            photos.entry(stamp).or_default().insert(key);
        }
    }
    // Some drives count time in steps of two seconds: photos of one burst can look the same.
    let only = |keys: Option<&HashSet<&str>>| match keys {
        Some(keys) if keys.len() == 1 => keys.iter().next().map(|key| key.to_string()),
        _ => None,
    };
    // The owner, or `None` when the sidecar itself says nothing.
    let read = |edit: &mut Edit| -> Option<Option<String>> {
        let sidecar = edit.sidecar()?.clone();
        let Ok(metadata) = sidecar::try_load(&sidecar) else {
            return Some(None);
        };
        if edit.copy.is_none() {
            edit.is_blank = rapidroom_followed::is_blank(&sidecar, &edit.place).unwrap_or_default();
            let noted = stamp_of(&sidecar).and_then(|stamp| only(sidecars.get(&stamp)));
            if noted.is_some() {
                return Some(noted);
            }
        }
        let resident = residents.get(edit.place.as_path());
        let settled = resident.and_then(|key| base.seen.get(*key));
        match edit_of::owner(&metadata, settled.map(|seen| seen.at)) {
            Owner::Photo(stamp) => Some(only(photos.get(&stamp))),
            Owner::Mixed => Some(None),
            Owner::Unknown => None,
        }
    };
    let found: Vec<_> = edits.par_iter_mut().map(read).collect();
    let own: HashMap<PathBuf, Option<String>> = edits
        .iter()
        .zip(&found)
        .filter(|(edit, _)| edit.copy.is_none())
        .map(|(edit, owner)| (edit.place.clone(), owner.clone().flatten()))
        .collect();
    // An older version stored no stamp in a virtual copy. It was always shown with its photo.
    for (edit, owner) in edits.iter_mut().zip(found) {
        edit.owner = owner.unwrap_or_else(|| own.get(&edit.place).cloned().flatten());
    }
}

/// Decides what happens to each edit. One only moves to a place that is free or becomes free.
fn decide(edits: &mut [Edit], moved: &HashMap<String, Moved>, source: &ImportSource) {
    let current: HashSet<&str> = source.images.iter().map(|i| i.key.as_str()).collect();
    let taken: HashSet<&Path> = moved.values().map(|photo| photo.new.as_path()).collect();
    let mut count: HashMap<(String, Option<String>), [usize; 2]> = HashMap::new();
    for edit in edits.iter_mut() {
        let Some(owner) = &edit.owner else {
            continue;
        };
        if let Some(photo) = moved.get(owner) {
            if photo.new != edit.place {
                edit.fate = Fate::Moves(photo.new.clone());
            }
        } else if !edit.is_blank
            && !current.contains(owner.as_str())
            && taken.contains(edit.place.as_path())
        {
            edit.fate = Fate::Trashed;
        }
        let count = count.entry((owner.clone(), edit.copy.clone()));
        count.or_default()[usize::from(edit.is_blank)] += 1;
    }
    for edit in edits.iter_mut() {
        // Two edits for one photo: no way to tell which one counts.
        let id = edit.owner.clone().map(|owner| (owner, edit.copy.clone()));
        let [edited, blank] = id
            .and_then(|id| count.get(&id).copied())
            .unwrap_or_default();
        if edit.moves() && (edited > 1 || edit.is_blank && edited + blank > 1) {
            edit.fate = Fate::Stays;
        }
    }
}

fn keep_blocked(edits: &mut [Edit]) {
    loop {
        let at: HashMap<(PathBuf, Option<String>), usize> = edits
            .iter()
            .enumerate()
            .map(|(index, edit)| ((edit.place.clone(), edit.copy.clone()), index))
            .collect();
        let mut dropped = Vec::new();
        let mut blocked = HashSet::new();
        for edit in edits.iter() {
            let Fate::Moves(new) = &edit.fate else {
                continue;
            };
            let Some(&index) = at.get(&(new.clone(), edit.copy.clone())) else {
                continue;
            };
            if edits[index].fate == Fate::Stays {
                if edits[index].is_blank {
                    dropped.push(index);
                } else {
                    blocked.extend(edit.owner.clone());
                }
            }
        }
        if blocked.is_empty() {
            dropped
                .into_iter()
                .for_each(|i| edits[i].fate = Fate::Dropped);
            return;
        }
        for edit in edits.iter_mut().filter(|edit| edit.moves()) {
            if edit.owner.as_ref().is_some_and(|key| blocked.contains(key)) {
                edit.fate = Fate::Stays;
            }
        }
    }
}

fn move_files(edits: &[Edit], journal: &Path) -> Result<(), String> {
    let mut moves = Vec::new();
    for edit in edits {
        let Fate::Moves(new) = &edit.fate else {
            continue;
        };
        let (old_name, new_name) = (edit.place.file_name(), new.file_name());
        let (Some(old_name), Some(new_name)) = (old_name, new_name) else {
            continue;
        };
        for file in &edit.files {
            let name = file.file_name().unwrap_or_default().to_string_lossy();
            let rest = &name[old_name.to_string_lossy().len()..];
            let name = format!("{}{rest}", new_name.to_string_lossy());
            moves.push(FileMove::new(file, new.with_file_name(name)));
        }
    }
    let is_sidecar = |path: &&PathBuf| path.extension().is_some_and(|ext| ext == "rrdata");
    let sidecars: HashSet<PathBuf> = moves
        .iter()
        .flat_map(|step| [&step.from, &step.to])
        .filter(is_sidecar)
        .cloned()
        .collect();
    if !moves.is_empty() {
        let _sidecars = lock_sidecars(&Vec::from_iter(sidecars)).map_err(text)?;
        for edit in edits.iter().filter(|edit| edit.fate == Fate::Dropped) {
            for file in &edit.files {
                std::fs::remove_file(file).map_err(text)?;
            }
        }
        execute_recoverable(&moves, journal).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// The library and the other app's plug-in get to know the sidecars at their new places.
fn announce(edits: &[Edit]) {
    for edit in edits {
        let Some(sidecar) = edit.sidecar().filter(|_| edit.fate != Fate::Stays) else {
            continue;
        };
        if !sidecar.exists() {
            note_rapidroom_sidecar_removed(sidecar);
        }
        let Fate::Moves(new) = &edit.fate else {
            continue;
        };
        let copy = edit.copy.as_deref().unwrap_or_default();
        let (_, to) = parse_virtual_path(&virtual_path(&new.to_string_lossy(), copy));
        let settle = |metadata: &mut ImageMetadata| {
            metadata.extra.remove(edit_of::KEY);
        };
        if let Err(e) = update_primary_sidecar(&to, false, settle) {
            log::warn!("{}: {e}", to.display());
        }
        if let Ok(metadata) = sidecar::try_load(&to) {
            sidecar::notify_written(new, &to, &metadata);
        }
    }
}

fn journal() -> Option<PathBuf> {
    crate::catalog::data_dir().map(|dir| dir.join(BASES_DIR).join("sidecars.intent"))
}

/// What to do about the albums. Without a note of the photo from the last import, only an edit that
/// followed proves that the photo was renamed outside RapidRoom.
fn album_changes(
    found: &mut Renumbered,
    edits: &[Edit],
    base: &Base,
    moved: &HashMap<String, Moved>,
    source: &ImportSource,
    residents: &HashMap<&Path, &str>,
) {
    let current: HashSet<&str> = source.images.iter().map(|i| i.key.as_str()).collect();
    let followed: HashSet<&String> = edits
        .iter()
        .filter(|edit| edit.moves())
        .filter_map(|edit| edit.owner.as_ref())
        .collect();
    for (key, photo) in moved {
        if !base.seen.contains_key(key) && !followed.contains(key) {
            continue;
        }
        if let Some(&before) = residents.get(photo.new.as_path())
            && !moved.contains_key(before)
        {
            if current.contains(before) {
                continue;
            }
            found.gone.insert(photo.new.to_string_lossy().into_owned());
        }
        let [old, new] = [&photo.old, &photo.new].map(|path| path.to_string_lossy().into_owned());
        found.renamed.insert(old, new);
    }
}

pub(super) fn follow(
    source: &ImportSource,
    roots: &HashMap<String, PathBuf>,
    base: &mut Base,
    trash: TrashFn,
) -> Result<Renumbered, String> {
    let Some(journal) = journal().filter(|_| !base.images.is_empty()) else {
        return Ok(Renumbered::default());
    };
    recover_leftover(&journal)?;
    let (moved, _action) = loop {
        let start = moved_photos::now();
        rapidroom_own_renames::apply(base);
        let moved = moved_photos(source, roots, base);
        let residents = residents(base);
        let is_taken = |(key, photo): (&String, &Moved)| {
            let before = residents.get(photo.new.as_path());
            before.is_some_and(|before| before != key)
        };
        if !moved.iter().any(is_taken) {
            return Ok(Renumbered::default());
        }
        let folders = moved.values().flat_map(|photo| [&photo.old, &photo.new]);
        let folders = folders.filter_map(|path| path.parent());
        let action = begin_in(&folders.map(Path::to_path_buf).collect())?;
        // Renamed in RapidRoom while this waited.
        if moved_photos::now() == start {
            break (moved, action);
        }
    };
    let residents = residents(base);
    let places: HashSet<&Path> = moved
        .values()
        .flat_map(|photo| [photo.old.as_path(), photo.new.as_path()])
        .collect();
    let mut edits = edits_at(&places).map_err(text)?;
    find_owners(&mut edits, base, &moved, &residents);
    decide(&mut edits, &moved, source);

    let of_deleted: Vec<PathBuf> = edits
        .iter()
        .filter(|edit| edit.fate == Fate::Trashed)
        .flat_map(|edit| edit.files.clone())
        .collect();
    if !of_deleted.is_empty()
        && let Err(e) = trash(&of_deleted)
    {
        log::warn!("The edits of deleted photos could not go to the trash: {e}");
        for edit in edits.iter_mut().filter(|e| e.fate == Fate::Trashed) {
            edit.fate = Fate::Stays;
        }
    }
    keep_blocked(&mut edits);
    if let Err(e) = move_files(&edits, &journal) {
        log::warn!("The edits of renumbered photos stay where they are: {e}");
        for edit in edits.iter_mut().filter(|edit| edit.moves()) {
            edit.fate = Fate::Stays;
        }
    }
    announce(&edits);

    let mut found = Renumbered::default();
    let mut followed = HashSet::new();
    let arrived: HashMap<&Path, &String> = moved
        .iter()
        .filter(|(_, photo)| residents.contains_key(photo.new.as_path()))
        .map(|(key, photo)| (photo.new.as_path(), key))
        .collect();
    for edit in edits.iter().filter(|edit| !edit.is_blank) {
        if edit.moves() {
            followed.insert(edit.owner.clone());
        }
        if edit.fate != Fate::Stays {
            continue;
        }
        let owner = edit.owner.as_ref();
        if let Some((key, photo)) = owner.and_then(|owner| moved.get_key_value(owner))
            && photo.new != edit.place
        {
            found.unclear.insert(key.clone());
        }
        if let Some(&key) = arrived.get(edit.place.as_path())
            && owner != Some(key)
        {
            found.unclear.insert(key.clone());
        }
    }
    found.followed = followed.len();
    album_changes(&mut found, &edits, base, &moved, source, &residents);
    Ok(found)
}

#[cfg(not(test))]
pub(super) use crate::library::rapidroom_delete::system_trash as to_trash;

#[cfg(test)]
pub(super) use tests::to_trash;

#[cfg(test)]
#[path = "rapidroom_renumbered_tests.rs"]
mod tests;
