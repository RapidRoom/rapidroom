//! Photos that the other app has moved or renamed since the last import. It doesn't know their
//! `.rrdata`, so that stays at the old place, and the albums still name the old place too.

use super::*;
use crate::library::rapidroom_copy_numbers::COPY_NUMBER_KEY;
use crate::library::rapidroom_history::history_path;
use crate::library::sidecars::is_virtual_copy_id;
use std::io;

/// A sidecar with nothing but camera data: the app makes one when it first lists a photo.
pub(super) fn is_blank(sidecar: &Path, photo: &Path) -> io::Result<bool> {
    let mut found = sidecar::try_load(sidecar)?;
    found.exif = None;
    found.exif_stamp = None;
    found.extra.remove(COPY_NUMBER_KEY);
    found.extra.remove(crate::metadata::rapidroom_edit_of::KEY);
    found.version = ImageMetadata::default().version;
    if has_only_defaults(&found.adjustments, photo) {
        found.adjustments = Value::Null;
    }
    let json = |metadata: &ImageMetadata| serde_json::to_value(metadata).map_err(io::Error::other);
    Ok(!history_path(sidecar).try_exists()? && json(&found)? == json(&ImageMetadata::default())?)
}

/// Moves what RapidRoom stored beside the photo's old place. The photo's own `.rrdata` comes last:
/// until it is there, the next import does this again.
fn bring_sidecars(old: &Path, photo: &Path) -> io::Result<()> {
    let primary = get_primary_sidecar_path(old);
    let (Some(folder), Some(name), Some(new_name)) =
        (old.parent(), old.file_name(), photo.file_name())
    else {
        return Ok(());
    };
    if !matches!(old.try_exists(), Ok(false)) || !folder.is_dir() {
        return Ok(());
    }
    let (name, new_name) = (name.to_string_lossy(), new_name.to_string_lossy());
    let mut moves = Vec::new();
    for entry in std::fs::read_dir(folder)? {
        let from = entry?.path();
        let file = from.file_name().unwrap_or_default().to_string_lossy();
        let Some(rest) = file.strip_prefix(&*name) else {
            continue;
        };
        let copy = rest
            .strip_suffix(".rrdata")
            .or_else(|| rest.strip_suffix(".rrhistory"));
        // `.rrexif`: the camera data of a denoised or merged picture, which has none in the file.
        let is_ours = rest == ".rrexif"
            || copy.is_some_and(|copy| {
                copy.is_empty() || copy.strip_prefix('.').is_some_and(is_virtual_copy_id)
            });
        let to = photo.with_file_name(format!("{new_name}{rest}"));
        if is_ours && from != primary && !to.try_exists()? {
            moves.push((from, to));
        }
    }
    if primary.is_file() {
        moves.push((primary, get_primary_sidecar_path(photo)));
    }
    for (from, to) in &moves {
        write_file_atomic(to, &std::fs::read(from)?)?;
    }
    for (from, to) in &moves {
        if let Err(e) = std::fs::remove_file(from) {
            log::warn!("{} stays at its old place: {e}", from.display());
        }
        if to.extension().is_some_and(|ext| ext == "rrdata") {
            sidecar::notify_written(photo, to, &sidecar::try_load(to)?);
        }
    }
    Ok(())
}

/// What the last import noted, or `None` when the photo's new place has nothing of it. Compared
/// with that note it would look as if the user had taken it all away here, and Lightroom would be
/// told to do the same.
pub(super) fn base_here<'a>(
    base: Option<&'a Row<PhotoBase>>,
    record: &str,
    sidecar: &Path,
    photo: &Path,
) -> io::Result<Option<&'a Row<PhotoBase>>> {
    let Some(known) = base.filter(|row| row.entity != record) else {
        return Ok(base);
    };
    if is_blank(sidecar, photo)? {
        if Path::new(record) == photo {
            bring_sidecars(&parse_virtual_path(&known.entity).0, photo)?;
        }
        if is_blank(sidecar, photo)? {
            return Ok(None);
        }
    }
    Ok(base)
}

/// The photos that have left the place the last import noted, for the albums: old path to new one.
pub(super) fn moved(
    base: &HashMap<String, Row<PhotoBase>>,
    done: &[Done],
    jpegs: &[rapidroom_jpeg_half::Jpeg],
) -> HashMap<String, String> {
    let originals = done.iter().filter(|i| Path::new(&i.record) == i.path);
    let jpegs = jpegs.iter().map(|jpeg| (&jpeg.key, &jpeg.path));
    originals
        .map(|item| (&item.key, &item.path))
        .chain(jpegs)
        .filter_map(|(key, path)| {
            let old = &base.get(key)?.entity;
            let has_left =
                Path::new(old) != path && matches!(Path::new(old).try_exists(), Ok(false));
            has_left.then(|| (old.clone(), path.to_string_lossy().into_owned()))
        })
        .collect()
}

impl Ctx {
    /// The name of a virtual copy that may be there already: from the last import, or from the
    /// Albums menu's import of the same catalog, which names copies in another way.
    pub(super) fn copy_tag_at(
        &self,
        key: &str,
        photo: &Path,
        base: Option<&Row<PhotoBase>>,
    ) -> String {
        if let Some((_, tag)) = base.and_then(|row| row.entity.rsplit_once("?vc=")) {
            return tag.to_string();
        }
        let is_there = |tag: &str| {
            let copy = virtual_path(&photo.to_string_lossy(), tag);
            parse_virtual_path(&copy).1.is_file()
        };
        let own = self.copy_tag(key);
        let other = || self.develop.as_ref()?.copy_id(key);
        if is_there(&own) {
            return own;
        }
        other().filter(|tag| is_there(tag)).unwrap_or(own)
    }
}

#[cfg(test)]
#[path = "rapidroom_followed_tests.rs"]
mod tests;
