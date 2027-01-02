//! Photos that another program gave the names of each other, like after "no gaps in the numbers"
//! (#1347). Their `.rrdata` stay behind, so each photo finds the edit of another one. Before the
//! import reads them, they go to their photos, but only where it is proven which photo that is:
//! by `edit_of` and `exif_stamp` in the sidecar, or because it did not change since the last import
//! noted it. The rest stays where it is and is counted.

use super::rapidroom_jpeg_half::{in_catalog, is_jpeg, is_jpeg_file};
use super::*;
use crate::library::rapidroom_delete::TrashFn;
use crate::library::rapidroom_file_actions::begin_in;
use crate::library::sidecars::parse_sidecar_name;
use crate::library::two_phase_rename::{
    FileMove, execute_recoverable, is_same_drive, recover_leftover,
};
use crate::metadata::rapidroom_edit_of::{self as edit_of, Owner, stamp_of};
use crate::metadata::rapidroom_sidecar::{note_rapidroom_sidecar_removed, update_primary_sidecar};
use crate::metadata::sidecar::lock_sidecars;

type FileStamp = (u64, u64);

/// A photo and its `.rrdata` when an import ended.
#[derive(Serialize, Deserialize, Debug, Clone)]
pub(super) struct Seen {
    pub photo: FileStamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sidecar: Option<FileStamp>,
    /// The edit in it. Storing camera data changes the file, but not this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    edit: Option<String>,
    /// Its name in the catalog. Unlike its place, a rename in RapidRoom does not change it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    named: Option<String>,
    at: i64,
}

impl Seen {
    /// The other app has not given it a new name since.
    pub fn is_named(&self, name: Option<String>) -> bool {
        name.is_some() && self.named == name
    }
}

pub(super) fn seen(photo: &Path, named: Option<String>) -> Option<Seen> {
    let path = get_primary_sidecar_path(photo);
    let sidecar = stamp_of(&path);
    let metadata = sidecar.and_then(|_| sidecar::try_load(&path).ok());
    Some(Seen {
        photo: stamp_of(photo)?,
        sidecar,
        edit: metadata.and_then(|metadata| edit_of::edit_in(&metadata)),
        named,
        at: crate::metadata::history::now_ms(),
    })
}

/// The photos of the last import by their stamps. Those that look the same are left out.
pub(super) struct Looks {
    only: HashMap<FileStamp, String>,
    known: HashSet<String>,
}

impl Looks {
    pub fn of(base: &Base) -> Self {
        let mut photos: HashMap<FileStamp, Option<&String>> = HashMap::new();
        for (key, seen) in &base.seen {
            let same = photos.entry(seen.photo);
            same.and_modify(|key| *key = None).or_insert(Some(key));
        }
        let only = photos.into_iter();
        Self {
            only: only
                .filter_map(|(stamp, key)| Some((stamp, key?.clone())))
                .collect(),
            known: base.seen.keys().cloned().collect(),
        }
    }

    /// Not for a photo that is new in the catalog: it can be a copy of the file.
    pub fn is_another(&self, path: &Path, key: &str) -> bool {
        let found = || self.only.get(&stamp_of(path)?);
        self.known.contains(key) && found().is_some_and(|found| found != key)
    }
}

/// The edits of photos that are gone from the catalog, until another photo has the name: its import
/// can come much later.
pub(super) fn orphans(
    base: &Base,
    source: &ImportSource,
    images: &HashMap<String, String>,
) -> HashMap<String, Row<Seen>> {
    let current: HashSet<&str> = source.images.iter().map(|i| i.key.as_str()).collect();
    let taken: HashSet<&String> = images.values().collect();
    let gone = base.images.iter().filter_map(|(key, row)| {
        let entity = row.entity.clone();
        let value = base.seen.get(key)?.clone();
        (!current.contains(in_catalog(key))).then(|| (key.clone(), Row { entity, value }))
    });
    let before = base.orphans.clone().into_iter();
    let mut orphans: Vec<_> = before
        .filter(|(key, _)| !current.contains(in_catalog(key)))
        .chain(gone)
        .filter(|(_, row)| !taken.contains(&row.entity))
        .collect();
    // It can be the edit of a virtual copy alone.
    let places = orphans.iter().map(|(_, row)| Path::new(&row.entity));
    let edits = edits_at(&places.collect());
    let left: Option<HashSet<PathBuf>> = edits
        .map(|edits| edits.into_iter().map(|edit| edit.place).collect())
        .ok();
    let is_left = |place: &Path| {
        left.as_ref().is_none_or(|left| left.contains(place))
            || place.parent().is_some_and(|folder| !folder.exists())
    };
    orphans.retain(|(_, row)| is_left(Path::new(&row.entity)));
    orphans.into_iter().collect()
}

#[derive(Default, Debug)]
pub(super) struct Renumbered {
    /// Photos that got their edit back.
    pub followed: usize,
    /// Photos with an edit beside them that can be that of another one, or whose own is elsewhere.
    pub unclear: HashSet<String>,
    /// Photos whose edits could not be moved now. They are left out, so that the next import finds
    /// them as this one did.
    pub waiting: HashSet<String>,
    /// For the albums: entries of deleted photos, and the other photos' old and new paths.
    pub gone: HashSet<String>,
    pub renamed: HashMap<String, String>,
}

impl Renumbered {
    fn later(moved: HashMap<String, Moved>) -> Self {
        Self {
            waiting: moved.into_keys().collect(),
            ..Self::default()
        }
    }

    pub fn pairs(&self) -> Vec<(PathBuf, PathBuf)> {
        let pair = |(old, new): (&String, &String)| (old.into(), new.into());
        self.renamed.iter().map(pair).collect()
    }
}

struct Moved {
    /// The same as `new` for a photo that the last import did not have.
    old: PathBuf,
    new: PathBuf,
    stamp: Option<FileStamp>,
}

impl Moved {
    fn is_new(&self) -> bool {
        self.old == self.new
    }
}

#[derive(PartialEq, Debug)]
enum Fate {
    Stays,
    Moves(PathBuf),
    /// To another drive, which is no rename: `sync_photo` copies it there.
    Copied(PathBuf),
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
    /// Made for some photo, but nobody knows which one.
    is_foreign: bool,
    /// Changed while another photo had the name.
    is_mixed: bool,
    is_blank: bool,
    fate: Fate,
}

impl Edit {
    fn sidecar(&self) -> Option<&PathBuf> {
        let is_sidecar = |file: &&PathBuf| file.extension().is_some_and(|ext| ext == "rrdata");
        self.files.iter().find(is_sidecar)
    }

    fn has_only_camera_data(&self, sidecar: &Path) -> bool {
        let is_xmp = |file: &PathBuf| file.extension().is_some_and(|ext| ext == "xmp");
        !self.files.iter().any(is_xmp)
            && rapidroom_followed::is_blank(sidecar, &self.place).unwrap_or_default()
    }

    fn moves(&self) -> bool {
        matches!(self.fate, Fate::Moves(_))
    }
}

fn seen_photo<'a>(base: &'a Base, key: &str) -> Option<&'a Seen> {
    let orphan = || base.orphans.get(key).map(|row| &row.value);
    base.seen.get(key).or_else(orphan)
}

/// Some drives count time in steps of two seconds: photos of one burst can look the same.
fn only(keys: Option<&HashSet<&str>>) -> Option<String> {
    let keys = keys.filter(|keys| keys.len() == 1)?;
    keys.iter().next().map(|key| key.to_string())
}

fn moved_photos(
    images: &[&SourceImage],
    roots: &HashMap<String, PathBuf>,
    base: &Base,
) -> HashMap<String, Moved> {
    let mut photos: HashMap<FileStamp, HashSet<&str>> = HashMap::new();
    let orphans = base.orphans.iter().map(|(key, row)| (key, &row.value));
    for (key, seen) in base.seen.iter().chain(orphans) {
        photos.entry(seen.photo).or_default().insert(key);
    }
    let photo_at = |stamp: Option<FileStamp>| only(photos.get(&stamp?));
    let residents = residents(base);
    let moved = |image: &SourceImage| {
        let Some(row) = base.images.get(&image.key) else {
            // Added to the catalog again, the photo that was there is the same one.
            let new = locate(image, roots, None)?;
            let before = seen_photo(base, residents.get(new.as_path())?)?.photo;
            let stamp = stamp_of(&new).filter(|stamp| *stamp != before)?;
            let (old, stamp) = (new.clone(), Some(stamp));
            return Some((image.key.clone(), Moved { old, new, stamp }));
        };
        let old = parse_virtual_path(&row.entity).0;
        let named = name_of(image, roots)?;
        if Path::new(&named) == old {
            return None;
        }
        let new = locate(image, roots, Some(row)).filter(|new| *new != old)?;
        let stamp = stamp_of(&new);
        // Renamed in RapidRoom, and the catalog does not know it yet: what it names is another photo.
        let is_proven = photo_at(stamp).is_some_and(|key| key == image.key);
        let is_named_as_before = || {
            let seen = seen_photo(base, &image.key);
            seen.is_some_and(|seen| seen.is_named(Some(named)))
        };
        if !is_proven && is_named_as_before()
            || photo_at(stamp).is_some_and(|key| key != image.key)
            || photo_at(stamp_of(&old)).is_some_and(|key| key == image.key)
        {
            return None;
        }
        Some((image.key.clone(), Moved { old, new, stamp }))
    };
    let mut photos: HashMap<String, Moved> = images
        .par_iter()
        .filter(|image| image.master_key.is_none())
        .filter_map(|image| moved(image))
        .collect();
    // A JPEG goes where its RAW is: what else has its name in the catalog is that of another one.
    let is_beside = |key: &str, jpeg: &Path| {
        let row = || base.images.get(key).map(|row| Path::new(&row.entity));
        let raw = photos.get(key).map(|raw| raw.new.as_path()).or_else(row);
        raw.is_none_or(|raw| raw.with_extension("") == jpeg.with_extension(""))
    };
    let strangers: HashSet<String> = photos
        .iter()
        .filter(|(key, photo)| is_jpeg(key) && !is_beside(in_catalog(key), &photo.new))
        .map(|(key, _)| key.clone())
        .collect();
    photos.retain(|key, _| !strangers.contains(key));
    photos
}

/// The photo that each place had in the last import, or before it was deleted.
fn residents(base: &Base) -> HashMap<&Path, &str> {
    let orphans = base.orphans.iter().map(|(key, row)| (key, &row.entity));
    let images = base.images.iter().map(|(key, row)| (key, &row.entity));
    orphans
        .chain(images.filter(|(_, place)| !place.contains("?vc=")))
        .map(|(key, place)| (Path::new(place), key.as_str()))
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
            // The other app renames the .xmp of a RAW. It does not know that of the JPEG beside it.
            let xmp = name.strip_suffix(".xmp");
            let stem = name
                .strip_suffix(".rrhistory")
                .or_else(|| name.strip_suffix(".rrexif"))
                .or_else(|| xmp.filter(|photo| is_jpeg_file(Path::new(photo))));
            let as_sidecar = match stem {
                Some(stem) => format!("{stem}.rrdata"),
                None => name.into_owned(),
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
        is_foreign: false,
        is_mixed: false,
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
    let arrived: HashMap<&Path, &str> = moved
        .iter()
        .map(|(key, photo)| (photo.new.as_path(), key.as_str()))
        .collect();
    let mut photos: HashMap<FileStamp, HashSet<&str>> = HashMap::new();
    let mut sidecars: HashMap<FileStamp, HashSet<&str>> = HashMap::new();
    let orphans = base.orphans.iter().map(|(key, row)| (key, &row.value));
    for (key, seen) in base.seen.iter().chain(orphans) {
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
    // The owner, or `None` when the sidecar itself says nothing.
    let read = |edit: &mut Edit| -> Option<Option<String>> {
        let sidecar = edit.sidecar()?.clone();
        let Ok(metadata) = sidecar::try_load(&sidecar) else {
            return Some(None);
        };
        let resident = residents.get(edit.place.as_path()).copied();
        let settled = resident.and_then(|key| seen_photo(base, key));
        // Saved for the photo that came here, but on top of what was here before. An older version,
        // and the camera data that is stored when a folder is listed, leave no word about that.
        let is_doubtful = |key: &String, is_blank: bool| {
            let had_edit = || settled.is_none_or(|seen| seen.edit.is_some());
            !is_blank
                && arrived.get(edit.place.as_path()) == Some(&key.as_str())
                && resident.is_some_and(|resident| resident != key)
                && (edit.copy.is_some() || had_edit())
        };
        if edit.copy.is_none() {
            edit.is_blank = edit.has_only_camera_data(&sidecar);
            let same = edit_of::edit_in(&metadata);
            let noted = stamp_of(&sidecar).and_then(|stamp| only(sidecars.get(&stamp)));
            // Files that are written together can have the same time and size.
            let noted = noted.filter(|key| seen_photo(base, key).is_some_and(|s| s.edit == same));
            if noted.is_some() {
                return Some(noted);
            }
            if same.is_some() && settled.is_some_and(|seen| seen.edit == same) {
                return Some(resident.map(str::to_string));
            }
        }
        match edit_of::owner(&metadata, settled.map(|seen| seen.at)) {
            Owner::Photo(stamp) => {
                let owner = only(photos.get(&stamp));
                Some(owner.filter(|key| !is_doubtful(key, edit.is_blank)))
            }
            Owner::Mixed => {
                edit.is_mixed = true;
                Some(None)
            }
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
        let with_photo = || {
            let owner = own.get(&edit.place).cloned().flatten()?;
            let is_new_here = arrived.get(edit.place.as_path()) == Some(&owner.as_str());
            let was_here = residents.get(edit.place.as_path());
            let is_sure = !is_new_here || was_here.is_none_or(|key| *key == owner);
            is_sure.then_some(owner)
        };
        let is_mixed = edit.is_mixed;
        // Where no photo is any more, nobody else can have left it.
        let of_the_last = || {
            let is_left = !arrived.contains_key(edit.place.as_path()) && !edit.place.exists();
            let last = residents.get(edit.place.as_path());
            let last = last.filter(|_| is_left && !is_mixed)?;
            Some(last.to_string())
        };
        edit.is_foreign = owner == Some(None);
        edit.owner = owner.unwrap_or_else(with_photo).or_else(of_the_last);
    }
}

/// Decides what happens to each edit. One only moves to a place that is free or becomes free.
fn decide(edits: &mut [Edit], moved: &HashMap<String, Moved>, source: &ImportSource) {
    let current: HashSet<&str> = source.images.iter().map(|i| i.key.as_str()).collect();
    // A new one can be the old one with a changed file, so nothing goes to the trash for it.
    let arrived = moved.values().filter(|photo| !photo.is_new());
    let taken: HashSet<&Path> = arrived.map(|photo| photo.new.as_path()).collect();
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
            && !current.contains(in_catalog(owner))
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

/// Gone from the catalog is not gone: a photo that was only taken out of it, or added again, can
/// have another name in the same folder. Its edit does not go to the trash.
fn keep_living(edits: &mut [Edit], base: &Base) {
    let trashed = || edits.iter().filter(|edit| edit.fate == Fate::Trashed);
    let folders: HashSet<&Path> = trashed().filter_map(|edit| edit.place.parent()).collect();
    let files: HashSet<FileStamp> = folders
        .into_iter()
        .filter_map(|folder| std::fs::read_dir(folder).ok())
        .flat_map(|files| files.flatten())
        .filter_map(|file| stamp_of(&file.path()))
        .collect();
    for edit in edits.iter_mut().filter(|e| e.fate == Fate::Trashed) {
        let owner = edit.owner.as_ref().and_then(|key| seen_photo(base, key));
        if owner.is_none_or(|seen| files.contains(&seen.photo)) {
            edit.fate = Fate::Stays;
        }
    }
}

/// An edit that goes to another drive, unless another photo has its old name: then it stays.
fn leave_to_copy(edits: &mut [Edit], moved: &HashMap<String, Moved>) {
    let taken: HashSet<&Path> = moved.values().map(|photo| photo.new.as_path()).collect();
    for edit in edits {
        if let Fate::Moves(new) = &edit.fate
            && !is_same_drive(&edit.place, new)
        {
            edit.fate = match taken.contains(edit.place.as_path()) {
                true => Fate::Stays,
                false => Fate::Copied(new.clone()),
            };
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

/// The edit is with its photo again. Its date stays: "recently edited" goes by it.
fn settle(sidecar: &Path) -> std::io::Result<()> {
    let modified = std::fs::metadata(sidecar)?.modified()?;
    update_primary_sidecar(sidecar, false, |metadata| {
        metadata.extra.remove(edit_of::KEY);
    })?;
    let file = std::fs::File::options().write(true).open(sidecar)?;
    file.set_modified(modified)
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
        let Ok(mut metadata) = sidecar::try_load(&to) else {
            continue;
        };
        if metadata.extra.contains_key(edit_of::KEY) {
            if let Err(e) = settle(&to) {
                log::warn!("{}: {e}", to.display());
            }
            metadata = sidecar::try_load(&to).unwrap_or(metadata);
        }
        sidecar::notify_written(new, &to, &metadata);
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
            // A JPEG can be gone although its RAW is not.
            let is_gone = is_jpeg(before) && base.seen.contains_key(before);
            if current.contains(in_catalog(before)) && !is_gone {
                continue;
            }
            found.gone.insert(photo.new.to_string_lossy().into_owned());
        }
        let [old, new] = [&photo.old, &photo.new].map(|path| path.to_string_lossy().into_owned());
        found.renamed.insert(old, new);
    }
}

/// At the start of the app: after a crash in the middle, edits can have temporary names.
pub(crate) fn recover() {
    if let Some(journal) = journal()
        && let Err(e) = recover_leftover(&journal, false)
    {
        log::warn!("Edits that were being moved stay under temporary names: {e}");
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
    recover_leftover(&journal, true)?;
    let (jpegs, separate) = rapidroom_jpeg_half::renamed(source, roots, base);
    let rows = source.images.iter().filter(|i| !separate.contains(&i.key));
    let images: Vec<&SourceImage> = rows.chain(&jpegs).collect();
    let (moved, is_taken, _action) = loop {
        let start = moved_photos::now();
        rapidroom_own_renames::apply(base);
        let mut moved = moved_photos(&images, roots, base);
        let residents = residents(base);
        let arrived = moved.values().map(|photo| photo.new.as_path()).collect();
        // Where it can't be looked for now, it is looked for again below.
        let left: Option<HashSet<PathBuf>> = edits_at(&arrived)
            .map(|edits| edits.into_iter().map(|edit| edit.place).collect())
            .ok();
        let is_taken = |(key, photo): (&String, &Moved)| {
            let before = residents.get(photo.new.as_path());
            before.is_some_and(|before| before != key)
                // Nor has the catalog to know the photo that has the old name now, or had the new one.
                || photo.old.is_file()
                || left.as_ref().is_none_or(|left| left.contains(&photo.new))
        };
        let is_taken = moved.par_iter().any(is_taken);
        if !is_taken {
            // `sync_photo` brings along what lies at a name that is free now, but not for a JPEG.
            moved.retain(|key, _| is_jpeg(key));
            let left = edits_at(&rapidroom_jpeg_half::places(&jpegs, base).collect());
            let is_edit = |edit: &Edit| {
                let sidecar = edit.sidecar();
                edit.copy.is_some() || !sidecar.is_some_and(|file| edit.has_only_camera_data(file))
            };
            if moved.is_empty() || left.is_ok_and(|edits| !edits.iter().any(is_edit)) {
                return Ok(Renumbered::default());
            }
        }
        let folders = moved.values().flat_map(|photo| [&photo.old, &photo.new]);
        let folders = folders.filter_map(|path| path.parent());
        let action = begin_in(&folders.map(Path::to_path_buf).collect())?;
        // Renamed in RapidRoom while this waited.
        if moved_photos::now() == start {
            break (moved, is_taken, action);
        }
    };
    let residents = residents(base);
    let places: HashSet<&Path> = moved
        .values()
        .flat_map(|photo| [photo.old.as_path(), photo.new.as_path()])
        // Where a JPEG was, its RAW can have gone without one.
        .chain(rapidroom_jpeg_half::places(&jpegs, base))
        .collect();
    // Without the photos that were there a moment ago, the drive is gone.
    let found_edits = edits_at(&places).and_then(|edits| {
        let is_there = moved.values().all(|photo| photo.new.is_file());
        is_there
            .then_some(edits)
            .ok_or(std::io::ErrorKind::NotFound.into())
    });
    let mut edits = match found_edits {
        Ok(edits) => edits,
        Err(e) => {
            log::warn!("The edits of renumbered photos could not be looked for: {e}");
            return Ok(Renumbered::later(moved));
        }
    };
    find_owners(&mut edits, base, &moved, &residents);
    decide(&mut edits, &moved, source);
    leave_to_copy(&mut edits, &moved);
    keep_living(&mut edits, base);

    let of_deleted: Vec<PathBuf> = edits
        .iter()
        .filter(|edit| edit.fate == Fate::Trashed)
        .flat_map(|edit| edit.files.clone())
        .collect();
    if !of_deleted.is_empty()
        && let Err(e) = trash(&of_deleted)
    {
        log::warn!("The edits of deleted photos could not go to the trash: {e}");
        // No trash there is for good. A drive that is gone, or a folder that is read-only, is not.
        let folders: HashSet<&Path> = of_deleted.iter().filter_map(|file| file.parent()).collect();
        let is_closed = |folder: &&Path| tempfile::tempfile_in(folder).is_err();
        if of_deleted.iter().any(|file| !file.exists()) || folders.iter().any(is_closed) {
            return Ok(Renumbered::later(moved));
        }
        for edit in edits.iter_mut().filter(|e| e.fate == Fate::Trashed) {
            edit.fate = Fate::Stays;
        }
    }
    keep_blocked(&mut edits);
    if let Err(e) = move_files(&edits, &journal) {
        log::warn!("The edits of renumbered photos can't be moved now: {e}");
        for edit in edits.iter_mut().filter(|edit| edit.moves()) {
            edit.fate = Fate::Stays;
        }
        announce(&edits);
        return Ok(Renumbered::later(moved));
    }
    announce(&edits);

    let mut found = Renumbered::default();
    let mut followed = HashSet::new();
    let arrived: HashMap<&Path, &String> = moved
        .iter()
        .map(|(key, photo)| (photo.new.as_path(), key))
        .collect();
    for edit in edits.iter().filter(|edit| !edit.is_blank) {
        if edit.moves() {
            followed.insert(edit.owner.clone());
        }
        if let Fate::Copied(new) = &edit.fate
            && !matches!(
                rapidroom_followed::is_blank(&get_primary_sidecar_path(new), new),
                Ok(true)
            )
        {
            found.unclear.extend(edit.owner.clone());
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
        let last = residents.get(edit.place.as_path());
        match arrived.get(edit.place.as_path()) {
            // Without a resident and a stamp, somebody moved it here together with the photo.
            Some(&key)
                if owner != Some(key) && (last.is_some() || owner.is_some() || edit.is_foreign) =>
            {
                found.unclear.insert(key.clone());
            }
            // Not to be brought along with the photo that was there last.
            None => {
                let is_its_own = |key: &&&str| owner.is_some_and(|owner| owner == **key);
                let moved = last.filter(|key| moved.contains_key(**key) && !is_its_own(key));
                found.unclear.extend(moved.map(|key| key.to_string()));
            }
            _ => {}
        }
    }
    // A new name alone is no change of places.
    found.followed = if is_taken { followed.len() } else { 0 };
    album_changes(&mut found, &edits, base, &moved, source, &residents);
    Ok(found)
}

#[cfg(not(test))]
pub(super) use crate::library::rapidroom_delete::system_trash as to_trash;

/// Photos in albums that have other names now, or are gone. `false` without a window.
#[cfg(not(test))]
pub(super) fn change_albums(
    renamed: Option<&HashMap<String, String>>,
    gone: Option<&HashSet<String>>,
) -> Result<bool, String> {
    let Some(app) = crate::catalog::app() else {
        return Ok(false);
    };
    albums::sync_album_path_changes_checked(app, renamed, gone, None).map(|()| true)
}

#[cfg(test)]
pub(super) use tests::{change_albums, to_trash};

#[cfg(test)]
#[path = "rapidroom_renumbered_tests.rs"]
mod tests;
