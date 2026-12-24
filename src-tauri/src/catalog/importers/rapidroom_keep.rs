//! What an import does with a value that is set in RapidRoom and in the other
//! app. By default it stays; `ApplyOptions::use_app_values` takes the other one.

use super::*;
use crate::library::file_ops::is_cloud_placeholder;
use crate::metadata::exif_processing::{read_embedded_rating, resolve_rating};
use crate::metadata::sidecar::Meta;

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
    if places_differ(theirs, ours, |ours| !ours.is_empty()) {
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

fn places_differ(theirs: &Location, ours: &Location, counts: impl Fn(&str) -> bool) -> bool {
    parts(theirs).iter().zip(parts(ours)).any(|(theirs, ours)| {
        let (theirs, ours) = (theirs.trim(), ours.trim());
        !theirs.is_empty() && theirs != ours && counts(ours)
    })
}

/// Stars the camera wrote into the file are not the user's, even where an older
/// version copied them into the sidecar.
fn rating_is_set(ours: &Meta, source: &Path) -> bool {
    ours.rating_is_explicit
        || ours.rating > 0
            && (is_cloud_placeholder(source) || read_embedded_rating(source) != Some(ours.rating))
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
    if ours.gps.is_some() || cleared("gps") {
        fill.gps = None;
    }
    fill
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
    ctx: &Ctx,
    source: &Path,
    metadata: &mut ImageMetadata,
    paths: &HashMap<String, Vec<String>>,
) -> usize {
    let theirs = &work.values;
    let base = work.base.map(|row| &row.value.values);
    match base {
        None if !ctx.use_app_values => {
            let unset = only_unset(theirs, &metadata.meta, source);
            merge_values(&unset, None, metadata, paths)
        }
        Some(base) if ctx.use_app_values => {
            let base = yielding(base, theirs, &metadata.meta);
            merge_values(theirs, Some(&base), metadata, paths)
        }
        base => merge_values(theirs, base, metadata, paths),
    }
}

fn differs(theirs: &Values, ours: &Meta) -> bool {
    let text = |theirs: &str, ours: &str| !theirs.is_empty() && theirs != ours.trim();
    let near = |a: &Gps, b: &Gps| {
        (a.lat - b.lat).abs() < SAME_PLACE
            && (a.lon - b.lon).abs() < SAME_PLACE
            && a.alt.zip(b.alt).is_none_or(|(a, b)| (a - b).abs() < 1.0)
    };
    theirs.rating > 0 && theirs.rating != ours.rating
        || theirs.flag.is_some() && theirs.flag != ours.flag
        || theirs.label.is_some() && label_of(&theirs.label) != label_of(&ours.label)
        || text(&theirs.title, &ours.title)
        || text(&theirs.caption, &ours.caption)
        || text(&theirs.creator, &ours.creator)
        || text(&theirs.copyright, &ours.copyright)
        || theirs.location.as_ref().is_some_and(|theirs| {
            let ours = ours.location.clone().unwrap_or_default();
            places_differ(theirs, &ours, |_| true)
        })
        || theirs
            .gps
            .as_ref()
            .is_some_and(|theirs| ours.gps.as_ref().is_none_or(|ours| !near(theirs, ours)))
}

/// Whether the two choices give this photo different values.
fn is_conflict(work: &Work, ctx: &Ctx, source: &Path, sidecar_path: &Path) -> bool {
    let Ok(mut metadata) = sidecar::try_load(sidecar_path) else {
        return false;
    };
    if !sidecar_path.exists()
        && let Some(recorded) = crate::metadata::xmp::recorded_meta(source, sidecar_path)
    {
        crate::metadata::xmp::seed(&mut metadata, &recorded);
    }
    merge(work, ctx, source, &mut metadata, &HashMap::new());
    differs(&work.values, &metadata.meta)
}

/// Photos for which the import window has to ask.
pub(super) fn conflicts(
    source: &ImportSource,
    ctx: &Ctx,
    roots: &HashMap<String, PathBuf>,
    base: &Base,
) -> usize {
    let by_key: HashMap<&str, &SourceImage> = source
        .images
        .iter()
        .map(|image| (image.key.as_str(), image))
        .collect();
    source
        .images
        .par_iter()
        .filter(|image| {
            let work = Work {
                image,
                values: ctx.values(image),
                base: base.images.get(&image.key),
            };
            if !differs(&work.values, &Meta::default()) {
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
                    let copy = virtual_path(&path.to_string_lossy(), &ctx.copy_tag(&image.key));
                    parse_virtual_path(&copy).1
                }
                None => get_primary_sidecar_path(&path),
            };
            is_conflict(&work, ctx, &path, &sidecar_path)
        })
        .count()
}

#[cfg(test)]
#[path = "rapidroom_keep_tests.rs"]
mod tests;
