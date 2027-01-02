//! Saves the capture times corrected in Lightroom and its stacks. Both are kept in the photo's
//! `.rrdata` beside the values that `merge_values` compares, each with a writer of its own.

use super::*;
use crate::library::capture_dates::{displayed_capture, folder_capture_shift, pair_photos_in};
use crate::library::photo_stacks::stack_unless_stacked;
use crate::library::rapidroom_folder_listing::FolderListing;
use std::collections::BTreeSet;
use std::collections::hash_map::Entry;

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

impl Ctx {
    fn is_shifted(&self, source: &Path) -> bool {
        folder_capture_shift(source, self.folder_shifts.as_ref()) != 0
    }

    /// Whether the two choices of the import window give the photo another time.
    pub(super) fn is_time_conflict(
        &self,
        work: &Work,
        source: &Path,
        ours: &ImageMetadata,
    ) -> bool {
        let before = work.base.and_then(|row| row.value.values.time.as_deref());
        let takes = |use_app_values| {
            takes_time(
                work.values.time.as_deref(),
                before,
                ours.capture_time_override.as_deref(),
                self.is_shifted(source),
                use_app_values,
            )
        };
        takes(false) != takes(true)
            // The file has the time already, and then neither choice writes anything.
            && (ours.capture_time_override.is_some()
                || time_in_file(source).as_deref() != work.values.time.as_deref())
    }

    /// Whether the time of this photo has to be written.
    fn needs_time(&self, item: &Done, source: &Path) -> bool {
        let theirs = item.base.values.time.as_deref();
        let before = item.time_before.as_deref();
        // Nothing new, so there is nothing to read from the drive.
        if theirs == before && (theirs.is_none() || !self.use_app_values) {
            return false;
        }
        let sidecar = sidecar::load_sidecar(&get_primary_sidecar_path(source));
        let saved = sidecar.capture_time_override;
        let file = || time_in_file(source);
        let ours = match &saved {
            None if before.is_some() && file().as_deref() == before => before,
            saved => saved.as_deref(),
        };
        let shifted = self.is_shifted(source);
        takes_time(theirs, before, ours, shifted, self.use_app_values)
            && saved.as_deref() != theirs
            && (saved.is_some() || file().as_deref() != theirs)
    }
}

fn save_time(
    source: &Path,
    time: Option<&String>,
    folders: &mut HashMap<PathBuf, FolderListing>,
) -> Result<(), String> {
    crate::library::file_ops::ensure_card_tree_writable(source)?;
    for photo in with_pair(source, folders) {
        let sidecar = get_primary_sidecar_path(&photo);
        sidecar::update_capture_time_override(&sidecar, time.cloned())?;
    }
    Ok(())
}

/// The photo and the other half of its RAW+JPEG pair.
fn with_pair(source: &Path, folders: &mut HashMap<PathBuf, FolderListing>) -> Vec<PathBuf> {
    let folder = source.parent().unwrap_or(Path::new("")).to_path_buf();
    let listing = match folders.entry(folder) {
        Entry::Occupied(known) => known.into_mut(),
        Entry::Vacant(new) => {
            let listing = FolderListing::read(new.key()).unwrap_or_default();
            new.insert(listing)
        }
    };
    pair_photos_in(source, listing)
}

/// Of `done`, the originals: a virtual copy has the time and the stack of its photo.
fn is_original(item: &Done) -> bool {
    item.record == item.path.to_string_lossy()
}

pub(super) fn apply_times(ctx: &Ctx, done: &mut [Done], report: &mut ApplyReport) {
    // Reading can take a while for each photo, so that part runs side by side.
    let needed: Vec<bool> = done
        .par_iter()
        .map(|item| {
            is_original(item) && ctx.needs_time(item, Path::new(&item.since.path_now(&item.record)))
        })
        .collect();
    let mut folders = HashMap::new();
    for (item, _) in done.iter_mut().zip(needed).filter(|(_, needed)| *needed) {
        let Some((source, _action)) = item.since.begin_write(&item.path) else {
            // Its drive is gone since. The next import tries it again.
            item.base.values.time = item.time_before.clone();
            continue;
        };
        match save_time(&source, item.base.values.time.as_ref(), &mut folders) {
            Ok(()) => {
                report.updated += usize::from(item.updates == 0);
                report.updates += 1;
            }
            Err(e) => {
                log::warn!(
                    "Could not save the capture time of {}: {e}",
                    source.display()
                );
                // The next import tries it again.
                item.base.values.time = item.time_before.clone();
            }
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
    let mut folders = HashMap::new();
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
            for other in with_pair(photo, &mut folders) {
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
