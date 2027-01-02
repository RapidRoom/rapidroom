//! What an import does with a value that is set in RapidRoom and in the other
//! app. By default it stays; `ApplyOptions::use_app_values` takes the other one.

use super::*;
use crate::metadata::exif_processing::resolve_rating;
use crate::metadata::rapidroom_location::is_removed;
use crate::metadata::sidecar::Meta;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

/// About one metre, more than the rounding of coordinates stored in an .xmp.
const SAME_PLACE: f64 = 1e-5;

/// Kept values that Lightroom has not received. The bridge compares with them,
/// so a kept value is sent only after it changes in RapidRoom.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
#[serde(default)]
pub(super) struct Kept {
    #[serde(skip_serializing_if = "Option::is_none")]
    rating: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pick: Option<i8>,
    /// Empty: no label.
    #[serde(skip_serializing_if = "Option::is_none")]
    label: Option<String>,
}

impl Kept {
    pub(super) fn is_empty(&self) -> bool {
        *self == Kept::default()
    }

    pub(super) fn over(&self, mut lightroom: PhotoValues) -> PhotoValues {
        if let Some(rating) = self.rating {
            lightroom.rating = rating;
        }
        if let Some(pick) = self.pick {
            lightroom.pick = pick;
        }
        if let Some(label) = &self.label {
            lightroom.label = (!label.is_empty()).then(|| label.clone());
        }
        lightroom
    }
}

fn pick_of(flag: &Option<ImageFlag>) -> i8 {
    match flag {
        Some(ImageFlag::Pick) => 1,
        Some(ImageFlag::Reject) => -1,
        None => 0,
    }
}

fn label_of(label: &Option<String>) -> String {
    label.as_deref().unwrap_or_default().trim().to_lowercase()
}

/// A value stays unsent when the import keeps it. With a catalog that was linked
/// before, a photo that was already imported differs only where it was changed
/// here since, and such a change belongs in Lightroom.
pub(super) fn kept(work: &Work, ctx: &Ctx, source: &Path, ours: &ImageMetadata) -> Kept {
    let before = work.base.map(|row| &row.value.kept);
    let decided_now = work.base.is_none() || !ctx.linked;
    fn unsent<T: PartialEq + Default>(
        ours: T,
        theirs: T,
        before: Option<&T>,
        decided_now: bool,
    ) -> Option<T> {
        let stays = decided_now && theirs != T::default() || before == Some(&ours);
        (ours != theirs && stays).then_some(ours)
    }
    let theirs = &work.values;
    let rating = if ours.meta.rating == theirs.rating {
        theirs.rating
    } else {
        resolve_rating(source, ours)
    };
    Kept {
        rating: unsent(
            rating,
            theirs.rating,
            before.and_then(|b| b.rating.as_ref()),
            decided_now,
        ),
        pick: unsent(
            pick_of(&ours.meta.flag),
            pick_of(&theirs.flag),
            before.and_then(|b| b.pick.as_ref()),
            decided_now,
        ),
        label: unsent(
            label_of(&ours.meta.label),
            label_of(&theirs.label),
            before.and_then(|b| b.label.as_ref()),
            decided_now,
        ),
    }
}

/// Lightroom applied a change. `lightroom` is what the bridge compared with, so
/// a kept value in it says nothing about the catalog.
pub(super) fn pushed(base: &mut PhotoBase, lightroom: &PhotoValues) {
    let kept = &mut base.kept;
    let values = &mut base.values;
    if kept.rating != Some(lightroom.rating) {
        values.rating = lightroom.rating;
        kept.rating = None;
    }
    if kept.pick != Some(lightroom.pick) {
        values.flag = match lightroom.pick.signum() {
            1 => Some(ImageFlag::Pick),
            -1 => Some(ImageFlag::Reject),
            _ => None,
        };
        kept.pick = None;
    }
    if kept.label != Some(label_of(&lightroom.label)) {
        values.label = lightroom.label.clone();
        kept.label = None;
    }
}

fn parts(location: &Location) -> [&String; 5] {
    [
        &location.sublocation,
        &location.city,
        &location.state,
        &location.country,
        &location.country_code,
    ]
}

/// The place with its empty parts filled, or `None` when the two disagree.
fn joined(ours: &Location, theirs: &Location) -> Option<Location> {
    let disagree = parts(ours).iter().zip(parts(theirs)).any(|(ours, theirs)| {
        let (ours, theirs) = (ours.trim(), theirs.trim());
        !ours.is_empty() && !theirs.is_empty() && ours != theirs
    });
    if disagree {
        return None;
    }
    let pick =
        |ours: &String, theirs: &String| if ours.trim().is_empty() { theirs } else { ours }.clone();
    Some(Location {
        sublocation: pick(&ours.sublocation, &theirs.sublocation),
        city: pick(&ours.city, &theirs.city),
        state: pick(&ours.state, &theirs.state),
        country: pick(&ours.country, &theirs.country),
        country_code: pick(&ours.country_code, &theirs.country_code),
    })
}

/// Stars the camera wrote into the file are not the user's, even where an older
/// version copied them into the sidecar.
fn rating_is_set(ours: &Meta, source: &Path) -> bool {
    ours.rating_is_explicit
        || ours.rating > 0 && resolve_rating(source, &ImageMetadata::default()) != ours.rating
}

/// The other app's values without those that would replace one set in RapidRoom.
fn only_unset(theirs: &Values, ours: &Meta, source: &Path) -> Values {
    let cleared = |field: &str| ours.cleared.iter().any(|name| name == field);
    let mut fill = theirs.clone();
    let starred = ours.rating > 0 && theirs.flag == Some(ImageFlag::Reject);
    let rating_set = (starred || theirs.rating > 0 && theirs.rating != ours.rating)
        && (rating_is_set(ours, source) || cleared("rating"));
    if rating_set {
        fill.rating = 0;
    }
    // Stars given in RapidRoom remove a reject, so one from outside contradicts them.
    if ours.flag.is_some() || ours.flag_is_explicit || cleared("flag") || starred && rating_set {
        fill.flag = None;
    }
    if ours.label.is_some() || cleared("label") {
        fill.label = None;
    }
    for (text, ours, field) in [
        (&mut fill.title, &ours.title, "title"),
        (&mut fill.caption, &ours.caption, "caption"),
        (&mut fill.creator, &ours.creator, "creator"),
        (&mut fill.copyright, &ours.copyright, "copyright"),
    ] {
        if !ours.trim().is_empty() || cleared(field) {
            text.clear();
        }
    }
    fill.location = match (&ours.location, &theirs.location) {
        _ if cleared("location") => None,
        (Some(ours), Some(theirs)) => joined(ours, theirs),
        (None, theirs) => theirs.clone(),
        (Some(_), None) => None,
    };
    if ours.gps.is_some() || cleared("gps") || is_removed(ours) {
        fill.gps = None;
    }
    fill
}

fn near(a: &Gps, b: &Gps) -> bool {
    (a.lat - b.lat).abs() < SAME_PLACE
        && (a.lon - b.lon).abs() < SAME_PLACE
        && a.alt.zip(b.alt).is_none_or(|(a, b)| (a - b).abs() < 1.0)
}

/// The other app's values without differences that are none: a value that only
/// looks different, and parts of a place that only RapidRoom has.
fn settled(theirs: &Values, ours: &Meta) -> Values {
    let mut theirs = theirs.clone();
    if label_of(&theirs.label) == label_of(&ours.label) {
        theirs.label = ours.label.clone();
    }
    for (theirs, ours) in [
        (&mut theirs.title, &ours.title),
        (&mut theirs.caption, &ours.caption),
        (&mut theirs.creator, &ours.creator),
        (&mut theirs.copyright, &ours.copyright),
    ] {
        if theirs == ours.trim() {
            *theirs = ours.clone();
        }
    }
    if let (Some(place), Some(ours)) = (&mut theirs.location, &ours.location)
        && let Some(joined) = joined(ours, place)
    {
        *place = joined;
    }
    if let (Some(gps), Some(ours)) = (&mut theirs.gps, &ours.gps)
        && near(gps, ours)
    {
        *gps = ours.clone();
    }
    theirs
}

/// A base with which `merge_values` replaces every value the other app has.
fn yielding(base: &Values, theirs: &Values, ours: &Meta) -> Values {
    fn give<T: PartialEq + Default + Clone>(base: &mut T, theirs: &T, ours: &T) {
        if *theirs != T::default() {
            *base = ours.clone();
        }
    }
    let mut base = base.clone();
    give(&mut base.rating, &theirs.rating, &ours.rating);
    give(&mut base.flag, &theirs.flag, &ours.flag);
    give(&mut base.label, &theirs.label, &ours.label);
    give(&mut base.title, &theirs.title, &ours.title);
    give(&mut base.caption, &theirs.caption, &ours.caption);
    give(&mut base.creator, &theirs.creator, &ours.creator);
    give(&mut base.copyright, &theirs.copyright, &ours.copyright);
    give(&mut base.location, &theirs.location, &ours.location);
    give(&mut base.gps, &theirs.gps, &ours.gps);
    base
}

/// `merge_values` with the choice made in the import window.
pub(super) fn merge(
    work: &Work,
    use_app_values: bool,
    source: &Path,
    metadata: &mut ImageMetadata,
    paths: &HashMap<String, Vec<String>>,
) -> usize {
    let theirs = &work.values;
    let base = work.base.map(|row| &row.value.values);
    if use_app_values {
        let theirs = settled(theirs, &metadata.meta);
        let base = base.map(|base| yielding(base, &theirs, &metadata.meta));
        return merge_values(&theirs, base.as_ref(), metadata, paths);
    }
    match base {
        None => {
            let unset = only_unset(theirs, &metadata.meta, source);
            merge_values(&unset, None, metadata, paths)
        }
        base => merge_values(theirs, base, metadata, paths),
    }
}

/// Whether the two choices give this photo different values.
fn is_conflict(work: &Work, ctx: &Ctx, source: &Path, sidecar_path: &Path) -> bool {
    let loaded = if sidecar_path.exists() {
        sidecar::try_load(sidecar_path)
    } else {
        // The .xmp of a folder that is new to the library has not been read yet.
        crate::metadata::xmp::try_load_shown(source, sidecar_path, false)
    };
    let Ok(loaded) = loaded else {
        return false;
    };
    if ctx.is_time_conflict(work, source, &loaded) {
        return true;
    }
    let meta = loaded.meta;
    let after = |use_app_values| {
        let mut metadata = ImageMetadata {
            meta: meta.clone(),
            ..ImageMetadata::default()
        };
        merge(work, use_app_values, source, &mut metadata, &HashMap::new());
        metadata.meta
    };
    after(false) != after(true)
}

/// Photos for which the import window has to ask, or `None` when stopped.
fn conflicts(
    source: &ImportSource,
    ctx: &Ctx,
    roots: &HashMap<String, PathBuf>,
    base: &Base,
    stopped: &AtomicBool,
) -> Option<usize> {
    let stopped = || stopped.load(Ordering::Relaxed);
    let by_key: HashMap<&str, &SourceImage> = source
        .images
        .iter()
        .map(|image| (image.key.as_str(), image))
        .collect();
    let count = source
        .images
        .par_iter()
        .filter(|image| {
            if stopped() {
                return false;
            }
            let work = Work {
                image,
                values: ctx.values(image),
                base: base.images.get(&image.key),
            };
            // Nothing to read from disk for a photo without values in the other app.
            let mut blank = ImageMetadata::default();
            if merge_values(&work.values, None, &mut blank, &HashMap::new()) == 0
                && work.values.time.is_none()
            {
                return false;
            }
            let master = match &image.master_key {
                Some(key) => by_key.get(key.as_str()).copied(),
                None => Some(*image),
            };
            let Some(path) = master
                .and_then(|master| locate(master, roots, base.images.get(master.key.as_str())))
            else {
                return false;
            };
            let sidecar_path = match &image.master_key {
                Some(_) => {
                    let tag = ctx.copy_tag_at(&image.key, &path, work.base);
                    let copy = virtual_path(&path.to_string_lossy(), &tag);
                    parse_virtual_path(&copy).1
                }
                None => get_primary_sidecar_path(&path),
            };
            is_conflict(&work, ctx, &path, &sidecar_path)
        })
        .count();
    (!stopped()).then_some(count)
}

/// The catalog the preview has just read, so that counting need not read it again.
static READ: Mutex<Option<(SourceApp, PathBuf, ImportSource)>> = Mutex::new(None);
static COUNTS: Mutex<BTreeMap<String, Arc<AtomicBool>>> = Mutex::new(BTreeMap::new());

pub(super) fn remember(app: SourceApp, path: &Path, source: ImportSource) {
    let source = ImportSource {
        develop: None,
        ..source
    };
    *READ.lock().unwrap_or_else(PoisonError::into_inner) = Some((app, path.to_path_buf(), source));
}

fn count(app: SourceApp, path: &Path, stopped: &AtomicBool) -> Result<Option<usize>, String> {
    let read = READ
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take_if(|(known, at, _)| *known == app && at == path);
    let source = match read {
        _ if stopped.load(Ordering::Relaxed) => return Ok(None),
        Some((.., source)) => source,
        None => app.read(path)?,
    };
    let source_id = source_id(path, source.catalog_id.as_deref());
    let base = load_base(&source_id);
    let ctx = Ctx::new(&source, source_id, ApplyOptions::default());
    // This mostly waits for the drive. Its own threads leave the shared ones to the app.
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(std::thread::available_parallelism().map_or(4, |count| count.get()))
        .stack_size(8 * 1024 * 1024)
        .thread_name(|index| format!("import-compare-{index}"))
        .start_handler(|_| crate::decode::image_preload::set_current_thread_background(true))
        .build()
        .map_err(|e| e.to_string())?;
    Ok(pool.install(|| conflicts(&source, &ctx, &root_paths(&source), &base, stopped)))
}

fn stop_flag(id: &str) -> Arc<AtomicBool> {
    COUNTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .entry(id.to_string())
        .or_default()
        .clone()
}

/// Counts for the import window, which chooses `id`. `None` when it stopped the count.
#[tauri::command]
pub async fn import_catalog_conflicts(
    app: SourceApp,
    path: String,
    id: String,
) -> Result<Option<usize>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let counted = count(app, &catalog_path(app, &path), &stop_flag(&id));
        COUNTS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&id);
        counted
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Also before the count has started: the window can close at any time. Without
/// an `id` it only drops the catalog of a preview that nobody waits for.
#[tauri::command]
pub fn import_catalog_stop_counting(id: Option<String>) {
    if let Some(id) = id {
        stop_flag(&id).store(true, Ordering::Relaxed);
    }
    READ.lock().unwrap_or_else(PoisonError::into_inner).take();
}

#[cfg(test)]
#[path = "rapidroom_keep_tests.rs"]
mod tests;
