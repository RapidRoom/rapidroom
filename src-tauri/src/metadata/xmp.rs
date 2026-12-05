use crate::library::file_ops;
use crate::library::sidecars::parse_virtual_path;
use crate::library::tagging::{COLOR_TAG_PREFIX, USER_TAG_PREFIX};
use crate::metadata::sidecar::{
    ImageFlag, ImageMetadata, apply_user_flag, apply_user_rating, get_primary_sidecar_path,
};
use crate::metadata::xmp_dom;
use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

pub fn extract_xmp_rating(content: &str) -> Option<i8> {
    xmp_dom::metadata(content).rating
}

const XMP_REJECTED_RATING: i8 = -1;

pub fn xmp_rating(metadata: &ImageMetadata) -> String {
    if metadata.flag == Some(ImageFlag::Reject) {
        XMP_REJECTED_RATING.to_string()
    } else {
        metadata.rating.to_string()
    }
}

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

pub fn xmp_subject_bag<S: AsRef<str>>(items: &[S]) -> String {
    let mut bag = String::from("<dc:subject>\n    <rdf:Bag>\n");
    for item in items {
        bag.push_str(&format!("     <rdf:li>{}</rdf:li>\n", item.as_ref()));
    }
    bag.push_str("    </rdf:Bag>\n   </dc:subject>");
    bag
}

pub fn extract_xmp_label(content: &str) -> Option<String> {
    xmp_dom::metadata(content).label
}

pub fn extract_xmp_tags(content: &str) -> Vec<String> {
    xmp_dom::metadata(content).tags
}

pub fn is_xmp_sidecar_path(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("xmp"))
}

pub fn resolve_xmp_path(image_path: &Path) -> Option<PathBuf> {
    let xmp_path = image_path.with_extension("xmp");
    let xmp_path_upper = image_path.with_extension("XMP");
    if xmp_path.exists() {
        Some(xmp_path)
    } else if xmp_path_upper.exists() {
        Some(xmp_path_upper)
    } else {
        mixed_case_xmp(image_path.parent()?, image_path.file_stem()?)
    }
}

/// The first `.Xmp`-style sidecar for each stem, in directory order.
fn scan_folder_xmps(folder: &Path) -> Option<HashMap<OsString, PathBuf>> {
    let mut by_stem = HashMap::new();
    for path in fs::read_dir(folder)
        .ok()?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
    {
        if is_xmp_sidecar_path(&path)
            && let Some(stem) = path.file_stem()
        {
            by_stem.entry(stem.to_os_string()).or_insert(path);
        }
    }
    Some(by_stem)
}

struct FolderXmps {
    modified: SystemTime,
    by_stem: HashMap<OsString, PathBuf>,
}

const CACHED_XMP_FOLDERS: usize = 64;
/// A scan made this soon after the folder last changed may have missed a
/// change in the same timestamp tick (2 s on FAT cards), so it is not kept.
const SETTLED_FOLDER_AGE: Duration = Duration::from_secs(3);

static FOLDER_XMPS: LazyLock<Mutex<HashMap<PathBuf, FolderXmps>>> = LazyLock::new(Default::default);

/// Mixed-case sidecars need a folder scan. A folder load asks once or twice
/// per photo without an `.xmp`, and on a network share each scan of a big
/// folder takes over a second, so a folder's scan is reused until the folder
/// changes. Adding, removing or renaming a sidecar changes the folder's mtime.
fn mixed_case_xmp(folder: &Path, stem: &OsStr) -> Option<PathBuf> {
    let Some(modified) = fs::metadata(folder).and_then(|m| m.modified()).ok() else {
        return scan_folder_xmps(folder)?.remove(stem);
    };
    let cache = || FOLDER_XMPS.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(folder_xmps) = cache().get(folder).filter(|f| f.modified == modified) {
        return folder_xmps.by_stem.get(stem).cloned();
    }
    let by_stem = scan_folder_xmps(folder)?;
    let found = by_stem.get(stem).cloned();
    let settled = SystemTime::now()
        .duration_since(modified)
        .is_ok_and(|age| age >= SETTLED_FOLDER_AGE);
    let mut cache = cache();
    if settled {
        if cache.len() >= CACHED_XMP_FOLDERS {
            cache.clear();
        }
        cache.insert(folder.to_path_buf(), FolderXmps { modified, by_stem });
    } else {
        cache.remove(folder);
    }
    found
}

struct SubjectKeywords {
    values: Vec<String>,
    unmarked: bool,
}

impl SubjectKeywords {
    fn read(content: &str) -> Self {
        let parsed = xmp_dom::metadata(content);
        let legacy_toolkit = matches!(parsed.toolkit.as_deref(), Some("RapidRAW" | "RapidRoom"));
        let mut values = parsed.tags;
        if legacy_toolkit && !parsed.literal_subjects {
            for keyword in &mut values {
                if let Some(plain) = keyword.strip_prefix(USER_TAG_PREFIX) {
                    *keyword = plain.to_owned();
                }
            }
        }

        Self {
            values,
            unmarked: !parsed.literal_subjects && !legacy_toolkit,
        }
    }

    // An unmarked subject and an exact RRDATA tag may be an old pair, or
    // two independent keywords. Coalesce exact matches in RRDATA while
    // leaving the XMP spelling intact until the ambiguity is resolved.
    fn is_ambiguous_alias(&self, keyword: &str, tags: &[String]) -> bool {
        self.unmarked
            && keyword.strip_prefix(USER_TAG_PREFIX).is_some_and(|plain| {
                let literal_tag = format!("{USER_TAG_PREFIX}{keyword}");
                (plain.starts_with(USER_TAG_PREFIX)
                    || !self.values.iter().any(|value| value == plain))
                    && tags.iter().any(|tag| tag == keyword)
                    && (!tags.contains(&literal_tag) || self.values.contains(&literal_tag))
            })
    }
}

fn merge_subject_keywords(tags: &mut Vec<String>, keywords: &SubjectKeywords) {
    let aliases: std::collections::HashSet<_> = keywords
        .values
        .iter()
        .filter(|keyword| keywords.is_ambiguous_alias(keyword, tags))
        .map(String::as_str)
        .collect();
    for keyword in &keywords.values {
        if aliases.contains(keyword.as_str()) {
            continue;
        }
        let user_tag = format!("{USER_TAG_PREFIX}{keyword}");
        // Older releases imported keywords as bare tags. Promote those matches
        // so they remain visible and survive AI cleanup.
        if !keyword.starts_with(COLOR_TAG_PREFIX)
            && !keyword.starts_with(USER_TAG_PREFIX)
            && let Some(index) = tags.iter().position(|tag| tag == keyword)
        {
            if tags.contains(&user_tag) {
                tags.remove(index);
            } else {
                tags[index] = user_tag;
            }
        } else if !tags.contains(&user_tag) {
            tags.push(user_tag);
        }
    }
}

pub(crate) fn import_xmp_subjects(source_path: &Path, sidecar_path: &Path, tags: &mut Vec<String>) {
    if !is_virtual_copy_sidecar(source_path, sidecar_path)
        && let Some(path) = resolve_xmp_path(source_path)
        && let Ok(content) = xmp_dom::read(&path)
    {
        merge_subject_keywords(tags, &SubjectKeywords::read(&content));
    }
}

pub fn merge_xmp_metadata_fields(content: &str, metadata: &mut ImageMetadata) {
    let xmp_rating = extract_xmp_rating(content);
    if xmp_rating == Some(XMP_REJECTED_RATING) {
        apply_user_flag(metadata, Some(ImageFlag::Reject));
    }
    if let Some(rating) = xmp_rating.and_then(|r| u8::try_from(r).ok()) {
        apply_user_rating(metadata, rating);
    }

    let xmp_label = extract_xmp_label(content);
    let xmp_tags = SubjectKeywords::read(content);
    if xmp_label.is_none() && xmp_tags.values.is_empty() {
        return;
    }

    let mut current_tags = metadata.tags.clone().unwrap_or_default();
    merge_subject_keywords(&mut current_tags, &xmp_tags);

    if let Some(label) = xmp_label {
        let label_tag = format!("{}{}", COLOR_TAG_PREFIX, label.to_lowercase());
        if !current_tags.contains(&label_tag) {
            current_tags.retain(|tag| !tag.starts_with(COLOR_TAG_PREFIX));
            current_tags.push(label_tag);
        }
    }

    if !current_tags.is_empty() {
        metadata.tags = Some(current_tags);
    }
}

/// A virtual copy shares the original's .xmp, so the .xmp's xmp:Rating="-1"
/// belongs to the original image only.
fn is_virtual_copy_sidecar(source_path: &Path, sidecar_path: &Path) -> bool {
    parse_virtual_path(&source_path.to_string_lossy()).1 != sidecar_path
}

pub fn sync_metadata_from_xmp(
    source_path: &Path,
    sidecar_path: &Path,
    metadata: &mut ImageMetadata,
) -> bool {
    if is_virtual_copy_sidecar(source_path, sidecar_path) {
        return false;
    }

    let actual_xmp = resolve_xmp_path(source_path);

    let mut changed = false;

    if let Some(xmp_file) = actual_xmp
        && let Ok(content) = xmp_dom::read(&xmp_file)
    {
        let xmp_rating = extract_xmp_rating(&content);

        if xmp_rating == Some(XMP_REJECTED_RATING)
            && metadata.flag.is_none()
            && !metadata.flag_is_explicit
            && !is_virtual_copy_sidecar(source_path, sidecar_path)
        {
            metadata.flag = Some(ImageFlag::Reject);
            changed = true;
        }

        if metadata.rating == 0
            && !metadata.rating_is_explicit
            && let Some(rating) = xmp_rating.and_then(|r| u8::try_from(r).ok())
            && rating != 0
        {
            metadata.rating = rating;
            changed = true;
        }

        let xmp_label = extract_xmp_label(&content);
        let xmp_tags = SubjectKeywords::read(&content);

        let mut current_tags = metadata.tags.clone().unwrap_or_default();
        merge_subject_keywords(&mut current_tags, &xmp_tags);

        if let Some(label) = xmp_label {
            let label_tag = format!("{}{}", COLOR_TAG_PREFIX, label.to_lowercase());
            if !current_tags.contains(&label_tag) {
                current_tags.retain(|t| !t.starts_with(COLOR_TAG_PREFIX));
                current_tags.push(label_tag);
            }
        }

        if current_tags != metadata.tags.as_deref().unwrap_or_default() {
            metadata.tags = Some(current_tags);
            changed = true;
        }
    }
    changed
}

pub(crate) fn load_sidecar_syncing_xmp(source: &Path, sidecar: &Path) -> ImageMetadata {
    use crate::metadata::sidecar::{
        load_sidecar_unlocked, lock_sidecar, metadata_bytes_preserving_owned,
    };

    let guard = file_ops::ensure_card_writable(sidecar)
        .ok()
        .and_then(|()| lock_sidecar(sidecar).ok());
    let mut metadata = load_sidecar_unlocked(sidecar);
    if sync_metadata_from_xmp(source, sidecar, &mut metadata)
        && guard.is_some()
        && let Ok(bytes) = metadata_bytes_preserving_owned(sidecar, &metadata)
    {
        let _ = file_ops::write_file_atomic_unmerged(sidecar, &bytes);
    }
    metadata
}

fn backup_malformed_xmp(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    // Never replace an earlier backup, including one from another process.
    for index in 0..100 {
        let mut name = path.as_os_str().to_os_string();
        name.push(if index == 0 {
            ".bak".into()
        } else {
            format!(".bak.{index}")
        });
        let backup = PathBuf::from(name);
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&backup) {
            Ok(mut file) => {
                if let Err(error) = file.write_all(bytes).and_then(|()| file.sync_all()) {
                    let _ = fs::remove_file(&backup);
                    return Err(error.to_string());
                }
                #[cfg(unix)]
                fs::File::open(
                    path.parent()
                        .filter(|p| !p.as_os_str().is_empty())
                        .unwrap_or(Path::new(".")),
                )
                .and_then(|parent| parent.sync_all())
                .map_err(|e| e.to_string())?;
                return Ok(());
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.to_string()),
        }
    }
    Err("No free XMP backup name".into())
}

static XMP_LOCK: Mutex<()> = Mutex::new(());

pub fn sync_metadata_to_xmp(
    source_path: &Path,
    sidecar_path: &Path,
    metadata: &ImageMetadata,
    create_if_missing: bool,
) {
    sync_xmp_retaining_subjects(
        source_path,
        sidecar_path,
        metadata,
        create_if_missing,
        XmpCullingUpdate::All,
        |_| true,
    );
}

#[derive(Clone, Copy)]
pub(crate) enum XmpCullingUpdate {
    All,
    Label,
    Preserve,
}

/// The predicate receives the internal user tag for each existing XMP keyword.
/// Only an explicit keyword edit should remove a subject from the file.
pub(crate) fn sync_xmp_retaining_subjects(
    source_path: &Path,
    sidecar_path: &Path,
    metadata: &ImageMetadata,
    create_if_missing: bool,
    culling: XmpCullingUpdate,
    retain_subject: impl Fn(&str) -> bool,
) {
    if sidecar_path != get_primary_sidecar_path(source_path)
        || file_ops::ensure_card_writable(source_path).is_err()
    {
        return;
    }

    let _xmp = XMP_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let existing = resolve_xmp_path(source_path);
    if existing.is_none() && !create_if_missing {
        return;
    }
    let path = existing
        .clone()
        .unwrap_or_else(|| source_path.with_extension("xmp"));
    if file_ops::ensure_card_writable(&path).is_err() {
        return;
    }
    let bytes = if existing.is_some() {
        match xmp_dom::read_bytes(&path) {
            Ok(bytes) => bytes,
            Err(error) => {
                log::error!("XMP write refused: {}", error);
                return;
            }
        }
    } else {
        xmp_dom::SKELETON.as_bytes().to_vec()
    };
    let parsed = std::str::from_utf8(&bytes).map_err(|e| xmp_dom::Error::Malformed(e.to_string()));
    let validation = parsed.and_then(|content| xmp_dom::validate(content).map(|()| content));
    let content = match validation {
        Ok(content) => content,
        Err(xmp_dom::Error::Unsafe(reason)) => {
            log::error!("XMP write refused: {}", reason);
            return;
        }
        Err(error) => {
            if existing.is_some()
                && let Err(backup_error) = backup_malformed_xmp(&path, &bytes)
            {
                log::error!("XMP repair refused: backup failed: {}", backup_error);
                return;
            }
            log::warn!("{}; original backed up before repair", error);
            xmp_dom::SKELETON
        }
    };
    let rejected = if is_virtual_copy_sidecar(source_path, sidecar_path) {
        extract_xmp_rating(content) == Some(XMP_REJECTED_RATING)
    } else {
        metadata.flag == Some(ImageFlag::Reject)
    };
    let rating = if rejected {
        i16::from(XMP_REJECTED_RATING)
    } else {
        i16::from(metadata.rating)
    };
    // Use the current persisted tags, since another edit may have committed
    // since this caller took its metadata snapshot.
    #[derive(serde::Deserialize)]
    struct SavedTags {
        tags: Option<Vec<String>>,
    }
    let saved = fs::read(sidecar_path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<SavedTags>(&bytes).ok());
    let saved_tags = saved.as_ref().map_or(&metadata.tags, |saved| &saved.tags);
    let saved_tags = saved_tags.as_deref().unwrap_or_default();
    let mut label = None;
    let mut tags = Vec::new();
    let subjects = SubjectKeywords::read(content);
    let mut kept_aliases = std::collections::HashSet::new();
    for keyword in &subjects.values {
        // In an unmarked packet, a `user:`-prefixed subject may be the old
        // spelling of the ordinary tag it names, so removing that tag drops it.
        let removed_alias =
            subjects.unmarked && keyword.starts_with(USER_TAG_PREFIX) && !retain_subject(keyword);
        if retain_subject(&format!("{USER_TAG_PREFIX}{keyword}"))
            && !removed_alias
            && !tags.contains(keyword)
        {
            if subjects.is_ambiguous_alias(keyword, saved_tags) {
                kept_aliases.insert(keyword.as_str());
            }
            tags.push(keyword.clone());
        }
    }
    for tag in saved_tags {
        if let Some(color) = tag.strip_prefix(COLOR_TAG_PREFIX) {
            let mut chars = color.chars();
            label = Some(chars.next().map_or_else(String::new, |c| {
                c.to_uppercase().collect::<String>() + chars.as_str()
            }));
        } else if let Some(keyword) = tag.strip_prefix(USER_TAG_PREFIX)
            && !kept_aliases.contains(tag.as_str())
            && !tags.iter().any(|tag| tag == keyword)
        {
            tags.push(keyword.to_owned());
        }
    }
    let (rating, label) = match culling {
        XmpCullingUpdate::All => (Some(rating), Some(label.as_deref())),
        XmpCullingUpdate::Label => (None, Some(label.as_deref())),
        XmpCullingUpdate::Preserve => (None, None),
    };
    let update =
        xmp_dom::update_sidecar_keywords(content, rating, label, &tags, kept_aliases.is_empty());
    match update {
        Ok(updated) => {
            if updated.as_bytes() != bytes
                && let Err(error) = file_ops::write_file_atomic(&path, updated.as_bytes())
            {
                log::error!("Failed to write XMP: {}", error);
            }
        }
        Err(error) => log::error!("XMP write refused: {}", error),
    }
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
        for name in ["a.ARW", "b.ARW", "c.ARW", "b.Xmp"] {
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
mod xmp_safety_tests {
    use super::*;
    use crate::library::file_ops::card_mode_test_support::{CardMode, folders, snapshot};

    fn write_metadata(path: &Path) {
        let metadata = ImageMetadata {
            rating: 3,
            tags: Some(vec![
                "user:family & <friends>".into(),
                format!("{COLOR_TAG_PREFIX}red"),
            ]),
            ..Default::default()
        };
        sync_metadata_to_xmp(path, &path.with_extension("arw.rrdata"), &metadata, true);
    }

    #[test]
    fn external_literal_and_plain_subjects_keep_separate_identities() {
        let _card = CardMode::off();
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("sample.arw");
        let sidecar = get_primary_sidecar_path(&raw);
        let xmp = raw.with_extension("xmp");
        fs::write(
            &xmp,
            xmp_dom::update(
                xmp_dom::SKELETON,
                0,
                None,
                &["Paris".into(), "user:beach".into(), "beach".into()],
            )
            .unwrap(),
        )
        .unwrap();

        let mut metadata = ImageMetadata {
            tags: Some(vec!["Paris".into(), "ai-only".into()]),
            ..Default::default()
        };
        assert!(sync_metadata_from_xmp(&raw, &sidecar, &mut metadata));
        assert_eq!(
            metadata.tags.as_deref().unwrap(),
            ["user:Paris", "ai-only", "user:user:beach", "user:beach"]
        );
        assert!(!sync_metadata_from_xmp(&raw, &sidecar, &mut metadata));
        let mut imported = ImageMetadata::default();
        merge_xmp_metadata_fields(&xmp_dom::read(&xmp).unwrap(), &mut imported);
        assert_eq!(
            imported.tags.as_deref().unwrap(),
            ["user:Paris", "user:user:beach", "user:beach"]
        );

        sync_metadata_to_xmp(&raw, &sidecar, &metadata, true);
        assert_eq!(
            extract_xmp_tags(&xmp_dom::read(&xmp).unwrap()),
            ["Paris", "user:beach", "beach"]
        );
    }

    #[test]
    fn lightroom_packet_with_a_240_pair_keeps_one_keyword_through_every_path() {
        let _card = CardMode::off();
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("sample.arw");
        let sidecar = get_primary_sidecar_path(&raw);
        let xmp = raw.with_extension("xmp");
        fs::write(&xmp, xmp_dom::ADOBE_USER_BEACH_PACKET).unwrap();

        let mut metadata = ImageMetadata {
            tags: Some(vec!["user:beach".into()]),
            ..Default::default()
        };
        assert!(!sync_metadata_from_xmp(&raw, &sidecar, &mut metadata));
        assert_eq!(metadata.tags.as_deref().unwrap(), ["user:beach"]);
        let mut imported = ImageMetadata {
            tags: Some(vec!["user:beach".into()]),
            ..Default::default()
        };
        merge_xmp_metadata_fields(xmp_dom::ADOBE_USER_BEACH_PACKET, &mut imported);
        assert_eq!(imported.tags.as_deref().unwrap(), ["user:beach"]);

        sync_metadata_to_xmp(&raw, &sidecar, &metadata, true);
        assert_eq!(
            extract_xmp_tags(&xmp_dom::read(&xmp).unwrap()),
            ["user:beach"]
        );
    }

    #[test]
    fn backs_up_malformed_bytes_before_repair_without_replacing_old_backup() {
        let _card = CardMode::off();
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("sample.arw");
        let xmp = raw.with_extension("xmp");
        let broken = b"<rdf:Description xmp:Rating='2'><broken>";
        fs::write(&xmp, broken).unwrap();
        fs::write(dir.path().join("sample.xmp.bak"), "previous").unwrap();
        write_metadata(&raw);
        assert_eq!(
            fs::read(dir.path().join("sample.xmp.bak.1")).unwrap(),
            broken
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("sample.xmp.bak")).unwrap(),
            "previous"
        );
        let content = xmp_dom::read(&xmp).unwrap();
        assert_eq!(extract_xmp_rating(&content), Some(3));
        assert!(extract_xmp_tags(&content).contains(&"family & <friends>".into()));
    }

    #[test]
    fn unsafe_sidecars_are_never_overwritten_or_backed_up() {
        let _card = CardMode::off();
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("sample.arw");
        let xmp = raw.with_extension("xmp");
        for unsafe_xmp in [
            "<!DOCTYPE",
            "<!DOCTYPE a><a/>",
            &format!("{}{}", "<a>".repeat(65), "</a>".repeat(65)),
        ] {
            fs::write(&xmp, unsafe_xmp).unwrap();
            write_metadata(&raw);
            assert_eq!(fs::read_to_string(&xmp).unwrap(), unsafe_xmp);
            assert!(!dir.path().join("sample.xmp.bak").exists());
        }
        fs::File::create(&xmp)
            .unwrap()
            .set_len(xmp_dom::MAX_BYTES as u64 + 1)
            .unwrap();
        write_metadata(&raw);
        assert_eq!(
            fs::metadata(&xmp).unwrap().len(),
            xmp_dom::MAX_BYTES as u64 + 1
        );
        assert!(!dir.path().join("sample.xmp.bak").exists());
    }

    #[test]
    fn failed_backup_keeps_malformed_original() {
        let _card = CardMode::off();
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("sample.arw");
        let xmp = raw.with_extension("xmp");
        fs::write(&xmp, "<broken>").unwrap();
        for index in 0..100 {
            fs::write(
                dir.path().join(if index == 0 {
                    "sample.xmp.bak".into()
                } else {
                    format!("sample.xmp.bak.{index}")
                }),
                "existing backup",
            )
            .unwrap();
        }
        write_metadata(&raw);
        assert_eq!(fs::read_to_string(&xmp).unwrap(), "<broken>");
    }

    fn rated(rating: u8) -> ImageMetadata {
        ImageMetadata {
            rating,
            ..Default::default()
        }
    }

    #[test]
    fn xmp_write_back_refuses_the_card() {
        let f = folders();
        {
            let _mode = CardMode::on(&f.card);
            let before = snapshot(&f.card);
            sync_metadata_to_xmp(
                &f.dcim.join("IMG_0001.jpg"),
                &f.dcim.join("IMG_0001.jpg.rrdata"),
                &rated(5),
                true,
            );
            assert_eq!(snapshot(&f.card), before);
        }
        let _mode = CardMode::off();
        sync_metadata_to_xmp(
            &f.library.join("IMG_0001.jpg"),
            &f.library.join("IMG_0001.jpg.rrdata"),
            &rated(5),
            true,
        );
        let xmp = fs::read_to_string(f.library.join("IMG_0001.xmp")).unwrap();
        assert!(xmp.contains("xmp:Rating=\"5\""));
    }

    #[test]
    fn creating_a_missing_xmp_refuses_the_card() {
        let f = folders();
        fs::remove_file(f.dcim.join("IMG_0001.xmp")).unwrap();
        fs::remove_file(f.library.join("IMG_0001.xmp")).unwrap();
        {
            let _mode = CardMode::on(&f.card);
            let before = snapshot(&f.card);
            sync_metadata_to_xmp(
                &f.dcim.join("IMG_0001.jpg"),
                &f.dcim.join("IMG_0001.jpg.rrdata"),
                &rated(4),
                true,
            );
            assert_eq!(snapshot(&f.card), before);
        }
        let _mode = CardMode::off();
        sync_metadata_to_xmp(
            &f.library.join("IMG_0001.jpg"),
            &f.library.join("IMG_0001.jpg.rrdata"),
            &rated(4),
            true,
        );
        assert_eq!(
            extract_xmp_rating(&fs::read_to_string(f.library.join("IMG_0001.xmp")).unwrap()),
            Some(4)
        );
    }
}
