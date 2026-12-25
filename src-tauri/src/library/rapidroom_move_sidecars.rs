//! The app stores camera data, ratings and labels in a photo's sidecars, also while the photo is
//! being moved (#922). Its writers wait while a move takes the source files away; what they wrote
//! before that goes along.

use super::*;
use crate::metadata::sidecar::{
    ImageMetadata, SidecarWriteGuard, get_primary_sidecar_path, load_sidecar_unlocked,
    lock_sidecars,
};
use std::collections::BTreeSet;

/// Keeps the app's own writers away from the sidecars of `members`, in both folders. A writer that
/// waited for the source finds the `.rrdata` gone and keeps the camera data in its cache.
pub(super) fn hold_writers(members: &[PlannedMove]) -> Option<SidecarWriteGuard> {
    if members.iter().all(|member| member.is_image) {
        return None;
    }
    let sidecar = |path: &PathBuf, is_image: bool| {
        if is_image {
            return Some(get_primary_sidecar_path(path));
        }
        let is_rrdata = path.extension().is_some_and(|ext| ext == "rrdata");
        is_rrdata.then(|| path.clone())
    };
    let sources: BTreeSet<_> = members
        .iter()
        .filter_map(|member| sidecar(&member.source, member.is_image))
        .collect();
    // The app writes to the copies too, as soon as it lists the photos in the target folder.
    let copies = members
        .iter()
        .filter_map(|member| sidecar(&member.dest, member.is_image));
    let both: BTreeSet<_> = sources.iter().cloned().chain(copies).collect();
    // Without the lock a write is still noticed before the file is removed.
    lock_sidecars(&Vec::from_iter(both))
        .or_else(|_| lock_sidecars(&Vec::from_iter(sources)))
        .map_err(|e| log::warn!("Moving without a sidecar lock: {e}"))
        .ok()
}

/// Compares a sidecar with its copy in the target folder. If it changed since it was copied, it is
/// copied once more, unless the copy changed too.
pub(super) fn settle(
    member: &PlannedMove,
    dest_dir: &Path,
) -> std::io::Result<(MoveFileStamp, MoveFileStamp)> {
    let changed = match verify_published_move(member) {
        Ok(stamps) => return Ok(stamps),
        Err(error) => error,
    };
    let source = move_file_stamp(&member.source)?;
    let dest = move_file_stamp(&member.dest)?;
    let is_as_published = |now: &MoveFileStamp| {
        let published = member.published.as_ref();
        // Not the change time: a hard link that goes away changes it too.
        published.is_some_and(|then| {
            (then.len, then.modified, then.identity) == (now.len, now.modified, now.identity)
        })
    };
    if is_as_published(&dest) {
        let mut copy = |from: &Path, to: &Path| fs::copy(from, to).map(|_| ());
        let temp = verified_copy(&member.source, &member.dest, &mut copy)?;
        if !move_file_stamp(&member.dest).is_ok_and(|now| is_as_published(&now)) {
            return Err(changed);
        }
        temp.persist(&member.dest).map_err(|e| e.error)?;
        sync_move_publication(std::slice::from_ref(member), dest_dir)
            .map_err(std::io::Error::other)?;
        return verify_published_move(member);
    }
    if got_camera_data(&member.source, &member.dest)
        && move_file_stamp(&member.source)? == source
        && move_file_stamp(&member.dest)? == dest
    {
        return Ok((source, dest));
    }
    Err(changed)
}

/// Whether `dest` is the same `.rrdata` with camera data stored in it: the app does that as soon as
/// it lists the photo in the target folder.
fn got_camera_data(source: &Path, dest: &Path) -> bool {
    let read = |path: &Path| {
        serde_json::from_slice::<ImageMetadata>(&fs::read(path).ok()?).ok()?;
        let mut metadata = load_sidecar_unlocked(path);
        metadata.exif_stamp = None;
        let exif = metadata.exif.take();
        Some((serde_json::to_value(metadata).ok()?, exif))
    };
    match (read(source), read(dest)) {
        (Some((source, _)), Some((dest, Some(_)))) => source == dest,
        _ => false,
    }
}

#[cfg(test)]
#[path = "rapidroom_move_sidecars_tests.rs"]
mod tests;
