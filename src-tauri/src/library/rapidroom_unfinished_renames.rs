//! Renames that were interrupted and can't be taken back as a whole (#1252). Their record leaves the
//! way of the next rename and goes to `unfinished_renames`, where it is worked off photo by photo:
//! again at each start, and before each rename in one of its folders.
//!
//! Only files under a temporary name of ours are ever moved, only when the photo is the recorded one,
//! and only to a free name. What can't be decided stays where it is, and so does its record.

use super::*;
use crate::library::batch_rename::{PathChange, RenameOutcome};
use crate::library::rapidroom_file_ops::rename_undo::{PhotoKey, key_of, photos_of_files, without};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::SystemTime;

const FOLDER: &str = "unfinished_renames";

/// What a record has on top once it was set aside.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Rest {
    /// When the rename stopped. Albums that were changed later can have new names already.
    since: SystemTime,
    /// Files that have their new names, unlike what albums and undo say.
    pending: Vec<RenameFinalization>,
    /// Its steps are those that were left by an earlier look. Somebody can have moved those files.
    seen: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Reason {
    /// The folder is not there, or another one is in its place.
    FolderMissing,
    /// Files keep their temporary names.
    FilesLeft,
    /// Albums can still have the old names.
    Albums,
    /// `folder` is the record, which can't be read.
    Unreadable,
}

/// For the person: what to look at, and where.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
pub struct Notice {
    pub reason: Reason,
    pub folder: PathBuf,
    /// The hidden photos there, as `temporary name = name`.
    pub files: Vec<String>,
}

/// The names of some photos are enough for a message.
const NAMED: usize = 4;

/// Said in this session. What still waits is said again after the next start: the window may have been
/// closed before it showed the message, or an export without a window was there first.
static TOLD: LazyLock<Mutex<HashSet<(PathBuf, Notice)>>> = LazyLock::new(Mutex::default);

/// `record` keeps its name in the folder of records, so that each of its notices is said once.
fn tell(notices: &mut Vec<Notice>, record: &Path, notice: Notice) {
    let mut told = TOLD.lock().unwrap_or_else(PoisonError::into_inner);
    if told.insert((record.to_path_buf(), notice.clone())) {
        notices.push(notice);
    }
}

fn notice_about(intent: &RenameIntent, reason: Reason, folder: &Path) -> Notice {
    let is_hidden = |step: &&PlannedStep| {
        parent(&step.temp) == folder && matches!(occupied(&step.temp), Ok(true))
    };
    let name = |path: &Path| path.file_name().unwrap_or_default().display().to_string();
    let mut hidden: Vec<&PlannedStep> = match reason {
        Reason::FilesLeft => intent.steps.iter().filter(is_hidden).collect(),
        _ => Vec::new(),
    };
    // Photos first. Without one, its edit files are what is left.
    hidden.sort_by_key(|step| is_edit_file(&step.from));
    let is_photo_left = hidden.iter().any(|step| !is_edit_file(&step.from));
    hidden.retain(|step| !is_photo_left || !is_edit_file(&step.from));
    Notice {
        reason,
        folder: folder.to_path_buf(),
        files: hidden
            .iter()
            .take(NAMED)
            .map(|step| format!("{} = {}", name(&step.temp), name(&step.from)))
            .collect(),
    }
}

/// For a record that could not be worked on, because the disk is full for example.
fn notice_of(record: &Path) -> Option<Notice> {
    let Ok(intent) = read_intent(record) else {
        return Some(Notice {
            reason: Reason::Unreadable,
            folder: record.to_path_buf(),
            files: Vec::new(),
        });
    };
    let intent = intent?;
    if intent.phase == IntentPhase::Finalizing {
        let folder = folders_of(&intent).into_iter().min()?;
        return Some(notice_about(&intent, Reason::Albums, &folder));
    }
    let hidden = |step: &&PlannedStep| matches!(occupied(&step.temp), Ok(true));
    let step = intent.steps.iter().find(hidden)?;
    Some(notice_about(&intent, Reason::FilesLeft, parent(&step.temp)))
}

/// The way for the next rename is not free, and the last one may have left photos hidden.
pub(crate) fn blocked(intent_path: &Path) -> Vec<Notice> {
    let mut notices = Vec::new();
    if let Some(notice) = notice_of(intent_path) {
        tell(&mut notices, intent_path, notice);
    }
    notices
}

/// What has to know the new names.
pub(crate) trait References {
    /// For what this session keeps in memory. These files got their names just now.
    fn moved(&mut self, outcome: &RenameOutcome);
    /// Albums and the undo record, after a rename that stopped at `since`. False when some old names
    /// stay, because they can mean other photos by now.
    fn follow(&mut self, record: &RenameFinalization, since: SystemTime) -> Result<bool, String>;
}

#[derive(Debug, Default)]
pub(crate) struct Recovered {
    pub restored: usize,
    pub notices: Vec<Notice>,
}

fn folder_of_records(intent_path: &Path) -> PathBuf {
    intent_path.with_file_name(FOLDER)
}

/// Oldest first: a photo can have been renamed twice.
fn records(intent_path: &Path) -> Vec<PathBuf> {
    let entries = fs::read_dir(folder_of_records(intent_path));
    let mut records: Vec<PathBuf> = entries
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "json")
        })
        .collect();
    records.sort();
    records
}

/// Makes way for the next rename. The record keeps its time.
pub(super) fn set_aside(intent_path: &Path) -> Result<PathBuf, String> {
    let folder = folder_of_records(intent_path);
    let now = SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let name = format!(
        "{:015}-{}.json",
        now.unwrap_or_default().as_millis(),
        uuid::Uuid::new_v4().simple()
    );
    let record = folder.join(name);
    fs::create_dir_all(&folder)
        .and_then(|()| fs::rename(intent_path, &record))
        .and_then(|()| sync_directory(&folder))
        .map_err(|e| format!("Could not set the record of a rename aside: {e}"))?;
    Ok(record)
}

/// Keeps the record, but doesn't look at it again.
fn close(record: &Path, extension: &str) {
    if let Err(error) = fs::rename(record, record.with_extension(extension)) {
        log::warn!("Could not close {}: {error}", record.display());
    }
}

fn folders_of(intent: &RenameIntent) -> HashSet<PathBuf> {
    let steps = intent.steps.iter();
    let from_steps = steps.flat_map(|step| [&step.from, &step.to]);
    let pending = intent.unfinished.iter().flat_map(|rest| &rest.pending);
    let files = pending.flat_map(|record| &record.outcome.files);
    from_steps
        .map(|path| parent(path).to_path_buf())
        .chain(files.map(|file| parent(Path::new(&file.to)).to_path_buf()))
        .collect()
}

/// The folders of each record that waits.
pub(crate) fn waiting_folders(intent_path: &Path) -> Vec<HashSet<PathBuf>> {
    let records = records(intent_path).into_iter();
    let intents = records.filter_map(|record| read_intent(&record).ok().flatten());
    intents.map(|intent| folders_of(&intent)).collect()
}

/// Files of an interrupted rename that still have temporary names are to get these names back.
pub(super) fn refuse_waiting_names(intent_path: &Path, moves: &[&FileMove]) -> Result<(), String> {
    let wanted = || moves.iter().flat_map(|step| [&step.from, &step.to]);
    let folders: HashSet<&Path> = wanted().map(|path| parent(path)).collect();
    let folded = |path: &Path| path.to_string_lossy().to_lowercase();
    for record in records(intent_path) {
        let Ok(Some(intent)) = read_intent(&record) else {
            continue;
        };
        let waiting: HashSet<String> = intent
            .steps
            .iter()
            .filter(|step| folders.contains(parent(&step.from)))
            .filter(|step| !matches!(occupied(&step.temp), Ok(false)))
            .flat_map(|step| [folded(&step.from), folded(&step.to)])
            .collect();
        if let Some(path) = wanted().find(|path| waiting.contains(&folded(path))) {
            return Err(format!(
                "{} belongs to an earlier rename that was interrupted. Look for hidden files that start with .rrrename in {} first.",
                path.display(),
                parent(path).display()
            ));
        }
    }
    Ok(())
}

/// Works off what earlier renames left: the last one, and those set aside whose folders are `wanted`.
/// An error only when the way for the next rename is not free.
pub(crate) fn recover(
    intent_path: &Path,
    wanted: impl Fn(&HashSet<PathBuf>) -> bool,
    references: &mut impl References,
) -> Result<Recovered, String> {
    let mut result = Recovered::default();
    let mut last = None;
    match read_intent(intent_path) {
        Ok(None) => {}
        Ok(Some(intent)) if intent.phase == IntentPhase::Finalizing => {
            last = Some(set_aside(intent_path)?);
        }
        Ok(Some(intent)) => match recover_intent(intent_path, &mut DiskRenamer, intent) {
            Ok(restored) => result.restored = restored,
            Err(error) => {
                log::warn!("An interrupted rename can't be taken back as a whole: {error}");
                last = Some(set_aside(intent_path)?);
            }
        },
        Err(error) => {
            log::error!("{error}");
            last = Some(set_aside(intent_path)?);
        }
    }

    for path in records(intent_path) {
        let intent = match read_intent(&path) {
            Ok(Some(intent)) if check_steps(&intent).is_ok() => intent,
            Ok(None) => continue,
            _ => {
                // An error of the disk can pass. Then the record is as good as before.
                let is_damaged = fs::read(&path).is_ok();
                if is_damaged {
                    close(&path, "unreadable");
                }
                let notice = Notice {
                    reason: Reason::Unreadable,
                    folder: path.with_extension(if is_damaged { "unreadable" } else { "json" }),
                    files: Vec::new(),
                };
                tell(&mut result.notices, &path, notice);
                continue;
            }
        };
        if last.as_ref() != Some(&path) && !wanted(&folders_of(&intent)) {
            continue;
        }
        match settle(&path, intent, references, &mut result) {
            Ok(true) => {}
            // The albums need the renames in their order.
            Ok(false) => break,
            Err(error) => {
                log::error!("An interrupted rename still waits: {error}");
                if let Some(notice) = notice_of(&path) {
                    tell(&mut result.notices, &path, notice);
                }
            }
        }
    }
    Ok(result)
}

/// Does what is left of one record. False when albums could not be written.
fn settle(
    path: &Path,
    mut intent: RenameIntent,
    references: &mut impl References,
    result: &mut Recovered,
) -> Result<bool, String> {
    let mut rest = match intent.unfinished.take() {
        Some(rest) => rest,
        None => Rest {
            since: fs::metadata(path)
                .and_then(|meta| meta.modified())
                .map_err(|e| e.to_string())?,
            pending: Vec::new(),
            seen: false,
        },
    };
    let is_first_look = !rest.seen;
    let folder = folders_of(&intent).into_iter().min().unwrap_or_default();
    let Recovered { restored, notices } = result;
    let mut is_sure = true;

    if intent.phase == IntentPhase::Finalizing {
        // Every file had its final name, whatever happened to it since.
        is_sure = intent.finalization.is_some() || !is_first_look;
        rest.pending.extend(intent.finalization.take());
        intent.steps.clear();
    } else if !intent.steps.is_empty() {
        let moved = move_files(path, &mut intent, &rest)?;
        is_sure = moved.is_sure;
        *restored += moved.restored;
        for (reason, folder) in &moved.left {
            log::error!(
                "Files of an interrupted rename in {} stay as they are ({reason:?}). The record is {}",
                folder.display(),
                path.display()
            );
            tell(notices, path, notice_about(&intent, *reason, folder));
        }
        if !moved.published.files.is_empty() {
            let undo = intent.finalization.as_ref().is_some_and(|f| f.undo);
            let mut record = RenameFinalization::new(moved.published, undo);
            if let Some(finalization) = &intent.finalization {
                record.renamed_at.clone_from(&finalization.renamed_at);
            }
            rest.pending.push(record);
        }
        rest.seen = true;
        store(path, &intent, &rest)?;
        references.moved(&moved.now);
    }

    while let Some(record) = rest.pending.first() {
        let followed = references.follow(record, rest.since);
        if !matches!(followed, Ok(true)) {
            tell(
                notices,
                path,
                notice_about(&intent, Reason::Albums, &folder),
            );
        }
        if let Err(error) = followed {
            log::error!("Albums don't have the names of a rename yet: {error}");
            rest.seen = true;
            store(path, &intent, &rest)?;
            return Ok(false);
        }
        rest.pending.remove(0);
        if !rest.pending.is_empty() || !intent.steps.is_empty() {
            store(path, &intent, &rest)?;
        }
    }
    if intent.steps.is_empty() {
        if is_sure {
            finish_intent(path)?;
        } else {
            close(path, "closed");
        }
    }
    Ok(true)
}

fn store(path: &Path, intent: &RenameIntent, rest: &Rest) -> Result<(), String> {
    let intent = RenameIntent {
        unfinished: Some(rest.clone()),
        ..intent.clone()
    };
    write_intent(path, &intent)
}

struct Moved {
    /// The photos that have their new names.
    published: RenameOutcome,
    /// Those of them that got them just now.
    now: RenameOutcome,
    restored: usize,
    left: BTreeSet<(Reason, PathBuf)>,
    /// False when somebody moved files by hand, so that nobody knows what became of them.
    is_sure: bool,
}

/// A photo with the files beside it, as indexes of their steps.
type Photos = BTreeMap<PhotoKey, Vec<usize>>;

fn photos_of(intent: &RenameIntent) -> (Photos, RenameOutcome) {
    let change = |step: &PlannedStep| PathChange {
        from: step.from.to_string_lossy().into_owned(),
        to: step.to.to_string_lossy().into_owned(),
    };
    let outcome = match &intent.finalization {
        Some(record) => record.outcome.clone(),
        None => RenameOutcome {
            files: intent.steps.iter().map(change).collect(),
            images: intent
                .steps
                .iter()
                .filter(|step| !is_edit_file(&step.from))
                .map(change)
                .collect(),
        },
    };
    let keys: HashMap<PathBuf, PhotoKey> = outcome
        .files
        .iter()
        .zip(photos_of_files(&outcome))
        .filter_map(|(file, key)| Some((PathBuf::from(&file.from), key?)))
        .collect();
    let mut photos = Photos::new();
    for (index, step) in intent.steps.iter().enumerate() {
        let key = keys.get(&step.from).cloned();
        let key = key.unwrap_or_else(|| key_of(&step.from.to_string_lossy()));
        photos.entry(key).or_default().push(index);
    }
    (photos, outcome)
}

fn move_files(path: &Path, intent: &mut RenameIntent, rest: &Rest) -> Result<Moved, String> {
    let seen = rest.seen;
    let (photos, outcome) = photos_of(intent);
    let folders = folders_there(intent);
    let mut left: BTreeMap<PhotoKey, (Reason, PathBuf)> = BTreeMap::new();
    let (mut published, mut now) = (HashSet::new(), HashSet::new());
    let mut taken = Vec::new();
    let mut restored = 0;
    let mut is_sure = true;
    let is_committing = intent.phase == IntentPhase::Committing;

    for (key, steps) in &photos {
        let steps: Vec<&PlannedStep> = steps.iter().map(|&index| &intent.steps[index]).collect();
        let places = steps
            .iter()
            .flat_map(|step| [parent(&step.from), parent(&step.to)]);
        if let Some(missing) = places.into_iter().find(|folder| !folders.contains(*folder)) {
            left.insert(key.clone(), (Reason::FolderMissing, missing.to_path_buf()));
            continue;
        }
        let goes_on = is_committing && !steps.iter().any(|step| step.back);
        let mut stay = |step: &PlannedStep| {
            let folder = parent(&step.temp).to_path_buf();
            left.insert(key.clone(), (Reason::FilesLeft, folder));
        };
        let Ok(hidden) = hidden_of(&steps) else {
            stay(steps[0]);
            continue;
        };
        let photo_at = |step: &PlannedStep| {
            let place = if hidden.iter().any(|other| std::ptr::eq(*other, step)) {
                &step.temp
            } else if goes_on {
                &step.to
            } else {
                &step.from
            };
            !is_edit_file(&step.from) && require_identity(place, step.stamp.as_ref()).is_ok()
        };
        let is_photo_there = steps.iter().any(|step| photo_at(step));
        if hidden.is_empty() {
            // All names were staged before the first one got its new name, and they only go on from
            // there. That counts no longer once somebody had the time to move a file by hand.
            let has_old_name = |step: &PlannedStep| {
                !is_edit_file(&step.from)
                    && require_identity(&step.from, step.stamp.as_ref()).is_ok()
            };
            let is_old = !is_photo_there && steps.iter().any(|step| has_old_name(step));
            if goes_on && !is_old && (!seen || is_photo_there) {
                published.insert(key.clone());
            } else if !is_photo_there && !is_old {
                is_sure &= !seen;
            }
            continue;
        }
        let is_known = |step: &&PlannedStep| {
            require_identity(&step.temp, step.stamp.as_ref()).is_ok()
                || (is_photo_there && is_edit_file(&step.from))
        };
        if !hidden.iter().all(is_known) {
            stay(hidden[0]);
            continue;
        }
        let target = |step: &PlannedStep| {
            if goes_on {
                step.to.clone()
            } else {
                step.from.clone()
            }
        };
        if !hidden.iter().all(|step| is_free(&target(step))) {
            if goes_on && hidden.len() == steps.len() {
                taken.push(key.clone());
            }
            stay(hidden[0]);
            continue;
        }
        if hidden.iter().all(|step| rename(&step.temp, &target(step))) {
            if goes_on {
                published.insert(key.clone());
                now.insert(key.clone());
            } else {
                restored += hidden.len();
            }
        } else {
            stay(hidden[0]);
        }
    }

    // Another file has a new name. The photo takes its old one again, if that is free.
    for key in taken {
        let steps = &photos[&key];
        let is_back_free = steps.iter().all(|&i| is_free(&intent.steps[i].from));
        if !is_back_free {
            continue;
        }
        // First the note: without it, a file that is gone from its temporary name has its new one.
        steps.iter().for_each(|&i| intent.steps[i].back = true);
        store(path, intent, rest)?;
        let mut steps = steps.iter().map(|&i| &intent.steps[i]);
        if steps.all(|step| rename(&step.temp, &step.from)) {
            restored += photos[&key].len();
            left.remove(&key);
        }
    }

    for folder in &folders {
        sync_directory(folder).map_err(|e| format!("Could not sync {}: {e}", folder.display()))?;
    }
    let only = |keep: &dyn Fn(&PhotoKey) -> bool| {
        let others = photos.keys().filter(|key| !keep(key)).cloned();
        without(&outcome, &others.collect())
    };
    let moved = Moved {
        published: only(&|key| published.contains(key)),
        now: only(&|key| now.contains(key)),
        restored,
        left: left.values().cloned().collect(),
        is_sure,
    };
    let waiting = only(&|key| left.contains_key(key));
    if let Some(record) = &mut intent.finalization {
        record.outcome = waiting;
    }
    let kept: HashSet<usize> = left.keys().flat_map(|key| &photos[key]).copied().collect();
    let mut index = 0;
    intent.steps.retain(|_| {
        index += 1;
        kept.contains(&(index - 1))
    });
    Ok(moved)
}

fn hidden_of<'a>(steps: &[&'a PlannedStep]) -> Result<Vec<&'a PlannedStep>, String> {
    let mut hidden = Vec::new();
    for step in steps {
        if occupied(&step.temp)? {
            hidden.push(*step);
        }
    }
    Ok(hidden)
}

fn is_free(path: &Path) -> bool {
    matches!(occupied(path), Ok(false))
}

fn rename(from: &Path, to: &Path) -> bool {
    let renamed = DiskRenamer.rename(from, to);
    if let Err(error) = &renamed {
        log::error!("{} can't become {}: {error}", from.display(), to.display());
    }
    renamed.is_ok()
}

/// The folders that are those of the record. An unplugged drive can leave an empty one behind, and
/// another drive can be in its place: there, no file that is missing says anything.
fn folders_there(intent: &RenameIntent) -> HashSet<PathBuf> {
    let has_file_in = |folder: &Path| {
        intent.steps.iter().any(|step| {
            let is_photo_at = |place: &Path| {
                parent(place) == folder
                    && !is_edit_file(&step.from)
                    && require_identity(place, step.stamp.as_ref()).is_ok()
            };
            (parent(&step.temp) == folder && matches!(occupied(&step.temp), Ok(true)))
                || is_photo_at(&step.from)
                || is_photo_at(&step.to)
        })
    };
    let is_there = |folder: &Path, then: &DirectoryStamp| {
        require_directory(folder, then).is_ok()
            && (directory_stamp(folder)
                .is_ok_and(|now| is_same_entry(&now.canonical, &now.identity, &then.identity))
                || has_file_in(folder))
    };
    intent
        .directories
        .iter()
        .filter(|(folder, then)| is_there(folder, then))
        .map(|(folder, _)| folder.clone())
        .collect()
}

#[cfg(test)]
#[path = "rapidroom_unfinished_renames_tests.rs"]
mod tests;
