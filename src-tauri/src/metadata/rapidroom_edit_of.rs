//! Which photo an edit belongs to (#1347). Another program can give photos new names and leave the
//! `.rrdata` where it is, so the one beside a photo can be that of another one. `exif_stamp` is the
//! photo it was saved for. Each time a save finds another photo there, `edit_of` keeps the old stamp.
//! Nothing but an import reads it: the edit beside a photo stays in use until then.

use crate::library::rapidroom_copy_numbers::COPY_NUMBER_KEY;
use crate::metadata::exif_cache::get_file_stamp;
use crate::metadata::sidecar::ImageMetadata;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;

pub(crate) const KEY: &str = "edit_of";

/// A photo whose file another program keeps changing must not fill its sidecar.
const MOST: usize = 8;

/// A stamp that no file has: the camera data is read again the next time.
const READ_AGAIN: (u128, u64) = (0, 0);

#[derive(Serialize, Deserialize, Clone, Debug)]
struct EditOf {
    /// Changed (nanoseconds) and size of the photo's file.
    photo: (u64, u64),
    /// The sidecar at that time. One that was changed since is a mixture of two photos.
    edit: String,
    /// When the other photo was noticed.
    at: i64,
}

#[derive(Debug, PartialEq)]
pub(crate) enum Owner {
    Photo((u64, u64)),
    Mixed,
    Unknown,
}

fn short((modified, size): (u128, u64)) -> (u64, u64) {
    (modified as u64, size)
}

pub(crate) fn stamp_of(photo: &Path) -> Option<(u64, u64)> {
    get_file_stamp(photo).map(short)
}

/// Oldest first.
fn kept(metadata: &ImageMetadata) -> Vec<EditOf> {
    let kept = metadata.extra.get(KEY).cloned().unwrap_or_default();
    serde_json::from_value(kept).unwrap_or_default()
}

/// Everything in the sidecar but the camera data and the number of a virtual copy, which an export
/// can store long after the edit.
fn edit_hash(metadata: &ImageMetadata) -> String {
    let mut value = serde_json::to_value(metadata).unwrap_or_default();
    if let Some(fields) = value.as_object_mut() {
        for key in ["exif", "exif_stamp", KEY, COPY_NUMBER_KEY] {
            fields.remove(key);
        }
    }
    blake3::hash(value.to_string().as_bytes()).to_hex()[..32].to_string()
}

/// What an import remembers of it, if there is anything.
pub(crate) fn edit_in(metadata: &ImageMetadata) -> Option<String> {
    let edit = edit_hash(metadata);
    (edit != edit_hash(&ImageMetadata::default())).then_some(edit)
}

/// For every writer of a sidecar, before it changes anything.
pub(crate) fn note(photo: &Path, metadata: &mut ImageMetadata) {
    if crate::integrations::immich::is_remote(photo) {
        return;
    }
    let Some(now) = get_file_stamp(photo) else {
        return;
    };
    let has_exif = metadata.exif.is_some();
    let mut kept = kept(metadata);
    if kept.is_empty() && metadata.exif_stamp == Some(now) {
        return;
    }
    let edit = edit_hash(metadata);
    let is_back = |kept: &EditOf| kept.photo == short(now) && kept.edit == edit;
    if let Some(at) = kept.iter().position(is_back) {
        kept.truncate(at);
        metadata.exif_stamp = Some(if has_exif { READ_AGAIN } else { now });
    } else {
        let stamp = match metadata.exif_stamp {
            // Camera data without a stamp can be that of the photo a picture was made from.
            None if has_exif => return,
            None => {
                metadata.exif_stamp = Some(now);
                return;
            }
            Some(stamp) if stamp == now || stamp == READ_AGAIN => return,
            Some(stamp) => short(stamp),
        };
        if kept.last().is_some_and(|last| last.photo == stamp) {
            return;
        }
        let at = crate::metadata::history::now_ms();
        kept.push(EditOf {
            photo: stamp,
            edit,
            at,
        });
        if kept.len() > MOST {
            kept.remove(0);
            // What was before it is not known any more.
            kept[0].edit.clear();
        }
        if !has_exif {
            metadata.exif_stamp = Some(now);
        }
    }
    metadata.extra.remove(KEY);
    if !kept.is_empty()
        && let Ok(kept) = serde_json::to_value(kept)
    {
        metadata.extra.insert(KEY.into(), kept);
    }
}

/// `note` for the writers that change single fields of the stored JSON.
pub(crate) fn note_document(photo: &Path, document: &mut Value) {
    let Ok(mut metadata) = serde_json::from_value::<ImageMetadata>(document.clone()) else {
        return;
    };
    let before = metadata.exif_stamp;
    note(photo, &mut metadata);
    let Some(fields) = document.as_object_mut() else {
        return;
    };
    match metadata.extra.remove(KEY) {
        Some(kept) => fields.insert(KEY.into(), kept),
        None => fields.remove(KEY),
    };
    if metadata.exif_stamp != before
        && let Ok(stamp) = serde_json::to_value(metadata.exif_stamp)
    {
        fields.insert("exif_stamp".into(), stamp);
    }
}

/// For the sidecar of a picture made from another one: it is not an edit of that one.
pub(crate) fn forget(fields: &mut serde_json::Map<String, Value>) -> bool {
    let has_exif = fields.get("exif").is_some_and(|exif| !exif.is_null());
    let is_stamped = !has_exif && fields.remove("exif_stamp").is_some();
    fields.remove(KEY).is_some() || is_stamped
}

/// The photo that the sidecar was made for. An import at `settled` has taken it for the photo it
/// lay beside, so what was noticed before says nothing any more.
pub(crate) fn owner(metadata: &ImageMetadata, settled: Option<i64>) -> Owner {
    let kept = kept(metadata);
    let is_open = |kept: &&EditOf| settled.is_none_or(|settled| kept.at > settled);
    match kept.iter().find(is_open) {
        Some(kept) if kept.edit == edit_hash(metadata) => Owner::Photo(kept.photo),
        Some(_) => Owner::Mixed,
        None => {
            let stamp = metadata.exif_stamp.filter(|stamp| *stamp != READ_AGAIN);
            // That of an earlier photo stays until the camera data is read again.
            let is_old = |stamp| kept.last().is_some_and(|last| last.photo == stamp);
            let stamp = stamp.map(short).filter(|stamp| !is_old(*stamp));
            stamp.map_or(Owner::Unknown, Owner::Photo)
        }
    }
}

#[cfg(test)]
#[path = "rapidroom_edit_of_tests.rs"]
mod tests;
