pub(crate) mod fields;
#[cfg(test)]
pub(crate) mod rapidroom_tests;
mod rdf;
mod writer;

use crate::catalog::index::rows::Stamp;
use crate::catalog::index::{self, XmpState};
use crate::decode::formats::{
    is_raw_file, is_supported_image_file, is_video_file, is_video_project_file,
};
use crate::metadata::sidecar::{
    ImageMetadata, Meta, get_primary_sidecar_path, has_sidecar, load_sidecar, read_stored,
    try_load, update_sidecar, with_sidecar_lock,
};
use fields::Fields;
pub(crate) use rapidroom::rapidroom_writer::mark_cleared;
use rapidroom::rapidroom_writer::{self, Outcome, Request};
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

pub use fields::LABEL_COLOURS;
pub use writer::{flush_pending, schedule_keyword_rewrite, schedule_write, settle_writes};

fn extract_list(content: &str, key: rdf::Key) -> Vec<String> {
    rdf::parse(content)
        .and_then(|doc| doc.list(key))
        .unwrap_or_default()
}

pub fn extract_xmp_tags(content: &str) -> Vec<String> {
    extract_list(content, fields::SUBJECT)
}

pub fn extract_xmp_hierarchy(content: &str) -> Vec<String> {
    extract_list(content, fields::HIERARCHY)
}

const LISTING_TTL: Duration = Duration::from_secs(10);
const FRESH: Duration = Duration::from_secs(2);
const XMP_LOCK_STRIPES: usize = 1024;

pub(crate) mod rapidroom;
pub(crate) use rapidroom::{
    XmpPolicy, extract_xmp_label, extract_xmp_rating, is_xmp_sidecar_path,
    load_sidecar_syncing_xmp, may_have_sidecars, merge_xmp_metadata_fields, resolve_xmp_path,
    sync_metadata_to_xmp,
};
static CREATE_XMP: AtomicBool = AtomicBool::new(false);
static UPDATE_XMP: AtomicBool = AtomicBool::new(false);
static XMP_LOCKS: [Mutex<()>; XMP_LOCK_STRIPES] = [const { Mutex::new(()) }; XMP_LOCK_STRIPES];
static LISTINGS: LazyLock<Mutex<HashMap<PathBuf, Arc<Listing>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

#[derive(Clone)]
struct Listing {
    scanned: Instant,
    xmps: Vec<String>,
    owners: HashMap<String, Vec<String>>,
}

struct Targets {
    new: PathBuf,
    existing: Vec<PathBuf>,
}

#[derive(Default)]
struct Reconciled {
    changed: bool,
    stale: bool,
    pending: Option<Meta>,
}

pub fn configure(settings: &crate::app::settings::AppSettings) {
    let update = settings.enable_xmp_sync.unwrap_or(false);
    UPDATE_XMP.store(update, Ordering::Relaxed);
    CREATE_XMP.store(
        update && settings.create_xmp_if_missing.unwrap_or(false),
        Ordering::Relaxed,
    );
}

pub(crate) fn updates_xmp() -> bool {
    UPDATE_XMP.load(Ordering::Relaxed)
}

pub fn xmp_rating(metadata: &ImageMetadata) -> String {
    fields::rating_value(&metadata.meta).to_string()
}

pub fn xmp_label(label: Option<&str>) -> Option<String> {
    fields::english_label(label)
}

pub fn label_colour(text: &str) -> Option<String> {
    fields::label_from_text(text).flatten()
}

pub fn gps_coordinate(text: &str) -> Option<f64> {
    fields::parse_coord(text)
}

fn bag(name: &str, items: &[String]) -> String {
    rdf::list_xml(
        name,
        name,
        &rdf::RdfName {
            prefix: "rdf".to_string(),
            decl: String::new(),
        },
        "Bag",
        items,
        Some(&rdf::Layout {
            newline: "\n",
            indent: "   ",
            unit: " ",
        }),
    )
}

pub fn xmp_subject_bag(items: &[String]) -> String {
    bag("dc:subject", items)
}

pub fn xmp_hierarchy_bag(items: &[String]) -> String {
    bag("lr:hierarchicalSubject", items)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn lock_xmp(source: &Path) -> MutexGuard<'static, ()> {
    let mut hasher = DefaultHasher::new();
    rapidroom::xmp_lock_name(source).hash(&mut hasher);
    lock(&XMP_LOCKS[hasher.finish() as usize % XMP_LOCK_STRIPES])
}

fn content_hash(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

fn is_xmp(name: &str) -> bool {
    Path::new(name)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("xmp"))
}

fn owner_rank(name: &str) -> Option<u8> {
    if is_raw_file(name) {
        Some(0)
    } else if is_video_file(name) {
        Some(1)
    } else if is_supported_image_file(name) {
        Some(2)
    } else {
        None
    }
}

pub fn xmp_owners<'a>(names: impl IntoIterator<Item = &'a str>) -> HashMap<String, Vec<String>> {
    let mut media: Vec<(u8, String, &str)> = names
        .into_iter()
        .filter_map(|name| Some((owner_rank(name)?, name.to_lowercase(), name)))
        .collect();
    media.sort();
    let full: HashSet<&str> = media.iter().map(|(_, lower, _)| lower.as_str()).collect();
    let mut owners: HashMap<String, Vec<String>> = HashMap::new();
    let mut claimed = HashSet::new();
    for (_, lower, name) in &media {
        owners
            .entry(format!("{lower}.xmp"))
            .or_default()
            .push(name.to_string());
        let Some(stem) = Path::new(lower.as_str())
            .file_stem()
            .and_then(|stem| stem.to_str())
        else {
            continue;
        };
        if !full.contains(stem) && claimed.insert(stem.to_string()) {
            owners
                .entry(format!("{stem}.xmp"))
                .or_default()
                .push(name.to_string());
        }
    }
    owners
}

fn listing_dir(path: &Path) -> &Path {
    path.parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

fn scan(dir: &Path, wanted: impl Fn(&str) -> bool) -> Option<Listing> {
    let scanned = Instant::now();
    let mut xmps = Vec::new();
    let mut names = Vec::new();
    for entry in fs::read_dir(dir).ok()?.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if !wanted(&name) {
            continue;
        }
        if is_xmp(&name) {
            xmps.push(name);
        } else {
            names.push(name);
        }
    }
    Some(Listing {
        scanned,
        owners: xmp_owners(names.iter().map(String::as_str)),
        xmps,
    })
}

fn listing(dir: &Path, max_age: Duration) -> Option<Arc<Listing>> {
    if let Some(cached) = lock(&LISTINGS)
        .get(dir)
        .filter(|cached| cached.scanned.elapsed() < max_age)
    {
        return Some(cached.clone());
    }
    let listing = Arc::new(scan(dir, |_| true)?);
    let mut cache = lock(&LISTINGS);
    if cache.len() > 256 {
        cache.clear();
    }
    cache.insert(dir.to_path_buf(), listing.clone());
    Some(listing)
}

pub(crate) fn forget_dir(dir: &Path) {
    lock(&LISTINGS).remove(dir);
}

fn targets(source: &Path, max_age: Duration) -> Option<Targets> {
    let name = source.file_name()?.to_str()?;
    if is_xmp(name) {
        return None;
    }
    let dir = listing_dir(source);
    let mut found = rapidroom::listing_for(source, dir, max_age)?;
    if !found
        .owners
        .contains_key(&format!("{name}.xmp").to_lowercase())
    {
        found = rapidroom::listing_for(source, dir, max_age.min(FRESH))?;
    }
    let lower = name.to_lowercase();
    let owns = |xmp: &str| {
        found
            .owners
            .get(&xmp.to_lowercase())
            .is_some_and(|names| names.iter().any(|owner| owner.to_lowercase() == lower))
    };
    let full = format!("{name}.xmp");
    let mut existing: Vec<PathBuf> = found
        .xmps
        .iter()
        .filter(|xmp| owns(xmp))
        .map(|xmp| source.with_file_name(xmp))
        .collect();
    let darktable = rapidroom::XmpPolicy::current().darktable_names;
    existing.sort_by_key(|path| {
        let modified = fs::metadata(path)
            .and_then(|metadata| metadata.modified())
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        let full_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.eq_ignore_ascii_case(&full));
        let preferred = full_name == darktable;
        (std::cmp::Reverse(modified), if preferred { 0 } else { 1 })
    });
    existing.truncate(1);
    let short = source.with_extension("xmp");
    let new = if !source.exists() {
        rapidroom::new_xmp_path(source, XmpPolicy::current())
    } else if !darktable && owns(short.file_name()?.to_str()?) {
        short
    } else {
        source.with_file_name(full)
    };
    Some(Targets { existing, new })
}

fn is_shared_sidecar(source: &Path, sidecar: &Path) -> bool {
    sidecar == get_primary_sidecar_path(source) && !is_video_project_file(source)
}

pub fn derived_meta<'a>(bases: impl IntoIterator<Item = &'a serde_json::Value>) -> Option<Meta> {
    let mut meta = None;
    for base in bases {
        Fields::from_json(base).apply(meta.get_or_insert_with(Meta::default));
    }
    meta
}

fn states_meta(paths: &[PathBuf]) -> Option<Meta> {
    let states: Vec<XmpState> = paths
        .iter()
        .filter_map(|path| {
            index::xmp_state(path).or_else(|| rapidroom::state_without_catalog(path))
        })
        .collect();
    derived_meta(states.iter().map(|state| &state.base))
}

pub fn recorded_meta(source_path: &Path, sidecar_path: &Path) -> Option<Meta> {
    if !updates_xmp()
        || !is_shared_sidecar(source_path, sidecar_path)
        || index::roots::unavailable_source(source_path).is_some()
    {
        return None;
    }
    targets(source_path, LISTING_TTL)
        .and_then(|targets| states_meta(&targets.existing))
        .filter(|meta| !Fields::is_blank(meta))
}

pub fn seed(metadata: &mut ImageMetadata, recorded: &Meta) {
    Fields::seed(&mut metadata.meta, recorded);
}

pub fn cleared_fields(
    source_path: &Path,
    sidecar_path: &Path,
    before: &Meta,
    meta: &Meta,
) -> Vec<String> {
    let was_blank = Fields::blank_names(before);
    let mut cleared = Fields::blank_names(meta);
    cleared.retain(|name| {
        !was_blank.contains(name) || before.cleared.iter().any(|known| known == name)
    });
    if cleared.is_empty() {
        return Vec::new();
    }
    let Some(recorded) = recorded_meta(source_path, sidecar_path) else {
        return cleared.into_iter().map(str::to_string).collect();
    };
    let unrecorded = Fields::blank_names(&recorded);
    cleared
        .into_iter()
        .filter(|name| !unrecorded.contains(name))
        .map(str::to_string)
        .collect()
}

fn seeded(source: &Path, sidecar: &Path, mut metadata: ImageMetadata) -> ImageMetadata {
    if !has_sidecar(sidecar)
        && let Some(recorded) = recorded_meta(source, sidecar)
    {
        seed(&mut metadata, &recorded);
    }
    metadata
}

/// Only to show values: edits that can't be read are defaults here (#1193).
pub fn load_shown(source_path: &Path, sidecar_path: &Path, explicit: bool) -> ImageMetadata {
    let metadata = load_sidecar(sidecar_path);
    shown(source_path, sidecar_path, explicit, metadata)
}

pub fn try_load_shown(
    source_path: &Path,
    sidecar_path: &Path,
    explicit: bool,
) -> std::io::Result<ImageMetadata> {
    let metadata = try_load(sidecar_path)?;
    Ok(shown(source_path, sidecar_path, explicit, metadata))
}

pub(crate) fn shown(
    source_path: &Path,
    sidecar_path: &Path,
    explicit: bool,
    mut metadata: ImageMetadata,
) -> ImageMetadata {
    let outcome = reconcile(source_path, sidecar_path, explicit);
    if outcome.changed
        && let Ok(saved) = try_load(sidecar_path)
    {
        metadata = saved;
    }
    match outcome.pending {
        Some(meta) => {
            metadata.meta = meta;
            metadata
        }
        None => seeded(source_path, sidecar_path, metadata),
    }
}

fn record(path: &Path, stamp: Stamp, hash: String, base: &Fields) {
    index::set_xmp_state(
        path,
        &XmpState {
            hash,
            size: stamp.size,
            mtime: stamp.millis() as i64,
            base: base.to_json(),
        },
    );
}

fn reconcile(source_path: &Path, sidecar_path: &Path, explicit: bool) -> Reconciled {
    if !updates_xmp()
        || !is_shared_sidecar(source_path, sidecar_path)
        || crate::library::file_ops::is_card_read_only_path(source_path)
    {
        return Reconciled::default();
    }
    let Some(targets) = targets(source_path, LISTING_TTL) else {
        return Reconciled::default();
    };
    if targets.existing.is_empty() {
        return Reconciled::default();
    }
    let mut outcome = Reconciled::default();
    for path in &targets.existing {
        let file = reconcile_file(source_path, sidecar_path, path, explicit);
        outcome.changed |= file.changed;
        outcome.stale |= file.stale;
        outcome.pending = file.pending.or(outcome.pending);
    }
    if outcome.stale && explicit {
        writer::enqueue(source_path, sidecar_path);
    }
    outcome
}

/// Takes over what another program changed in the `.xmp`, and what a `.rrdata` without ratings and
/// keywords lacks, before the user's own edit.
pub fn adopt_changes(source_path: &Path, sidecar_path: &Path) {
    if crate::library::file_ops::is_card_read_only_path(source_path) {
        return;
    }
    rapidroom_writer::take_in_outside_change(source_path, sidecar_path);
    if !has_sidecar(sidecar_path) {
        return;
    }
    let (Some(recorded), Ok(current)) = (
        recorded_meta(source_path, sidecar_path),
        try_load(sidecar_path),
    ) else {
        return;
    };
    let recorded = rapidroom_writer::without_cleared_values(source_path, &current, &recorded);
    let mut seeded = current.meta.clone();
    Fields::seed(&mut seeded, &recorded);
    if seeded != current.meta
        && let Err(e) = update_sidecar(sidecar_path, source_path, |metadata| {
            seed(metadata, &recorded)
        })
    {
        log::warn!(
            "Failed to apply XMP changes to {}: {}",
            sidecar_path.display(),
            e
        );
    }
}

fn reconcile_file(source: &Path, sidecar: &Path, path: &Path, explicit: bool) -> Reconciled {
    let run = || {
        let guard = lock_xmp(source);
        let Some(file) = Stamp::read(path) else {
            forget_dir(listing_dir(path));
            return Reconciled::default();
        };
        let state = index::xmp_state(path);
        let Ok(stored) = read_stored(sidecar) else {
            return Reconciled::default();
        };
        let exists = stored.is_some();
        let mut current = stored.map(|(metadata, _)| metadata).unwrap_or_default();
        let base = state
            .as_ref()
            .map(|s| Fields::from_json(&s.base))
            .unwrap_or_default();
        let in_step = || Reconciled {
            stale: exists
                && Fields::from_meta(&Meta::default()).overlay(&base)
                    != base.written(&current.meta),
            ..Default::default()
        };
        if !explicit
            && state
                .as_ref()
                .is_some_and(|s| index::xmp_stamp_matches((s.size, s.mtime), file))
        {
            return in_step();
        }
        let Ok(content) = crate::metadata::xmp_dom::read(path) else {
            return Reconciled::default();
        };
        let hash = content_hash(content.as_bytes());
        if state.as_ref().is_some_and(|s| s.hash == hash) {
            record(path, file, hash, &base);
            return in_step();
        }
        let Some(doc) = rdf::parse(&content) else {
            return Reconciled::default();
        };
        let mut known = base.known_keywords().to_vec();
        known.extend(current.meta.keywords.iter().cloned());
        let xmp = fields::read(&doc, &base, &known);
        if !exists {
            record(path, file, hash, &xmp);
            return Reconciled::default();
        }
        let parsed = crate::metadata::xmp_dom::metadata(&content);
        let preview = rapidroom_writer::merge(
            path,
            sidecar,
            &current,
            state.as_ref().map(|_| &base),
            &xmp,
            &parsed,
            None,
        );
        let changed = preview != current.meta;
        let _guard = if changed {
            if !explicit {
                return Reconciled {
                    pending: Some(preview),
                    ..Default::default()
                };
            }
            drop(guard);
            current.meta = preview;
            if let Err(e) = rapidroom_writer::publish(sidecar, &current) {
                log::warn!("Failed to apply XMP changes to {}: {e}", sidecar.display());
                return Reconciled::default();
            }
            lock_xmp(source)
        } else {
            guard
        };
        if Stamp::read(path) != Some(file) {
            return Reconciled {
                changed,
                ..Default::default()
            };
        }
        let stale = crate::catalog::export_keywords::rules().is_some_and(|rules| {
            fields::patch(
                &doc,
                &current.meta,
                &xmp,
                fields::PatchOptions {
                    parsed: &parsed,
                    culling: rapidroom::XmpCullingUpdate::All,
                    rewrite: false,
                    rules: &rules,
                },
            )
            .is_some()
        });
        record(path, file, hash, &xmp);
        Reconciled {
            changed,
            stale,
            pending: None,
        }
    };
    if explicit {
        with_sidecar_lock(sidecar, run).unwrap_or_default()
    } else {
        run()
    }
}

fn write_now(source: &Path, sidecar: &Path, keywords: bool) -> bool {
    if !updates_xmp() || crate::library::file_ops::is_card_read_only_path(source) {
        return true;
    }
    !matches!(
        rapidroom_writer::sync(
            source,
            sidecar,
            Request {
                snapshot: None,
                create: CREATE_XMP.load(Ordering::Relaxed),
                rewrite: keywords,
                culling: rapidroom::XmpCullingUpdate::All,
                retain: &|_| true,
            }
        ),
        Outcome::Retry
    )
}

#[cfg(test)]
#[test]
fn jpeg_xmp_ownership_survives_the_catalog_upgrade() {
    let names = ["IMG.DNG", "IMG.JPG"];
    let owners = xmp_owners(names);
    assert_eq!(owners["img.xmp"], ["IMG.DNG"]);
    assert_eq!(owners["img.jpg.xmp"], ["IMG.JPG"]);
    assert_eq!(owners["img.dng.xmp"], ["IMG.DNG"]);
}

#[cfg(test)]
#[test]
fn first_catalog_scan_keeps_rrdata_clears_and_unseen_xmp_keywords() {
    let dir = tempfile::tempdir().unwrap();
    let raw = dir.path().join("IMG.DNG");
    let jpeg = dir.path().join("IMG.JPG");
    let xmp = dir.path().join("IMG.xmp");
    let jpeg_xmp = dir.path().join("IMG.JPG.xmp");
    let sidecar = get_primary_sidecar_path(&raw);
    let legacy = r#"{"rating":0,"rating_is_explicit":true,"flag_is_explicit":true,"tags":["user:Family"],"adjustments":{"exposure":0.5}}"#;
    let packet = r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:xmp="http://ns.adobe.com/xap/1.0/"><rdf:Description rdf:about="" xmp:Rating="-1"><dc:subject><rdf:Bag><rdf:li>Hawaii</rdf:li></rdf:Bag></dc:subject></rdf:Description></rdf:RDF>"#;
    fs::write(&raw, []).unwrap();
    fs::write(&jpeg, []).unwrap();
    fs::write(&sidecar, legacy).unwrap();
    fs::write(&xmp, packet).unwrap();
    fs::write(&jpeg_xmp, packet.replace("Hawaii", "JPEG only")).unwrap();
    assert_eq!(
        targets(&raw, FRESH).unwrap().existing.as_slice(),
        std::slice::from_ref(&xmp)
    );
    assert_eq!(targets(&jpeg, FRESH).unwrap().existing, [jpeg_xmp]);
    let preview = reconcile_file(&raw, &sidecar, &xmp, false).pending.unwrap();
    assert_eq!(preview.rating, 0);
    assert!(preview.flag.is_none());
    assert!(preview.keywords.contains(&vec!["Family".to_owned()]));
    assert!(preview.keywords.contains(&vec!["Hawaii".to_owned()]));
    assert_eq!(fs::read_to_string(&sidecar).unwrap(), legacy);
    assert_eq!(fs::read_to_string(&xmp).unwrap(), packet);
    let mut metadata = load_sidecar(&sidecar);
    seed(
        &mut metadata,
        &Meta {
            rating: 4,
            flag: Some(crate::metadata::sidecar::ImageFlag::Reject),
            ..preview
        },
    );
    assert_eq!(metadata.meta.rating, 0);
    assert!(metadata.meta.flag.is_none());
}

#[cfg(test)]
fn test_packet(rating: i32, pick: bool) -> String {
    format!(
        r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmlns:xmpDM="http://ns.adobe.com/xmp/1.0/DynamicMedia/" xmlns:dc="http://purl.org/dc/elements/1.1/"><rdf:Description rdf:about="" xmp:Rating="{rating}" xmpDM:pick="{}"><dc:subject><rdf:Bag><rdf:li>Hawaii</rdf:li></rdf:Bag></dc:subject></rdf:Description></rdf:RDF>"#,
        i32::from(pick)
    )
}

#[cfg(test)]
#[test]
fn positive_rating_and_explicit_clears_survive_preview_and_editor_reconcile() {
    let dir = tempfile::tempdir().unwrap();
    let raw = dir.path().join("IMG.ARW");
    let sidecar = get_primary_sidecar_path(&raw);
    let xmp = dir.path().join("IMG.xmp");
    fs::write(&raw, []).unwrap();
    fs::write(&xmp, test_packet(4, true)).unwrap();
    fs::write(
        &sidecar,
        r#"{"rating":0,"rating_is_explicit":true,"flag_is_explicit":true,"adjustments":null}"#,
    )
    .unwrap();

    let preview = reconcile_file(&raw, &sidecar, &xmp, false).pending.unwrap();
    assert_eq!(preview.rating, 0);
    assert!(preview.flag.is_none());

    fs::write(&sidecar, r#"{"rating":0,"adjustments":null}"#).unwrap();
    let changed = reconcile_file(&raw, &sidecar, &xmp, true);
    assert!(changed.changed);
    let saved = load_sidecar(&sidecar);
    assert_eq!(saved.rating, 4);
    assert_eq!(saved.flag, Some(crate::metadata::sidecar::ImageFlag::Pick));
}

#[cfg(test)]
#[test]
fn dual_sidecars_use_the_newest_file_and_preference_on_ties() {
    let dir = tempfile::tempdir().unwrap();
    let raw = dir.path().join("IMG.ARW");
    let sidecar = get_primary_sidecar_path(&raw);
    let adobe = dir.path().join("IMG.xmp");
    let darktable = dir.path().join("IMG.ARW.xmp");
    fs::write(&raw, []).unwrap();
    fs::write(&sidecar, r#"{"rating":0,"adjustments":null}"#).unwrap();
    fs::write(&adobe, test_packet(2, false)).unwrap();
    fs::write(&darktable, test_packet(4, false)).unwrap();
    let set_time = |path: &Path, time: std::time::SystemTime| {
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(time))
            .unwrap();
    };
    let now = std::time::SystemTime::now();
    set_time(&adobe, now - Duration::from_secs(60));
    set_time(&darktable, now);

    assert_eq!(
        targets(&raw, FRESH).unwrap().existing,
        std::slice::from_ref(&darktable)
    );
    assert_eq!(
        reconcile_file(&raw, &sidecar, &darktable, false)
            .pending
            .unwrap()
            .rating,
        4
    );

    set_time(&adobe, now + Duration::from_secs(60));
    assert_eq!(
        targets(&raw, FRESH).unwrap().existing,
        std::slice::from_ref(&adobe)
    );
    assert_eq!(
        reconcile_file(&raw, &sidecar, &adobe, false)
            .pending
            .unwrap()
            .rating,
        2
    );

    set_time(&adobe, now);
    set_time(&darktable, now);
    rapidroom::TEST_POLICY.with(|policy| {
        policy.set(Some(XmpPolicy {
            darktable_names: true,
            newest_wins: true,
        }))
    });
    assert_eq!(targets(&raw, FRESH).unwrap().existing, [darktable]);
    rapidroom::TEST_POLICY.with(|policy| {
        policy.set(Some(XmpPolicy {
            darktable_names: false,
            newest_wins: true,
        }))
    });
    assert_eq!(targets(&raw, FRESH).unwrap().existing, [adobe]);
    rapidroom::TEST_POLICY.with(|policy| policy.set(None));
}

#[cfg(test)]
#[test]
fn sidecar_writes_and_interleaved_xmp_writes_are_readable_through_the_catalog() {
    let dir = tempfile::tempdir().unwrap();
    let raw = dir.path().join("IMG.ARW");
    let sidecar = get_primary_sidecar_path(&raw);
    let xmp = dir.path().join("IMG.xmp");
    fs::write(&raw, []).unwrap();
    fs::write(
        &sidecar,
        r#"{"rating":1,"rating_is_explicit":true,"tags":["user:Family","user:Beach"],"adjustments":null}"#,
    )
    .unwrap();
    let _catalog = index::rapidroom_tests::catalog_guard();
    crate::metadata::sidecar::update_sidecar_file(&sidecar, |metadata| {
        metadata.rating = 4;
    })
    .unwrap();
    index::flush();
    let file = index::rows::FileRef::of(&raw).unwrap();
    let rating = index::get()
        .unwrap()
        .read(|conn| conn.query_row("SELECT images.rating FROM images JOIN files USING (file_id) JOIN dirs USING (dir_id)
             WHERE root_id = ?1 AND rel_path = ?2 AND files.name = ?3 AND copy_tag = ''",
            [&file.root.id, &file.rel_dir, &file.name], |row| row.get::<_, i64>(0)))
        .unwrap();
    assert_eq!(rating, 4);

    configure(&crate::app::settings::AppSettings {
        enable_xmp_sync: Some(true),
        create_xmp_if_missing: Some(true),
        ..Default::default()
    });
    for _ in 0..8 {
        std::thread::scope(|scope| {
            scope.spawn(|| {
                assert!(write_now(&raw, &sidecar, false));
            });
            scope.spawn(|| {
                let metadata = load_sidecar(&sidecar);
                assert!(rapidroom::sync_metadata_to_xmp(
                    &raw, &sidecar, &metadata, true
                ));
            });
        });
    }
    index::flush();
    let content = fs::read_to_string(&xmp).unwrap();
    rdf::parse(&content).unwrap();
    assert_eq!(rapidroom::extract_xmp_rating(&content), Some(4));
    let tags = extract_xmp_tags(&content);
    assert!(tags.contains(&"Family".to_string()));
    assert!(tags.contains(&"Beach".to_string()));
    let state = index::xmp_state(&xmp).unwrap();
    assert_eq!(state.hash, content_hash(content.as_bytes()));
    assert_eq!(state.base["rating"], 4);
    configure(&crate::app::settings::AppSettings::default());
}
