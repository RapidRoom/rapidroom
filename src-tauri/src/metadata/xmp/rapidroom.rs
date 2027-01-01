use super::fields::Fields;
use crate::catalog::index;
use crate::library::file_ops;
use crate::library::sidecars::parse_virtual_path;
use crate::library::tagging::{COLOR_TAG_PREFIX, USER_TAG_PREFIX};
#[cfg(test)]
use crate::metadata::sidecar::get_primary_sidecar_path;
use crate::metadata::sidecar::{
    ImageFlag, ImageMetadata, Meta, apply_user_flag, apply_user_rating,
};
use crate::metadata::xmp_dom;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};
#[path = "rapidroom_culling.rs"]
pub(crate) mod culling;
#[path = "rapidroom_writer.rs"]
pub(crate) mod rapidroom_writer;
#[path = "../rapidroom_xmp.rs"]
mod rapidroom_xmp;
#[cfg(test)]
pub(crate) use rapidroom_xmp::TEST_POLICY;
use rapidroom_xmp::*;
pub(crate) use rapidroom_xmp::{DARKTABLE_TAG_PREFIX, darktable_labels, new_xmp_path};
pub(crate) use rapidroom_xmp::{
    SYNC_BASE_KEY, XmpCullingUpdate, XmpPolicy, import_xmp_subjects, load_sidecar_syncing_xmp,
    may_have_sidecars, sync_xmp_retaining_subjects,
};
pub use rapidroom_xmp::{is_xmp_sidecar_path, merge_xmp_metadata_fields};

pub fn extract_xmp_rating(content: &str) -> Option<i8> {
    xmp_dom::metadata(content).rating
}

const XMP_REJECTED_RATING: i8 = -1;

pub fn xmp_label(tags: &[String]) -> Option<String> {
    tags.iter()
        .rev()
        .find_map(|t| t.strip_prefix(COLOR_TAG_PREFIX))
        .map(|color| {
            let mut c = color.chars();
            match c.next() {
                None => String::new(),
                Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
            }
        })
}

pub fn extract_xmp_label(content: &str) -> Option<String> {
    packet_label(&xmp_dom::metadata(content))
}

#[cfg(test)]
pub fn extract_xmp_tags(content: &str) -> Vec<String> {
    xmp_dom::metadata(content).tags
}

/// What the names of all `.xmp` files of a photo begin with. `IMG.ARW` and `IMG.JPG` can have the same
/// one, so they share a lock.
pub(super) fn xmp_lock_name(source: &Path) -> String {
    let name = source.file_name().unwrap_or_default().to_string_lossy();
    name.split('.').next().unwrap_or_default().to_lowercase()
}

/// When RapidRoom gave photos their first `.xmp`, by folder and `xmp_lock_name`.
static CREATED: LazyLock<Mutex<HashMap<PathBuf, Instant>>> = LazyLock::new(Mutex::default);

pub(super) fn note_created(xmp: &Path) {
    let mut created = super::lock(&CREATED);
    if created.len() == created.capacity() {
        // An older listing is never used.
        created.retain(|_, at| at.elapsed() < super::LISTING_TTL);
    }
    let photo = super::listing_dir(xmp).join(xmp_lock_name(xmp));
    created.insert(photo, Instant::now());
}

/// `listing`, except that a new one, and one from before the photo got its `.xmp`, hold only the files
/// that can decide which `.xmp` belongs to `source`. Sorting out all files of a big folder again for
/// each photo of a batch took longer than writing them (#957).
pub(super) fn listing_for(
    source: &Path,
    dir: &Path,
    max_age: Duration,
) -> Option<Arc<super::Listing>> {
    let wanted = xmp_lock_name(source);
    if !max_age.is_zero() {
        let listing = super::listing(dir, max_age)?;
        let created = super::lock(&CREATED).get(&dir.join(&wanted)).copied();
        if created.is_none_or(|at| at < listing.scanned) {
            return Some(listing);
        }
    }
    let listing = super::scan(dir, |name| {
        let start = name.split('.').next().unwrap_or_default();
        start.eq_ignore_ascii_case(&wanted) || (!start.is_ascii() && start.to_lowercase() == wanted)
    })?;
    Some(Arc::new(listing))
}

/// The Adobe name (`IMG_0001.xmp`) or the darktable name (`IMG_0001.ARW.xmp`).
/// When both exist, the one modified last is the photo's sidecar; on equal
/// times the name chosen in Settings wins. The JPEG of a RAW+JPEG pair never
/// uses the Adobe name; see `pairs_with_raw`.
pub fn resolve_xmp_path(image_path: &Path) -> Option<PathBuf> {
    resolve_xmp_path_with(image_path, XmpPolicy::current())
}

pub fn sync_metadata_from_xmp(
    source_path: &Path,
    sidecar_path: &Path,
    metadata: &mut ImageMetadata,
) -> bool {
    sync_metadata_from_xmp_with(source_path, sidecar_path, metadata, XmpPolicy::current())
}

/// `metadata`, read from `sidecar`, with the values the library shows for the photo. Like a
/// listing, it may record the `.xmp` in the catalog, but it writes nothing next to the photo.
pub(crate) fn with_shown_values(
    source: &Path,
    sidecar: &Path,
    mut metadata: ImageMetadata,
) -> ImageMetadata {
    if index::get().is_some() {
        return super::shown(source, sidecar, false, metadata);
    }
    // Without the catalog nothing tells which side changed, so the `.xmp` only fills gaps.
    if let Some(recorded) = super::recorded_meta(source, sidecar) {
        super::seed(&mut metadata, &recorded);
    }
    metadata
}

/// What the catalog would record for an `.xmp`, for headless runs, which don't open the catalog.
pub(super) fn state_without_catalog(path: &Path) -> Option<index::XmpState> {
    if index::get().is_some() {
        return None;
    }
    let content = xmp_dom::read(path).ok()?;
    let doc = super::rdf::parse(&content)?;
    Some(index::XmpState {
        hash: String::new(),
        size: 0,
        mtime: 0,
        base: super::fields::read(&doc, &Fields::default(), &[]).to_json(),
    })
}

/// What the `.xmp` of a photo says right now, also before a listing has read it. `listing_age`: how
/// old the listing that finds the `.xmp` may be.
pub(crate) fn meta_in_xmp(source: &Path, listing_age: Duration) -> Meta {
    let mut meta = Meta::default();
    let targets = super::updates_xmp()
        .then(|| super::targets(source, listing_age))
        .flatten();
    for path in targets.iter().flat_map(|targets| &targets.existing) {
        if let Ok(content) = xmp_dom::read(path)
            && let Some(doc) = super::rdf::parse(&content)
        {
            super::fields::read(&doc, &Fields::default(), &[]).apply(&mut meta);
        }
    }
    meta
}

/// The coordinates in an XMP packet.
pub(crate) fn gps_in(packet: &str) -> Option<crate::metadata::sidecar::Gps> {
    if !packet.contains("GPSLatitude") {
        return None;
    }
    let doc = super::rdf::parse(packet.trim_end_matches('\0'))?;
    super::fields::read(&doc, &Fields::default(), &[]).gps?
}

pub fn sync_metadata_to_xmp(
    source_path: &Path,
    sidecar_path: &Path,
    metadata: &ImageMetadata,
    create_if_missing: bool,
) -> bool {
    sync_xmp_retaining_subjects(
        source_path,
        sidecar_path,
        metadata,
        create_if_missing,
        XmpCullingUpdate::All,
        |_| true,
    )
}

#[cfg(all(test, unix))]
mod folder_xmp_scan_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::time::Duration;

    fn age(folder: &Path) {
        let past = SystemTime::now() - Duration::from_secs(60);
        fs::File::open(folder).unwrap().set_modified(past).unwrap();
    }

    fn readable(folder: &Path, yes: bool) {
        let mode = if yes { 0o755 } else { 0o311 };
        fs::set_permissions(folder, fs::Permissions::from_mode(mode)).unwrap();
    }

    /// A folder load used to list the whole folder for every photo without an
    /// `.xmp`. Here the folder stops being listable after the first lookup, as a
    /// stand-in for a slow share; stat and the direct checks still work.
    #[test]
    fn one_folder_scan_serves_every_photo_until_the_folder_changes() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("shoot");
        fs::create_dir(&folder).unwrap();
        for name in ["a.ARW", "b.ARW", "c.ARW", "d.ARW", "b.Xmp", "d.ARW.xMp"] {
            fs::write(folder.join(name), b"x").unwrap();
        }
        age(&folder);
        let photo = |name: &str| folder.join(name);

        assert_eq!(resolve_xmp_path(&photo("a.ARW")), None);
        readable(&folder, false);
        if fs::read_dir(&folder).is_ok() {
            readable(&folder, true);
            return; // running as root: permissions cannot stop the listing
        }
        assert_eq!(resolve_xmp_path(&photo("b.ARW")), Some(photo("b.Xmp")));
        assert_eq!(resolve_xmp_path(&photo("c.ARW")), None);
        assert_eq!(resolve_xmp_path(&photo("d.ARW")), Some(photo("d.ARW.xMp")));

        // Exact-case sidecars are still checked live, so one that appears
        // while the scan is cached wins at once.
        fs::write(folder.join("b.xmp"), b"x").unwrap();
        assert_eq!(resolve_xmp_path(&photo("b.ARW")), Some(photo("b.xmp")));
        fs::write(folder.join("c.XMP"), b"x").unwrap();
        assert_eq!(resolve_xmp_path(&photo("c.ARW")), Some(photo("c.XMP")));

        // A new mixed-case sidecar changes the folder's mtime: scanned again.
        readable(&folder, true);
        fs::write(folder.join("a.xMP"), b"x").unwrap();
        age(&folder);
        assert_eq!(resolve_xmp_path(&photo("a.ARW")), Some(photo("a.xMP")));
        fs::remove_file(folder.join("a.xMP")).unwrap();
        assert_eq!(resolve_xmp_path(&photo("a.ARW")), None);
    }

    /// A folder that changed moments ago may change again within the same
    /// timestamp tick, so its scan is not reused.
    #[test]
    fn a_folder_that_just_changed_is_scanned_every_time() {
        let dir = tempfile::tempdir().unwrap();
        let photo = dir.path().join("d.ARW");
        fs::write(&photo, b"x").unwrap();
        assert_eq!(resolve_xmp_path(&photo), None);
        let modified = fs::metadata(dir.path()).unwrap().modified().unwrap();
        fs::write(dir.path().join("d.Xmp"), b"x").unwrap();
        fs::File::open(dir.path())
            .unwrap()
            .set_modified(modified)
            .unwrap();
        assert_eq!(resolve_xmp_path(&photo), Some(dir.path().join("d.Xmp")));
    }
}

#[cfg(test)]
#[path = "../rapidroom_xmp_xmp_safety_tests.rs"]
mod xmp_safety_tests;

/// Lightroom/darktable interop (#647): real files on disk through the same
/// read and write paths as listing, the editor and tag edits.
#[cfg(test)]
#[path = "../rapidroom_xmp_interop_tests.rs"]
mod interop_tests;
