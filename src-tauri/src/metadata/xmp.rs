use crate::library::file_ops;
use crate::library::sidecars::parse_virtual_path;
use crate::library::tagging::{COLOR_TAG_PREFIX, USER_TAG_PREFIX};
use crate::metadata::sidecar::{
    ImageFlag, ImageMetadata, apply_user_flag, apply_user_rating, get_primary_sidecar_path,
};
use crate::metadata::xmp_dom;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

/// How XMP sidecars are named and how edits on both sides are merged.
#[derive(Clone, Copy, Default, Debug)]
pub(crate) struct XmpPolicy {
    /// New sidecars are named `IMG_0001.ARW.xmp` (darktable) instead of `IMG_0001.xmp` (Adobe).
    pub darktable_names: bool,
    /// Take the side that changed since the last sync; see `xmp_wins`.
    pub newest_wins: bool,
}

#[cfg(test)]
thread_local! {
    pub(crate) static TEST_POLICY: std::cell::Cell<Option<XmpPolicy>> =
        const { std::cell::Cell::new(None) };
}

impl XmpPolicy {
    pub(crate) fn current() -> Self {
        #[cfg(test)]
        if let Some(policy) = TEST_POLICY.with(std::cell::Cell::get) {
            return policy;
        }
        crate::app::settings::cached_xmp_policy()
    }
}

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

/// darktable's colour label numbers (`darktable:colorlabels`), mapped to
/// RapidRoom's five labels as RapidReady does (on370/rapidready@013c5bfc).
const DARKTABLE_LABELS: [&str; 5] = ["Red", "Yellow", "Green", "Blue", "Purple"];

/// darktable allows several labels; RapidRoom shows the first in darktable's order.
fn darktable_label(labels: &[u8]) -> Option<String> {
    labels
        .iter()
        .copied()
        .filter(|&label| usize::from(label) < DARKTABLE_LABELS.len())
        .min()
        .map(|label| DARKTABLE_LABELS[usize::from(label)].to_string())
}

fn is_darktable_packet(parsed: &xmp_dom::Metadata) -> bool {
    parsed.darktable || parsed.color_labels.is_some()
}

/// darktable keeps its labels in `darktable:colorlabels` and may leave a stale
/// `xmp:Label` behind, so a darktable packet's label comes from its own list.
fn packet_label(parsed: &xmp_dom::Metadata) -> Option<String> {
    if is_darktable_packet(parsed) {
        parsed.color_labels.as_deref().and_then(darktable_label)
    } else {
        parsed.label.clone().filter(|label| !label.is_empty())
    }
}

pub fn extract_xmp_label(content: &str) -> Option<String> {
    packet_label(&xmp_dom::metadata(content))
}

pub fn extract_xmp_tags(content: &str) -> Vec<String> {
    xmp_dom::metadata(content).tags
}

pub fn is_xmp_sidecar_path(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("xmp"))
}

fn named_xmp(parent: &Path, base: &OsStr) -> Option<PathBuf> {
    ["xmp", "XMP"].into_iter().find_map(|extension| {
        let mut name = base.to_os_string();
        name.push(".");
        name.push(extension);
        let candidate = parent.join(name);
        candidate.exists().then_some(candidate)
    })
}

fn modified(path: &Path) -> Option<std::time::SystemTime> {
    fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// The Adobe name (`IMG_0001.xmp`) or the darktable name (`IMG_0001.ARW.xmp`).
/// When both exist, the one modified last is the photo's sidecar; on equal
/// times the name chosen in Settings wins. The JPEG of a RAW+JPEG pair never
/// uses the Adobe name; see `pairs_with_raw`.
pub fn resolve_xmp_path(image_path: &Path) -> Option<PathBuf> {
    resolve_xmp_path_with(image_path, XmpPolicy::current())
}

fn resolve_xmp_path_with(image_path: &Path, policy: XmpPolicy) -> Option<PathBuf> {
    let parent = image_path.parent()?;
    let stem = image_path.file_stem()?;
    let name = image_path.file_name()?;
    let mut adobe = named_xmp(parent, stem);
    let mut darktable = if name == stem {
        None
    } else {
        named_xmp(parent, name)
    };
    if adobe.is_none() && darktable.is_none() {
        (adobe, darktable) = with_folder_xmps(parent, |folder| {
            let darktable = (name != stem)
                .then(|| folder.xmps.get(name).cloned())
                .flatten();
            (folder.xmps.get(stem).cloned(), darktable)
        })?;
    }
    // One folder scan answers both: is there a raw, and this photo's own name.
    if adobe.is_some()
        && name != stem
        && !crate::decode::formats::is_raw_file(image_path)
        && let Some(own) = with_folder_xmps(parent, |folder| {
            folder
                .raw_stems
                .contains(stem)
                .then(|| folder.xmps.get(name).cloned())
        })
        .flatten()
    {
        adobe = None;
        darktable = darktable.or(own);
    }
    match (adobe, darktable) {
        (Some(adobe), Some(darktable)) => {
            let (a, d) = (modified(&adobe), modified(&darktable));
            Some(if d > a || (d == a && policy.darktable_names) {
                darktable
            } else {
                adobe
            })
        }
        (adobe, darktable) => adobe.or(darktable),
    }
}

/// A photo that is not a raw, next to a raw with the same stem (`IMG.JPG` and
/// `IMG.ARW`, or a HEIF of a RAW+HEIF pair). The Adobe name `IMG.xmp` belongs
/// to the raw, as in Lightroom, so this photo reads and writes only its own
/// `IMG.JPG.xmp`. Otherwise either photo's edits would reach the other.
fn pairs_with_raw(image_path: &Path) -> bool {
    let (Some(parent), Some(stem), Some(name)) = (
        image_path.parent(),
        image_path.file_stem(),
        image_path.file_name(),
    ) else {
        return false;
    };
    name != stem
        && !crate::decode::formats::is_raw_file(image_path)
        && with_folder_xmps(parent, |folder| folder.raw_stems.contains(stem)).unwrap_or(false)
}

/// What the XMP lookups need from one listing of a folder.
struct FolderScan {
    /// The first `.Xmp`-style sidecar for each stem, in directory order.
    xmps: HashMap<OsString, PathBuf>,
    /// The stems of the raw files.
    raw_stems: HashSet<OsString>,
}

fn scan_folder_xmps(folder: &Path) -> Option<FolderScan> {
    let mut scan = FolderScan {
        xmps: HashMap::new(),
        raw_stems: HashSet::new(),
    };
    for path in fs::read_dir(folder)
        .ok()?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
    {
        let Some(stem) = path.file_stem() else {
            continue;
        };
        if is_xmp_sidecar_path(&path) {
            scan.xmps.entry(stem.to_os_string()).or_insert(path);
        } else if crate::decode::formats::is_raw_file(&path) {
            scan.raw_stems.insert(stem.to_os_string());
        }
    }
    Some(scan)
}

struct FolderXmps {
    modified: SystemTime,
    scan: FolderScan,
}

const CACHED_XMP_FOLDERS: usize = 64;
/// A scan made this soon after the folder last changed may have missed a
/// change in the same timestamp tick (2 s on FAT cards), so it is not kept.
const SETTLED_FOLDER_AGE: Duration = Duration::from_secs(3);

static FOLDER_XMPS: LazyLock<Mutex<HashMap<PathBuf, FolderXmps>>> = LazyLock::new(Default::default);

/// Mixed-case sidecars (`IMG.Xmp`, `IMG.ARW.xMP`) and the raw of a pair
/// (`pairs_with_raw`) need a folder scan. A folder
/// load asks once or twice per photo without an exact-case sidecar, and on a
/// network share each scan of a big folder takes over a second, so a folder's
/// scan is reused until the folder changes. Adding, removing or renaming a
/// sidecar changes the folder's mtime. `None` when the folder cannot be listed.
fn with_folder_xmps<T>(folder: &Path, read: impl FnOnce(&FolderScan) -> T) -> Option<T> {
    let Some(modified) = fs::metadata(folder).and_then(|m| m.modified()).ok() else {
        return Some(read(&scan_folder_xmps(folder)?));
    };
    let cache = || FOLDER_XMPS.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(folder_xmps) = cache().get(folder).filter(|f| f.modified == modified) {
        return Some(read(&folder_xmps.scan));
    }
    let scan = scan_folder_xmps(folder)?;
    let found = read(&scan);
    let settled = SystemTime::now()
        .duration_since(modified)
        .is_ok_and(|age| age >= SETTLED_FOLDER_AGE);
    let mut cache = cache();
    if settled {
        if cache.len() >= CACHED_XMP_FOLDERS {
            cache.clear();
        }
        cache.insert(folder.to_path_buf(), FolderXmps { modified, scan });
    } else {
        cache.remove(folder);
    }
    Some(found)
}

fn new_xmp_path(image_path: &Path, policy: XmpPolicy) -> PathBuf {
    if policy.darktable_names || pairs_with_raw(image_path) {
        let mut name = image_path.as_os_str().to_os_string();
        name.push(".xmp");
        PathBuf::from(name)
    } else {
        image_path.with_extension("xmp")
    }
}

struct SubjectKeywords {
    values: Vec<String>,
    unmarked: bool,
}

impl SubjectKeywords {
    fn from_metadata(parsed: &xmp_dom::Metadata) -> Self {
        let legacy_toolkit = matches!(parsed.toolkit.as_deref(), Some("RapidRAW" | "RapidRoom"));
        let mut values = parsed.tags.clone();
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

/// Lightroom and darktable write a keyword `Places > Europe > Paris` as the
/// `lr:hierarchicalSubject` entry `Places|Europe|Paris`, and copy `Paris`,
/// `Europe` and `Places` into `dc:subject` for other readers. RapidRoom keeps
/// the whole path as one tag, `user:Places|Europe|Paris`; the copied names
/// are part of that keyword, not keywords of their own.
const HIERARCHY_SEPARATOR: char = '|';
/// darktable's internal tags (`darktable|format|arw`); kept, never imported.
const DARKTABLE_TAG_PREFIX: &str = "darktable|";

fn is_path(entry: &str) -> bool {
    entry.contains(HIERARCHY_SEPARATOR)
}

fn is_own_path(entry: &str) -> bool {
    is_path(entry) && !entry.starts_with(DARKTABLE_TAG_PREFIX)
}

fn names_in(path: &str) -> impl Iterator<Item = &str> {
    path.split(HIERARCHY_SEPARATOR)
}

fn user_tag(keyword: &str) -> String {
    format!("{USER_TAG_PREFIX}{keyword}")
}

struct PacketKeywords {
    subjects: SubjectKeywords,
    hierarchy: Vec<String>,
}

impl PacketKeywords {
    fn new(parsed: &xmp_dom::Metadata) -> Self {
        Self {
            subjects: SubjectKeywords::from_metadata(parsed),
            hierarchy: parsed.hierarchy.clone(),
        }
    }

    /// A `dc:subject` name that only stands in for a hierarchical keyword.
    fn covered(&self, subject: &str) -> bool {
        !self.hierarchy.iter().any(|entry| entry == subject)
            && self
                .hierarchy
                .iter()
                .any(|entry| is_path(entry) && names_in(entry).any(|name| name == subject))
    }

    /// The packet's keywords as RapidRoom tags name them (without `user:`).
    fn keywords(&self) -> Vec<&str> {
        let mut keywords: Vec<&str> = Vec::new();
        let subjects = self.subjects.values.iter().filter(|s| !self.covered(s));
        let entries = self.hierarchy.iter().filter(|entry| {
            is_own_path(entry) || (!is_path(entry) && !self.subjects.values.contains(entry))
        });
        for keyword in subjects.chain(entries) {
            if !keywords.contains(&keyword.as_str()) {
                keywords.push(keyword);
            }
        }
        keywords
    }
}

fn merge_subject_keywords(
    tags: &mut Vec<String>,
    packet: &PacketKeywords,
    skip: impl Fn(&str) -> bool,
) {
    let subjects = &packet.subjects;
    let before = tags.clone();
    let aliases: HashSet<_> = subjects
        .values
        .iter()
        .filter(|keyword| subjects.is_ambiguous_alias(keyword, tags))
        .map(String::as_str)
        .collect();
    for keyword in packet.keywords() {
        if aliases.contains(keyword) || skip(keyword) {
            continue;
        }
        let user_tag = user_tag(keyword);
        // Older releases imported a path's names from `dc:subject` as flat
        // keywords. On first sight of the path they become part of it again,
        // but only when all of them are flat, as those releases imported them.
        if is_own_path(keyword) && !tags.contains(&user_tag) {
            let names: Vec<String> = names_in(keyword)
                .filter(|name| packet.covered(name))
                .map(self::user_tag)
                .collect();
            if names.iter().all(|name| before.contains(name)) {
                tags.retain(|tag| !names.contains(tag));
            }
        }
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

/// What RapidRoom and the XMP last agreed on, kept in the `.rrdata` under
/// `xmpSync` while newest-wins sync is on. A field without a base has never
/// been agreed (for example a new `.rrdata`), so nothing on it counts as removed.
#[derive(Serialize, Deserialize, Default, Clone, PartialEq, Debug)]
pub(crate) struct SyncBase {
    /// The XMP file name this was agreed with. Another file (a new darktable
    /// sidecar, a recreated XMP, a duplicate's) has no base.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keywords: Option<Vec<String>>,
    /// `xmp:Rating` as written: -1 is a reject.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rating: Option<i16>,
    /// `""` is "no label".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

pub(crate) const SYNC_BASE_KEY: &str = "xmpSync";

impl SyncBase {
    fn read(metadata: &ImageMetadata) -> Self {
        metadata
            .extra
            .get(SYNC_BASE_KEY)
            .and_then(|value| serde_json::from_value(value.clone()).ok())
            .unwrap_or_default()
    }

    fn file_name(xmp: &Path) -> Option<String> {
        xmp.file_name()
            .map(|name| name.to_string_lossy().into_owned())
    }

    /// The base agreed with `xmp`, or none.
    fn matching(self, xmp: &Path) -> Self {
        if self.file.is_some() && self.file == Self::file_name(xmp) {
            self
        } else {
            Self::default()
        }
    }

    fn for_xmp(metadata: &ImageMetadata, xmp: &Path) -> Self {
        Self::read(metadata).matching(xmp)
    }

    fn agreed_with(mut self, xmp: &Path) -> Self {
        self.file = Self::file_name(xmp);
        self
    }

    fn store(&self, metadata: &mut ImageMetadata) {
        if let Ok(value) = serde_json::to_value(self) {
            metadata.extra.insert(SYNC_BASE_KEY.into(), value);
        }
    }
}

/// Newest-wins for one value that RapidRoom and the XMP agreed on before
/// (`base`): true when the XMP's value should replace RapidRoom's.
/// - Only one side changed since the base: that side wins, however old.
/// - Both changed: the file modified last wins. "Modified" is the file system's
///   modification time of the `.xmp` and of the `.rrdata`; on equal times
///   (coarse FAT/exFAT clocks) RapidRoom's value is kept.
///
/// A value with no base yet (a new `.rrdata`, or the two never matched) follows
/// the merge without newest-wins, since neither side can be shown to be an edit.
fn xmp_wins<T: PartialEq>(xmp: &T, rapidroom: &T, base: &T, xmp_newer: bool) -> bool {
    xmp != rapidroom && xmp != base && (rapidroom == base || xmp_newer)
}

fn is_newer(xmp: &Path, sidecar: &Path) -> bool {
    matches!((modified(xmp), modified(sidecar)), (Some(x), Some(s)) if x > s)
}

/// Keywords for newest-wins: add what the XMP gained, drop what it lost, and
/// keep RapidRoom's own changes. Returns the new base.
fn merge_keywords_since(
    tags: &mut Vec<String>,
    packet: &PacketKeywords,
    base: Option<&[String]>,
) -> Vec<String> {
    let present = packet.keywords();
    let base = base.unwrap_or_default();
    tags.retain(|tag| {
        tag.strip_prefix(USER_TAG_PREFIX)
            .is_none_or(|keyword| !base.iter().any(|b| b == keyword) || present.contains(&keyword))
    });
    merge_subject_keywords(tags, packet, |keyword| base.iter().any(|b| b == keyword));
    // A keyword stays agreed while the XMP has it and RapidRoom has not removed it,
    // or while RapidRoom's removal still has to reach the XMP.
    present
        .into_iter()
        .filter(|keyword| tags.contains(&user_tag(keyword)) || base.iter().any(|b| b == keyword))
        .map(str::to_owned)
        .collect()
}

pub(crate) fn import_xmp_subjects(
    source_path: &Path,
    sidecar_path: &Path,
    tags: &mut Vec<String>,
    metadata: &mut ImageMetadata,
) {
    let policy = XmpPolicy::current();
    if !is_virtual_copy_sidecar(source_path, sidecar_path)
        && let Some(path) = resolve_xmp_path_with(source_path, policy)
        && let Ok(content) = xmp_dom::read(&path)
    {
        let packet = PacketKeywords::new(&xmp_dom::metadata(&content));
        if policy.newest_wins {
            let mut base = SyncBase::for_xmp(metadata, &path).agreed_with(&path);
            base.keywords = Some(merge_keywords_since(
                tags,
                &packet,
                base.keywords.as_deref(),
            ));
            base.store(metadata);
        } else {
            merge_subject_keywords(tags, &packet, |_| false);
        }
    }
}

fn apply_label(tags: &mut Vec<String>, label: Option<&str>) {
    tags.retain(|tag| !tag.starts_with(COLOR_TAG_PREFIX));
    if let Some(label) = label.filter(|label| !label.is_empty()) {
        tags.push(format!("{}{}", COLOR_TAG_PREFIX, label.to_lowercase()));
    }
}

pub fn merge_xmp_metadata_fields(content: &str, metadata: &mut ImageMetadata) {
    let parsed = xmp_dom::metadata(content);
    let xmp_rating = parsed.rating;
    if xmp_rating == Some(XMP_REJECTED_RATING) {
        apply_user_flag(metadata, Some(ImageFlag::Reject));
    }
    if let Some(rating) = xmp_rating.and_then(|r| u8::try_from(r).ok()) {
        apply_user_rating(metadata, rating);
    }

    let xmp_label = packet_label(&parsed);
    let packet = PacketKeywords::new(&parsed);
    if xmp_label.is_none() && packet.keywords().is_empty() {
        return;
    }

    let mut current_tags = metadata.tags.clone().unwrap_or_default();
    merge_subject_keywords(&mut current_tags, &packet, |_| false);

    if let Some(label) = xmp_label {
        let label_tag = format!("{}{}", COLOR_TAG_PREFIX, label.to_lowercase());
        if !current_tags.contains(&label_tag) {
            apply_label(&mut current_tags, Some(&label));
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

/// RapidRoom's rating as `xmp:Rating` writes it, or `None` when the user never set one.
fn rapidroom_rating(metadata: &ImageMetadata) -> Option<i16> {
    if metadata.flag == Some(ImageFlag::Reject) {
        Some(i16::from(XMP_REJECTED_RATING))
    } else {
        (metadata.rating > 0 || metadata.rating_is_explicit || metadata.flag_is_explicit)
            .then_some(i16::from(metadata.rating))
    }
}

fn apply_xmp_rating(metadata: &mut ImageMetadata, rating: i16) {
    if rating == i16::from(XMP_REJECTED_RATING) {
        apply_user_flag(metadata, Some(ImageFlag::Reject));
    } else if let Ok(rating) = u8::try_from(rating.clamp(0, 5)) {
        if metadata.flag == Some(ImageFlag::Reject) {
            apply_user_flag(metadata, None);
        }
        apply_user_rating(metadata, rating);
    }
}

pub fn sync_metadata_from_xmp(
    source_path: &Path,
    sidecar_path: &Path,
    metadata: &mut ImageMetadata,
) -> bool {
    sync_metadata_from_xmp_with(source_path, sidecar_path, metadata, XmpPolicy::current())
}

fn sync_metadata_from_xmp_with(
    source_path: &Path,
    sidecar_path: &Path,
    metadata: &mut ImageMetadata,
    policy: XmpPolicy,
) -> bool {
    if is_virtual_copy_sidecar(source_path, sidecar_path) {
        return false;
    }
    let Some(xmp_file) = resolve_xmp_path_with(source_path, policy) else {
        return false;
    };
    let Ok(content) = xmp_dom::read(&xmp_file) else {
        return false;
    };
    let parsed = xmp_dom::metadata(&content);
    let packet = PacketKeywords::new(&parsed);
    if policy.newest_wins {
        return newest_wins_from_xmp(&xmp_file, sidecar_path, metadata, &parsed, &packet);
    }
    let xmp_label = packet_label(&parsed);

    let before = (metadata.rating, metadata.flag);
    merge_rating_without_base(metadata, parsed.rating);
    let mut changed = before != (metadata.rating, metadata.flag);

    let mut current_tags = metadata.tags.clone().unwrap_or_default();
    merge_subject_keywords(&mut current_tags, &packet, |_| false);
    merge_label_without_base(&mut current_tags, xmp_label.as_deref());

    if current_tags != metadata.tags.as_deref().unwrap_or_default() {
        metadata.tags = Some(current_tags);
        changed = true;
    }
    changed
}

fn newest_wins_from_xmp(
    xmp_file: &Path,
    sidecar_path: &Path,
    metadata: &mut ImageMetadata,
    parsed: &xmp_dom::Metadata,
    packet: &PacketKeywords,
) -> bool {
    let before = serde_json::to_value(&*metadata).ok();
    let xmp_newer = is_newer(xmp_file, sidecar_path);
    let old_base = SyncBase::read(metadata);
    let mut base = SyncBase::for_xmp(metadata, xmp_file).agreed_with(xmp_file);

    let theirs = parsed.rating.map_or(0, i16::from);
    match base.rating {
        Some(agreed) => {
            let ours = rapidroom_rating(metadata).unwrap_or(0);
            if xmp_wins(&theirs, &ours, &agreed, xmp_newer) {
                apply_xmp_rating(metadata, theirs);
            }
        }
        None => merge_rating_without_base(metadata, parsed.rating),
    }
    let ours = rapidroom_rating(metadata).unwrap_or(0);
    if theirs == ours {
        base.rating = Some(ours);
    }

    let mut tags = metadata.tags.clone().unwrap_or_default();
    base.keywords = Some(merge_keywords_since(
        &mut tags,
        packet,
        base.keywords.as_deref(),
    ));

    let theirs = packet_label(parsed);
    match &base.label {
        Some(agreed) => {
            let (theirs, ours) = (theirs.clone().unwrap_or_default(), xmp_label_of(&tags));
            if xmp_wins(&theirs, &ours, agreed, xmp_newer) {
                apply_label(&mut tags, Some(&theirs));
            }
        }
        None => merge_label_without_base(&mut tags, theirs.as_deref()),
    }
    let theirs = theirs.unwrap_or_default();
    if theirs == xmp_label_of(&tags) {
        base.label = Some(theirs);
    }

    metadata.tags = (!tags.is_empty()).then_some(tags);
    let changed = before != serde_json::to_value(&*metadata).ok();
    // A photo without a `.rrdata` has no edits of its own to protect, so a new
    // base alone is not worth creating one for.
    if base != old_base && (changed || sidecar_path.exists()) {
        base.store(metadata);
        return true;
    }
    changed
}

/// The XMP fills a rating RapidRoom never set and adds a reject RapidRoom never cleared.
fn merge_rating_without_base(metadata: &mut ImageMetadata, xmp_rating: Option<i8>) {
    if xmp_rating == Some(XMP_REJECTED_RATING)
        && metadata.flag.is_none()
        && !metadata.flag_is_explicit
    {
        metadata.flag = Some(ImageFlag::Reject);
    }
    if metadata.rating == 0
        && !metadata.rating_is_explicit
        && let Some(rating) = xmp_rating.and_then(|r| u8::try_from(r).ok())
        && rating != 0
    {
        metadata.rating = rating;
    }
}

/// An XMP label replaces RapidRoom's; a missing one leaves it.
fn merge_label_without_base(tags: &mut Vec<String>, xmp_label: Option<&str>) {
    if let Some(label) = xmp_label {
        let label_tag = format!("{}{}", COLOR_TAG_PREFIX, label.to_lowercase());
        if !tags.contains(&label_tag) {
            apply_label(tags, Some(label));
        }
    }
}

fn xmp_label_of(tags: &[String]) -> String {
    xmp_label(tags).unwrap_or_default()
}

pub(crate) fn load_sidecar_syncing_xmp(source: &Path, sidecar: &Path) -> ImageMetadata {
    use crate::metadata::sidecar::{
        load_sidecar_unlocked, lock_sidecar, metadata_bytes_preserving_owned,
    };

    let mut metadata = load_sidecar_unlocked(sidecar);
    // Only an XMP with something new to import needs the write lock, and so a lock file.
    if sync_metadata_from_xmp(source, sidecar, &mut metadata)
        && file_ops::ensure_card_writable(sidecar).is_ok()
        && let Ok(_guard) = lock_sidecar(sidecar)
    {
        metadata = load_sidecar_unlocked(sidecar);
        if sync_metadata_from_xmp(source, sidecar, &mut metadata)
            && let Ok(bytes) = metadata_bytes_preserving_owned(sidecar, &metadata)
        {
            let _ = file_ops::write_file_atomic_unmerged(sidecar, &bytes);
        }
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

struct KeywordPlan {
    subjects: Vec<String>,
    hierarchy: Option<Vec<String>>,
    literal: bool,
}

/// New `dc:subject` and `lr:hierarchicalSubject` lists. Existing entries keep
/// their place unless their keyword was removed; RapidRoom's new keywords are
/// appended. A path brings its names into `dc:subject`, as Lightroom and
/// darktable write them, and those names leave with the last path using them.
fn plan_keywords(
    packet: &PacketKeywords,
    saved_tags: &[String],
    retain_subject: &impl Fn(&str) -> bool,
    held_back: &impl Fn(&str) -> bool,
) -> KeywordPlan {
    let subjects = &packet.subjects;
    let hierarchy = &packet.hierarchy;
    let wanted: Vec<&str> = saved_tags
        .iter()
        .filter_map(|tag| tag.strip_prefix(USER_TAG_PREFIX))
        .filter(|keyword| !held_back(keyword))
        .collect();

    let mut paths: Vec<&str> = hierarchy
        .iter()
        .map(String::as_str)
        .filter(|entry| {
            is_path(entry)
                && (entry.starts_with(DARKTABLE_TAG_PREFIX) || retain_subject(&user_tag(entry)))
        })
        .collect();
    for keyword in &wanted {
        if is_path(keyword) && !paths.contains(keyword) {
            paths.push(keyword);
        }
    }
    let in_path = |name: &str| paths.iter().any(|path| names_in(path).any(|n| n == name));

    let mut tags: Vec<String> = Vec::new();
    let mut keyword_subjects: Vec<&str> = Vec::new();
    let mut kept_aliases = HashSet::new();
    for keyword in &subjects.values {
        let as_keyword = if packet.covered(keyword) {
            wanted.contains(&keyword.as_str())
        } else {
            // In an unmarked packet, a `user:`-prefixed subject may be the old
            // spelling of the ordinary tag it names, so removing that tag drops it.
            let removed_alias = subjects.unmarked
                && keyword.starts_with(USER_TAG_PREFIX)
                && !retain_subject(keyword);
            retain_subject(&user_tag(keyword)) && !removed_alias
        };
        if (as_keyword || in_path(keyword)) && !tags.contains(keyword) {
            if as_keyword {
                if subjects.is_ambiguous_alias(keyword, saved_tags) {
                    kept_aliases.insert(keyword.as_str());
                }
                keyword_subjects.push(keyword);
            }
            tags.push(keyword.clone());
        }
    }
    let mut added: Vec<&str> = Vec::new();
    for tag in saved_tags {
        let Some(keyword) = tag.strip_prefix(USER_TAG_PREFIX) else {
            continue;
        };
        if kept_aliases.contains(tag.as_str()) || held_back(keyword) {
            continue;
        }
        let names: Vec<&str> = if is_path(keyword) {
            names_in(keyword).filter(|name| !name.is_empty()).collect()
        } else {
            vec![keyword]
        };
        for name in names {
            if !tags.iter().any(|tag| tag == name) {
                tags.push(name.to_owned());
                if name == keyword {
                    added.push(keyword);
                }
            }
        }
    }

    // Once a packet has a hierarchy, Lightroom and darktable read keywords from
    // it, so every RapidRoom keyword needs an entry there. An existing flat
    // keyword without one (a Lightroom synonym) is left as it is.
    let hierarchy = (!hierarchy.is_empty() || !paths.is_empty()).then(|| {
        let mut entries: Vec<String> = Vec::new();
        let mut push = |entry: &str| {
            if !entries.iter().any(|e| e == entry) {
                entries.push(entry.to_owned());
            }
        };
        for entry in hierarchy {
            let keep = if is_path(entry) {
                paths.contains(&entry.as_str())
            } else if subjects.values.contains(entry) {
                keyword_subjects.contains(&entry.as_str())
            } else {
                retain_subject(&user_tag(entry)) && wanted.contains(&entry.as_str())
            };
            if keep {
                push(entry);
            }
        }
        for path in &paths {
            push(path);
        }
        let flat = wanted
            .iter()
            .copied()
            .filter(|keyword| !is_path(keyword))
            .filter(|keyword| {
                hierarchy.is_empty()
                    || added.contains(keyword)
                    || in_path(keyword)
                    || packet.covered(keyword)
            });
        let existing = keyword_subjects
            .iter()
            .copied()
            .filter(|_| hierarchy.is_empty());
        for keyword in existing.chain(flat) {
            push(keyword);
        }
        entries
    });
    KeywordPlan {
        subjects: tags,
        hierarchy,
        literal: kept_aliases.is_empty(),
    }
}

/// Newest-wins when writing: keep a value the XMP changed since the base unless
/// RapidRoom changed it too and the `.rrdata` is at least as new (`xmp_wins`).
fn keeps_xmp_value<T: PartialEq>(theirs: &T, ours: &T, base: Option<&T>, xmp_newer: bool) -> bool {
    base.is_some_and(|base| theirs != base && (ours == base || xmp_newer))
}

/// darktable keeps several labels; leave its list alone unless RapidRoom's label
/// changed. A change replaces the old label and keeps the ones after the new one,
/// so RapidRoom still reads its own label first. Clearing the label clears all.
fn darktable_labels(parsed: &xmp_dom::Metadata, label: Option<&str>) -> Option<Vec<u8>> {
    if !is_darktable_packet(parsed) {
        return None;
    }
    let old = parsed.color_labels.as_deref().unwrap_or_default();
    let current = darktable_label(old);
    if current.as_deref().map(str::to_lowercase) == label.map(str::to_lowercase) {
        return None;
    }
    let Some(new) = label
        .and_then(|label| {
            DARKTABLE_LABELS
                .iter()
                .position(|name| name.eq_ignore_ascii_case(label))
        })
        .and_then(|index| u8::try_from(index).ok())
    else {
        return Some(Vec::new());
    };
    let replaced = old
        .iter()
        .copied()
        .filter(|&l| usize::from(l) < DARKTABLE_LABELS.len())
        .min();
    let mut labels: Vec<u8> = old
        .iter()
        .copied()
        .filter(|&l| l > new && Some(l) != replaced)
        .chain([new])
        .collect();
    labels.sort_unstable();
    labels.dedup();
    Some(labels)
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
    let policy = XmpPolicy::current();
    let written = write_xmp(
        source_path,
        sidecar_path,
        metadata,
        create_if_missing,
        culling,
        retain_subject,
        policy,
    );
    // After XMP_LOCK is released: the sidecar lock always comes first.
    if let Some(agreed) = written.filter(|_| policy.newest_wins) {
        remember_agreement(sidecar_path, &agreed);
    }
}

/// Newest-wins: record what this write left both sides agreeing on, so a later
/// removal in the other app is seen as a removal rather than a RapidRoom keyword.
fn remember_agreement(sidecar_path: &Path, agreed: &SyncBase) {
    use crate::metadata::sidecar::{
        load_sidecar_unlocked, metadata_bytes_preserving_owned, with_sidecar_lock,
    };
    let recorded = with_sidecar_lock(sidecar_path, || {
        if !sidecar_path.exists() {
            return;
        }
        let mut metadata = load_sidecar_unlocked(sidecar_path);
        if SyncBase::read(&metadata) == *agreed {
            return;
        }
        agreed.store(&mut metadata);
        if let Ok(bytes) = metadata_bytes_preserving_owned(sidecar_path, &metadata) {
            let _ = file_ops::write_file_atomic_unmerged(sidecar_path, &bytes);
        }
    });
    if recorded.is_none() {
        log::debug!("XMP sync base not recorded for {}", sidecar_path.display());
    }
}

/// Writes the packet; returns the agreed state when the XMP holds what was planned.
fn write_xmp(
    source_path: &Path,
    sidecar_path: &Path,
    metadata: &ImageMetadata,
    create_if_missing: bool,
    culling: XmpCullingUpdate,
    retain_subject: impl Fn(&str) -> bool,
    policy: XmpPolicy,
) -> Option<SyncBase> {
    let _xmp = XMP_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let existing = resolve_xmp_path_with(source_path, policy);
    if existing.is_none() && !create_if_missing {
        return None;
    }
    let path = existing
        .clone()
        .unwrap_or_else(|| new_xmp_path(source_path, policy));
    if file_ops::ensure_card_writable(&path).is_err() {
        return None;
    }
    let bytes = if existing.is_some() {
        match xmp_dom::read_bytes(&path) {
            Ok(bytes) => bytes,
            Err(error) => {
                log::error!("XMP write refused: {}", error);
                return None;
            }
        }
    } else {
        xmp_dom::SKELETON.as_bytes().to_vec()
    };
    let parsed = std::str::from_utf8(&bytes).map_err(|e| xmp_dom::Error::Malformed(e.to_string()));
    let validation = parsed.and_then(|content| xmp_dom::validate(content).map(|()| content));
    let (content, repaired) = match validation {
        Ok(content) => (content, false),
        Err(xmp_dom::Error::Unsafe(reason)) => {
            log::error!("XMP write refused: {}", reason);
            return None;
        }
        Err(error) => {
            if existing.is_some()
                && let Err(backup_error) = backup_malformed_xmp(&path, &bytes)
            {
                log::error!("XMP repair refused: backup failed: {}", backup_error);
                return None;
            }
            log::warn!("{}; original backed up before repair", error);
            (xmp_dom::SKELETON, true)
        }
    };
    let parsed = xmp_dom::metadata(content);
    let rejected = if is_virtual_copy_sidecar(source_path, sidecar_path) {
        parsed.rating == Some(XMP_REJECTED_RATING)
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
    struct Saved {
        tags: Option<Vec<String>>,
        #[serde(rename = "xmpSync")]
        base: Option<SyncBase>,
    }
    let saved = fs::read(sidecar_path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Saved>(&bytes).ok());
    let saved_tags = saved.as_ref().map_or(&metadata.tags, |saved| &saved.tags);
    let saved_tags = saved_tags.as_deref().unwrap_or_default();
    // A packet created here from the skeleton (new or repaired) has no base.
    let base = if policy.newest_wins && existing.is_some() && !repaired {
        saved
            .as_ref()
            .map_or_else(
                || SyncBase::read(metadata),
                |saved| saved.base.clone().unwrap_or_default(),
            )
            .matching(&path)
    } else {
        SyncBase::default()
    };
    let packet = PacketKeywords::new(&parsed);
    let present = packet.keywords();
    // Newest-wins: an edit made in the XMP since the last sync is not undone
    // here; the next load takes it into RapidRoom.
    let removed_in_xmp = |keyword: &str| {
        base.keywords
            .as_ref()
            .is_some_and(|base| base.iter().any(|b| b == keyword))
            && !present.contains(&keyword)
    };
    let xmp_newer = existing.is_some() && is_newer(&path, sidecar_path);
    // Newest-wins: a keyword RapidRoom removed since the last sync leaves the XMP
    // even on writes that otherwise keep every subject.
    let removed_here = |keyword: &str| {
        base.keywords
            .as_ref()
            .is_some_and(|base| base.iter().any(|b| b == keyword))
            && !saved_tags.contains(&user_tag(keyword))
    };
    let retain = |tag: &str| {
        retain_subject(tag) && !tag.strip_prefix(USER_TAG_PREFIX).is_some_and(removed_here)
    };
    let plan = plan_keywords(&packet, saved_tags, &retain, &removed_in_xmp);
    let label = xmp_label(saved_tags);
    let keep_label = keeps_xmp_value(
        &packet_label(&parsed).unwrap_or_default(),
        &label.clone().unwrap_or_default(),
        base.label.as_ref(),
        xmp_newer,
    );
    let keep_rating = keeps_xmp_value(
        &parsed.rating.map_or(0, i16::from),
        &rating,
        base.rating.as_ref(),
        xmp_newer,
    );
    let (rating, label) = match culling {
        XmpCullingUpdate::All => (
            (!keep_rating).then_some(Some(rating)),
            (!keep_label).then_some(label.as_deref()),
        ),
        XmpCullingUpdate::Label => (None, (!keep_label).then_some(label.as_deref())),
        XmpCullingUpdate::Preserve => (None, None),
    };
    let color_labels = label.and_then(|label| darktable_labels(&parsed, label));
    let update = xmp_dom::update_sidecar(
        content,
        &xmp_dom::Changes {
            rating,
            label,
            subjects: Some(&plan.subjects),
            hierarchy: plan.hierarchy.as_deref(),
            color_labels: color_labels.as_deref(),
            mark_subjects: plan.literal,
        },
    );
    let updated = match update {
        Ok(updated) => updated,
        Err(error) => {
            log::error!("XMP write refused: {}", error);
            return None;
        }
    };
    if updated.as_bytes() != bytes
        && let Err(error) = file_ops::write_file_atomic(&path, updated.as_bytes())
    {
        log::error!("Failed to write XMP: {}", error);
        return None;
    }
    Some(
        agreement_after_write(&xmp_dom::metadata(&updated), saved_tags, metadata, &base)
            .agreed_with(&path),
    )
}

/// The base after a write: values both sides now hold, plus keywords whose
/// removal in the XMP RapidRoom has not loaded yet (so it still applies).
fn agreement_after_write(
    written: &xmp_dom::Metadata,
    saved_tags: &[String],
    metadata: &ImageMetadata,
    base: &SyncBase,
) -> SyncBase {
    let ours: Vec<&str> = saved_tags
        .iter()
        .filter_map(|tag| tag.strip_prefix(USER_TAG_PREFIX))
        .collect();
    let old = base.keywords.as_deref().unwrap_or_default();
    let mut keywords: Vec<String> = PacketKeywords::new(written)
        .keywords()
        .into_iter()
        .filter(|keyword| ours.contains(keyword) || old.iter().any(|b| b == keyword))
        .map(str::to_owned)
        .collect();
    for keyword in old {
        if ours.contains(&keyword.as_str()) && !keywords.contains(keyword) {
            keywords.push(keyword.clone());
        }
    }
    let rating = rapidroom_rating(metadata).unwrap_or(0);
    let label = xmp_label_of(saved_tags);
    SyncBase {
        file: None,
        keywords: Some(keywords),
        rating: (written.rating.map_or(0, i16::from) == rating)
            .then_some(rating)
            .or(base.rating),
        label: (packet_label(written).unwrap_or_default() == label)
            .then_some(label)
            .or_else(|| base.label.clone()),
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
#[path = "rapidroom_xmp_xmp_safety_tests.rs"]
mod xmp_safety_tests;

/// Lightroom/darktable interop (#647): real files on disk through the same
/// read and write paths as listing, the editor and tag edits.
#[cfg(test)]
#[path = "rapidroom_xmp_interop_tests.rs"]
mod interop_tests;
