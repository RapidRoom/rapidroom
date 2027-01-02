//! Saves the capture times corrected in Lightroom and its stacks. Both are kept in the photo's
//! `.rrdata` beside the values that `merge_values` compares, each with a writer of its own.

use super::*;
use crate::library::capture_dates::{displayed_capture, folder_capture_shift, pair_photos_in};
use crate::library::photo_stacks::stack_unless_stacked;
use crate::library::rapidroom_folder_listing::FolderListing;
use std::collections::BTreeSet;
use std::sync::Arc;

/// Whether the photo takes over the time from the other app. `before` is the one it had at the last
/// import. A time set here stays, as does one that was removed here; so does a photo in a folder
/// whose clock was shifted here.
fn takes_time(
    theirs: Option<&str>,
    before: Option<&str>,
    ours: Option<&str>,
    shifted: bool,
    use_app_values: bool,
) -> bool {
    ours != theirs
        && (use_app_values && theirs.is_some()
            || before != theirs && ours == before && !(ours.is_none() && shifted))
}

/// The time of a photo without a date of its own here. Lightroom can also write a corrected time
/// into the file; then it is no correction here.
fn time_in_file(source: &Path) -> Option<String> {
    displayed_capture(source, None).map(|time| time.wall.format("%Y-%m-%dT%H:%M:%S").to_string())
}

fn saved_time(photo: &Path) -> Option<String> {
    sidecar::load_sidecar(&get_primary_sidecar_path(photo)).capture_time_override
}

/// The RAW+JPEG pairs. Each folder is listed once.
#[derive(Default)]
pub(super) struct Pairs {
    folders: Mutex<HashMap<PathBuf, Arc<FolderListing>>>,
    /// Photos with an entry of their own in the catalog.
    catalogued: HashSet<PathBuf>,
}

impl Pairs {
    pub(super) fn in_catalog(source: &ImportSource) -> Self {
        let roots = root_paths(source);
        let images = source.images.iter().filter(|i| i.master_key.is_none());
        let catalogued = images
            .filter_map(|image| Some(join_rel(roots.get(&image.root_key)?, &image.rel_path)))
            .collect();
        Self {
            catalogued,
            ..Self::default()
        }
    }

    /// The photo and the other half of its pair.
    fn of(&self, source: &Path) -> Vec<PathBuf> {
        let folder = source.parent().unwrap_or(Path::new("")).to_path_buf();
        let mut folders = self.folders.lock().unwrap_or_else(PoisonError::into_inner);
        let listing = folders
            .entry(folder)
            .or_insert_with_key(|folder| Arc::new(FolderListing::read(folder).unwrap_or_default()))
            .clone();
        drop(folders);
        pair_photos_in(source, &listing)
    }

    /// The rest of the pair, which the other app counts as a part of this photo. A file with an
    /// entry of its own follows that.
    fn others(&self, source: &Path) -> Vec<PathBuf> {
        let mut others = self.of(source);
        others.retain(|other| other != source && !self.catalogued.contains(other));
        others
    }
}

/// How the time of one file compares with that of the other app.
struct Compared {
    photo: PathBuf,
    /// The date it has here.
    saved: Option<String>,
    is_same: bool,
    takes: bool,
}

impl Ctx {
    fn is_shifted(&self, source: &Path) -> bool {
        folder_capture_shift(source, self.folder_shifts.as_ref()) != 0
    }

    /// Whether the two choices of the import window give the photo, or the rest of its pair, another
    /// time.
    pub(super) fn is_time_conflict(
        &self,
        work: &Work,
        source: &Path,
        ours: &ImageMetadata,
    ) -> bool {
        let base = work.base.map(|row| &row.value);
        let before = base.and_then(|base| base.values.time.as_deref());
        let unfinished = base.and_then(|base| base.unfinished_time.as_deref());
        let theirs = work.values.time.as_deref();
        let shifted = self.is_shifted(source);
        let differs = |saved: Option<&str>| {
            let takes = |use_app_values| takes_time(theirs, before, saved, shifted, use_app_values);
            // What an unfinished import left is no date of the user.
            (saved.is_none() || saved != unfinished) && takes(false) != takes(true)
        };
        let saved = ours.capture_time_override.as_deref();
        // As in compare_time, a previous Lightroom date in the file is no local change.
        let file_differs = || {
            let in_file = time_in_file(source);
            in_file.as_deref() != theirs && (before.is_none() || in_file.as_deref() != before)
        };
        differs(saved) && (saved.is_some() || file_differs())
            || theirs.is_some()
                && work.image.master_key.is_none()
                && self
                    .pairs
                    .others(source)
                    .iter()
                    .filter_map(|other| saved_time(other))
                    .any(|saved| differs(Some(&saved)))
    }

    fn compare_time(&self, item: &Done, photo: &Path, is_other: bool) -> Compared {
        let theirs = item.base.values.time.as_deref();
        let before = item.time_before.as_deref();
        let saved = saved_time(photo);
        let in_file = match saved.is_none() && theirs.is_some() {
            true => time_in_file(photo),
            false => None,
        };
        let ours = match &saved {
            // The user takes a date away from both halves. One that has none joined them later.
            None if is_other || before.is_some() && in_file.as_deref() == before => before,
            saved => saved.as_deref(),
        };
        let shifted = self.is_shifted(photo);
        let is_same = saved.as_deref() == theirs || saved.is_none() && in_file.as_deref() == theirs;
        // What an unfinished import left is no date of the user.
        let is_left = saved.is_some() && saved == item.base.unfinished_time;
        let takes = is_left || takes_time(theirs, before, ours, shifted, self.use_app_values);
        Compared {
            takes: takes && !is_same,
            photo: photo.to_path_buf(),
            is_same,
            saved,
        }
    }

    /// The files that the time of this photo has to be written to: the photo first, then the rest of
    /// its pair, which goes with it only where the photo has the other app's time. A file with a date
    /// of its own here keeps that.
    fn takers(&self, item: &Done, source: &Path, pairs: &Pairs) -> Vec<Compared> {
        let theirs = item.base.values.time.as_deref();
        // Nothing new, so there is nothing to read from the drive.
        if theirs == item.time_before.as_deref()
            && item.base.unfinished_time.is_none()
            && (theirs.is_none() || !self.use_app_values)
        {
            return Vec::new();
        }
        let photo = self.compare_time(item, source, false);
        let others = match photo.takes || photo.is_same {
            true => pairs.others(source),
            false => Vec::new(),
        };
        let others = others
            .iter()
            .map(|other| self.compare_time(item, other, true));
        std::iter::once(photo)
            .chain(others)
            .filter(|file| file.takes)
            .collect()
    }

    /// Whether anything was written, also when it ends with an error. Then the next import goes on.
    fn save_time(
        &self,
        item: &mut Done,
        source: &Path,
        pairs: &Pairs,
        report: &mut ApplyReport,
    ) -> (bool, Result<(), String>) {
        let time = item.base.values.time.clone();
        let mut is_written = false;
        let mut result = crate::library::file_ops::ensure_card_tree_writable(source);
        if let Err(reason) = &result {
            report.unsaved_times.push(UnsavedPhoto {
                path: source.to_string_lossy().into_owned(),
                reason: reason.clone(),
            });
        } else {
            for Compared { photo, saved, .. } in self.takers(item, source, pairs) {
                let sidecar = get_primary_sidecar_path(&photo);
                let expected = |now: Option<&str>| now == saved.as_deref();
                match sidecar::update_capture_time_override_if(&sidecar, time.clone(), expected) {
                    Ok(Some(_)) => {
                        report.times_saved += 1;
                        is_written = true;
                    }
                    // The user gave the photo a date just now.
                    Ok(None) if photo == source => break,
                    Ok(None) => {}
                    Err(e) => {
                        result = Err(format!("{}: {e}", photo.display()));
                        report.unsaved_times.push(UnsavedPhoto {
                            path: photo.to_string_lossy().into_owned(),
                            reason: e,
                        });
                        if photo == source {
                            break;
                        }
                        item.base.unfinished_time = time.clone();
                    }
                }
            }
        }
        match &result {
            Ok(()) => item.base.unfinished_time = None,
            // The next import tries it again.
            Err(_) => item.base.values.time = item.time_before.clone(),
        }
        (is_written, result)
    }
}

/// Of `done`, the originals: a virtual copy has the time and the stack of its photo.
fn is_original(item: &Done) -> bool {
    item.record == item.path.to_string_lossy()
}

pub(super) fn apply_times(ctx: &Ctx, done: &mut [Done], report: &mut ApplyReport) {
    // Also those that were renamed here since the catalog was made.
    let mut catalogued: HashSet<PathBuf> = ctx.pairs.catalogued.clone();
    let originals = done.iter().filter(|item| is_original(item));
    catalogued.extend(originals.map(|item| item.since.path_now(&item.record).into()));
    let pairs = Pairs {
        catalogued,
        ..Pairs::default()
    };
    // Reading can take a while for each photo, so that part runs side by side.
    let needed: Vec<bool> = done
        .par_iter()
        .map(|item| {
            let path = item.since.path_now(&item.record);
            is_original(item) && !ctx.takers(item, Path::new(&path), &pairs).is_empty()
        })
        .collect();
    // Listed again: a pair can have been renamed meanwhile.
    let pairs = Pairs {
        catalogued: pairs.catalogued,
        ..Pairs::default()
    };
    for (item, is_needed) in done.iter_mut().zip(needed) {
        if !is_needed {
            item.base.unfinished_time = None;
            continue;
        }
        let Some((source, _action)) = item.since.begin_write(&item.path) else {
            // Its drive is gone since. The next import tries it again.
            item.base.values.time = item.time_before.clone();
            continue;
        };
        let (is_written, result) = ctx.save_time(item, &source, &pairs, report);
        if is_written {
            report.updated += usize::from(item.updates == 0);
            report.updates += 1;
        }
        if let Err(e) = result {
            log::warn!("Could not save a capture time: {e}");
        }
    }
}

/// The stacks, and how the photos are at the end of this import. In this order: a stack is written to
/// the `.rrdata`, and a note from before says at the next import that the edit was changed since.
/// Photos whose edits wait for the next import can belong to a stack, so the stacks wait too.
pub(super) fn stack_and_note(
    source: &ImportSource,
    done: &[Done],
    known: &BTreeSet<String>,
    report: &mut ApplyReport,
    seen: impl Fn(&Done) -> Option<Seen> + Sync,
) -> (BTreeSet<String>, HashMap<String, Seen>) {
    let stacks = match report.cancelled || report.is_waiting {
        true => known.clone(),
        false => apply_stacks(source, done, known, report),
    };
    let seen = done
        .par_iter()
        .filter(|item| is_original(item))
        .filter_map(|item| Some((item.key.clone(), seen(item)?)))
        .collect();
    (stacks, seen)
}

/// Stacks the photos that Lightroom has in a stack. `known` are the stacks of earlier imports: they
/// belong to RapidRoom since. Returns them with the new ones.
fn apply_stacks(
    source: &ImportSource,
    done: &[Done],
    known: &BTreeSet<String>,
    report: &mut ApplyReport,
) -> BTreeSet<String> {
    let mut settled = known.clone();
    let paths: HashMap<&str, &Path> = done
        .iter()
        .filter(|item| is_original(item))
        .map(|item| (item.key.as_str(), item.path.as_path()))
        .collect();
    let imported: HashSet<&Path> = paths.values().copied().collect();
    let pairs = Pairs::default();
    let mut left_out = 0;
    for stack in source.stacks.iter().filter(|s| !known.contains(&s.key)) {
        let found: Vec<&Path> = stack
            .images
            .iter()
            .filter_map(|key| paths.get(key.as_str()).copied())
            .collect();
        let photos: Vec<&Path> = found
            .iter()
            .copied()
            .filter(|path| crate::decode::formats::is_supported_image_file(path))
            .collect();
        if photos.len() < 2 {
            // A video can't be in a stack here. That photos were not found is in the report already.
            left_out += usize::from(found.len() > 1);
            continue;
        }
        let mut members: Vec<PathBuf> = Vec::new();
        for &photo in &photos {
            members.push(photo.to_path_buf());
            // Lightroom has the JPEG of a pair as a part of the RAW.
            for other in pairs.of(photo) {
                // A RAW and its DNG have the same JPEG.
                if !imported.contains(other.as_path()) && !members.contains(&other) {
                    members.push(other);
                }
            }
        }
        match stack_unless_stacked(&members) {
            Ok(stacked) => {
                report.updates += usize::from(stacked);
                settled.insert(stack.key.clone());
            }
            Err(e) => {
                log::warn!("Could not import a stack with {}: {e}", photos[0].display());
                left_out += 1;
            }
        }
    }
    if left_out > 0 {
        report.not_transferred.insert("stacks".into(), left_out);
    }
    settled
}

#[cfg(test)]
#[path = "rapidroom_times_stacks_tests.rs"]
mod tests;
