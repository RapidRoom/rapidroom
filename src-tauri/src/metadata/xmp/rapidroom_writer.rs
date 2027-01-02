use super::super::{
    self as xmp,
    fields::{self, Fields},
    rdf,
};
use super::*;
use crate::catalog::{
    export_keywords,
    index::{self, rows::Stamp},
    keywords::path_key,
};
use crate::library::rapidroom_copy_undo;
use crate::metadata::rapidroom_cleared_texts::keep_untouched;
use crate::metadata::rapidroom_location::{is_removed, keep_removed, repeats_removed};
use crate::metadata::sidecar::{self, Meta};

pub(crate) enum Outcome {
    Done,
    Refused,
    Retry,
}

/// Brings what another program changed in the `.xmp` into an existing `.rrdata` before the user's
/// own edit, so that edit is the newest change (#877). A photo without a `.rrdata` starts from its
/// `.xmp` anyway. Reads nothing when the `.xmp` is still the recorded one.
pub(crate) fn take_in_outside_change(source: &Path, sidecar: &Path) {
    if !xmp::updates_xmp()
        || !xmp::is_shared_sidecar(source, sidecar)
        || !sidecar::has_sidecar(sidecar)
    {
        return;
    }
    let Some(path) = xmp::targets(source, xmp::FRESH).and_then(|mut found| found.existing.pop())
    else {
        return;
    };
    let recorded = Stamp::read(&path).is_none_or(|stamp| {
        index::xmp_state(&path)
            .is_some_and(|state| index::xmp_stamp_matches((state.size, state.mtime), stamp))
    });
    if !recorded {
        xmp::reconcile_file(source, sidecar, &path, true);
    }
}

pub(crate) struct Request<'a> {
    pub snapshot: Option<&'a ImageMetadata>,
    pub create: bool,
    pub rewrite: bool,
    pub culling: XmpCullingUpdate,
    pub retain: &'a dyn Fn(&str) -> bool,
}

pub(crate) fn sync(source: &Path, sidecar: &Path, request: Request<'_>) -> Outcome {
    if !xmp::is_shared_sidecar(source, sidecar)
        || file_ops::ensure_card_writable(source).is_err()
        || file_ops::ensure_card_writable(sidecar).is_err()
    {
        return Outcome::Refused;
    }
    if crate::catalog::lrbridge::carries(source, sidecar, request.rewrite) {
        if let Some(targets) = xmp::targets(source, Duration::ZERO) {
            for path in targets.existing {
                xmp::reconcile_file(source, sidecar, &path, true);
            }
        }
        return Outcome::Done;
    }
    sidecar::with_sidecar_lock(sidecar, || {
        let mut metadata = if sidecar::has_sidecar(sidecar) {
            match sidecar::load_to_write(sidecar) {
                Ok(saved) => saved,
                Err(error) => {
                    log::warn!("Cannot sync {}: {error}", sidecar.display());
                    return Outcome::Refused;
                }
            }
        } else if let Some(snapshot) = request.snapshot {
            snapshot.clone()
        } else {
            return Outcome::Refused;
        };
        if let Some(snapshot) = request.snapshot
            && metadata.rating == 0
            && !metadata.rating_is_explicit
            && snapshot.rating > 0
            && !metadata.flag_is_explicit
        {
            metadata.rating = snapshot.rating;
        }
        write_xmp(source, sidecar, &mut metadata, request)
    })
    .unwrap_or(Outcome::Retry)
}

pub(crate) fn publish(sidecar: &Path, metadata: &ImageMetadata) -> std::io::Result<()> {
    let bytes = sidecar::metadata_bytes_preserving_owned(sidecar, metadata)?;
    file_ops::write_file_atomic_unmerged(sidecar, &bytes)?;
    sidecar::note_rapidroom_sidecar_written(sidecar, metadata);
    Ok(())
}

fn validated<'a>(path: &Path, bytes: &'a [u8]) -> Result<(&'a str, bool), Outcome> {
    let parsed = std::str::from_utf8(bytes).map_err(|e| xmp_dom::Error::Malformed(e.to_string()));
    match parsed.and_then(|content| xmp_dom::validate(content).map(|()| content)) {
        Ok(content) => Ok((content, false)),
        Err(xmp_dom::Error::Unsafe(reason)) => {
            log::error!("XMP write refused: {reason}");
            Err(Outcome::Refused)
        }
        Err(error) => {
            if let Err(backup_error) = backup_malformed_xmp(path, bytes) {
                log::error!("XMP repair refused: backup failed: {backup_error}");
                return Err(Outcome::Refused);
            }
            log::warn!("{error}; original backed up before repair");
            Ok((xmp_dom::SKELETON, true))
        }
    }
}

/// Notes the fields an update blanked in `Meta::cleared`, so a later sync can tell a value the
/// user removed from one that was never there.
pub(crate) fn mark_cleared(before: &Meta, meta: &mut Meta) {
    if meta == before {
        return;
    }
    let was_blank = Fields::blank_names(before);
    let mut cleared = Fields::blank_names(meta)
        .into_iter()
        .filter(|name| !was_blank.contains(name) || before.cleared.iter().any(|c| c == name))
        .map(str::to_string)
        .collect();
    keep_untouched(meta, &mut cleared);
    keep_removed(meta, &mut cleared);
    meta.cleared = cleared;
}

fn is_cleared(name: &str, meta: &Meta, agreed: &SyncBase) -> bool {
    meta.cleared.iter().any(|cleared| cleared == name)
        || match name {
            "gps" => is_removed(meta),
            "rating" => meta.rating_is_explicit || agreed.rating.is_some_and(|r| r != 0),
            "flag" => meta.flag_is_explicit || agreed.rating == Some(-1),
            "label" => agreed.label.as_ref().is_some_and(|label| !label.is_empty()),
            "keywords" => agreed.keywords.as_ref().is_some_and(|k| !k.is_empty()),
            _ => false,
        }
}

/// What the `.xmp` had, without the values that the user cleared here.
pub(crate) fn without_cleared_values(
    source: &Path,
    current: &ImageMetadata,
    recorded: &Meta,
) -> Meta {
    let agreed = xmp::targets(source, xmp::LISTING_TTL)
        .and_then(|found| found.existing.into_iter().next())
        .map(|path| SyncBase::for_xmp(current, &path))
        .unwrap_or_default();
    let mut fields = Fields::from_meta(recorded).to_json();
    if let Some(fields) = fields.as_object_mut() {
        fields.retain(|name, _| !is_cleared(name, &current.meta, &agreed));
    }
    let mut meta = Meta::default();
    Fields::from_json(&fields).apply(&mut meta);
    meta
}

/// The recorded base without the values that `.rrdata` lacks but nobody cleared (#866). Those
/// were left out by whoever wrote the file, so the `.xmp` still holds the only copy.
pub(crate) fn trusted_base(base: &Fields, current: &ImageMetadata, agreed: &SyncBase) -> Fields {
    let meta = &current.meta;
    let mut unset = Fields::from_meta(&Meta::default()).to_json();
    let blank = Fields::blank_names(meta);
    if let Some(fields) = unset.as_object_mut() {
        fields.retain(|name, _| blank.contains(&name.as_str()) && !is_cleared(name, meta, agreed));
    }
    let unset = Fields::from_json(&unset);
    base.overlay(&unset)
}

/// A value the user cleared stays cleared if the `.xmp` was never read and is older.
fn without_cleared(theirs: &Fields, meta: &Meta) -> Fields {
    let mut fields = theirs.to_json();
    if let Some(fields) = fields.as_object_mut() {
        fields.retain(|name, _| !meta.cleared.contains(name));
    }
    let mut fields = Fields::from_json(&fields);
    if is_removed(meta) {
        fields.gps = None;
    }
    fields
}

pub(crate) fn merge(
    path: &Path,
    sidecar: &Path,
    current: &ImageMetadata,
    base: Option<&Fields>,
    theirs: &Fields,
    parsed: &xmp_dom::Metadata,
    request: Option<&Request<'_>>,
) -> Meta {
    let policy = XmpPolicy::current();
    let agreed = SyncBase::for_xmp(current, path);
    let trusted = base.map(|base| trusted_base(base, current, &agreed));
    let base = trusted.as_ref();
    let unread = base.is_none() && agreed == SyncBase::default();
    let uncleared =
        (unread && !is_newer(path, sidecar)).then(|| without_cleared(theirs, &current.meta));
    let mut theirs = uncleared.unwrap_or_else(|| theirs.clone());
    if let Some(Some(gps)) = &theirs.gps
        && repeats_removed(gps, current, sidecar)
    {
        theirs.gps = None;
    }
    let theirs = &theirs;
    let resolution = super::culling::resolve(super::culling::Input {
        base,
        agreement: &agreed,
        current,
        theirs,
        packet_rating: parsed.rating,
        policy: request.map_or(XmpCullingUpdate::All, |request| request.culling),
        direct: request.is_some_and(|request| request.snapshot.is_some()),
        newest_wins: policy.newest_wins,
        xmp_newer: is_newer(path, sidecar),
    });
    let mut merged = resolution.rrdata;
    let mut keywords =
        fields::merge(base.unwrap_or(&Fields::default()), theirs, &current.meta).keywords;
    if request.is_some_and(|r| r.rewrite) && base.is_none_or(|base| base.keywords.is_none()) {
        keywords = None;
    } else if let Some(paths) = &mut keywords {
        let rules = export_keywords::rules();
        paths.0.retain(|path| {
            current.keywords.contains(path)
                || (request.is_none_or(|r| (r.retain)(&user_tag(&path.join("|"))))
                    && rules
                        .as_ref()
                        .is_none_or(|rules| !export_keywords::is_private(path, rules)))
        });
    }
    Fields {
        keywords,
        ..Fields::default()
    }
    .apply(&mut merged);
    if policy.newest_wins
        && let Some(old) = agreed.keywords
    {
        let packet = PacketKeywords::new(parsed);
        let present = packet.keywords();
        merged.keywords.retain(|path| {
            let term = path.join("|");
            !old.contains(&term)
                || (current.keywords.contains(path) && present.contains(&term.as_str()))
        });
    }
    keep_own_keywords(&mut merged, theirs.known_keywords());
    merged
}

/// AI keywords never go into an `.xmp`, so one that is there is the user's own, in that spelling.
/// With the AI mark left on it, the next write would take it out (#1253).
fn keep_own_keywords(meta: &mut Meta, packet: &[Vec<String>]) {
    let own = |path: &[String]| {
        let key = path_key(path);
        packet
            .iter()
            .filter(|own| path_key(own) == key)
            .max_by_key(|own| *own == path)
    };
    let marked = std::mem::take(&mut meta.from_ai);
    let mut keywords: Vec<Vec<String>> = Vec::new();
    for path in std::mem::take(&mut meta.keywords) {
        let path = match own(&path) {
            Some(own) if marked.contains(&path) => own.clone(),
            _ => path,
        };
        if !keywords.contains(&path) {
            keywords.push(path);
        }
    }
    meta.keywords = keywords;
    meta.from_ai = marked;
    meta.from_ai.retain(|path| own(path).is_none());
}

fn write_xmp(
    source: &Path,
    sidecar: &Path,
    metadata: &mut ImageMetadata,
    request: Request<'_>,
) -> Outcome {
    let guard = xmp::lock_xmp(source);
    let policy = XmpPolicy::current();
    let Some(targets) = xmp::targets(source, Duration::ZERO) else {
        return Outcome::Refused;
    };
    let existing = targets.existing.into_iter().next().or_else(|| {
        (!source.exists())
            .then(|| resolve_xmp_path_with(source, policy))
            .flatten()
    });
    if existing.is_none()
        && (!request.create || (request.snapshot.is_none() && Fields::is_blank(&metadata.meta)))
    {
        return Outcome::Refused;
    }
    let path = existing.as_deref().unwrap_or(&targets.new);
    if file_ops::ensure_card_writable(path).is_err() {
        return Outcome::Refused;
    }
    let before = Stamp::read(path);
    if before.is_some() != existing.is_some() {
        xmp::forget_dir(xmp::listing_dir(path));
        return if request.create {
            Outcome::Retry
        } else {
            Outcome::Refused
        };
    }
    let bytes = if existing.is_some() {
        match xmp_dom::read_bytes(path) {
            Ok(bytes) => bytes,
            Err(error) => {
                log::warn!("Cannot read {}: {error}", path.display());
                return match error.kind() {
                    std::io::ErrorKind::InvalidData | std::io::ErrorKind::PermissionDenied => {
                        Outcome::Refused
                    }
                    std::io::ErrorKind::NotFound => {
                        xmp::forget_dir(xmp::listing_dir(path));
                        if request.create {
                            Outcome::Retry
                        } else {
                            Outcome::Refused
                        }
                    }
                    _ => Outcome::Retry,
                };
            }
        }
    } else {
        Vec::new()
    };
    let (content, repaired) = if existing.is_some() {
        match validated(path, &bytes) {
            Ok(packet) => packet,
            Err(outcome) => return outcome,
        }
    } else {
        (xmp_dom::SKELETON, false)
    };
    let Some(doc) = rdf::parse(content) else {
        return Outcome::Refused;
    };
    let parsed = xmp_dom::metadata(content);
    let mut base = Fields::default();
    let mut has_base = false;
    let mut agreed = SyncBase::default();
    let previous = metadata.meta.clone();
    if existing.is_some() && !repaired {
        if let Some(state) = index::xmp_state(path) {
            base = Fields::from_json(&state.base);
            has_base = true;
        }
        agreed = SyncBase::for_xmp(metadata, path);
        let mut known = base.known_keywords().to_vec();
        known.extend(metadata.keywords.iter().cloned());
        let theirs = fields::read(&doc, &base, &known);
        metadata.meta = merge(
            path,
            sidecar,
            metadata,
            has_base.then_some(&base),
            &theirs,
            &parsed,
            Some(&request),
        );
    }
    let Some(rules) = export_keywords::rules() else {
        return Outcome::Retry;
    };
    let updated = fields::patch(
        &doc,
        &metadata.meta,
        &base,
        fields::PatchOptions {
            parsed: &parsed,
            culling: request.culling,
            rewrite: request.rewrite,
            rules: &rules,
        },
    );
    let output = updated.as_deref().unwrap_or(content);
    if xmp_dom::validate(output).is_err() {
        return Outcome::Refused;
    }
    let Some(written) = rdf::parse(output) else {
        return Outcome::Refused;
    };
    let actual = fields::read(&written, &base, &[]);
    if Stamp::read(path) != before {
        xmp::forget_dir(xmp::listing_dir(path));
        return Outcome::Retry;
    }
    if output.as_bytes() != bytes {
        if let Err(error) = rapidroom_copy_undo::write_xmp(source, path, output.as_bytes()) {
            log::warn!("Failed to write {}: {error}", path.display());
            return Outcome::Retry;
        }
        if existing.is_none() {
            note_created(path);
        }
    }
    let Some(after) = Stamp::read(path) else {
        xmp::forget_dir(xmp::listing_dir(path));
        return Outcome::Retry;
    };
    drop(guard);
    let mut changed = previous != metadata.meta;
    if policy.newest_wins {
        let (tags, _) =
            visible_tags_with_rules(&metadata.legacy_tags().unwrap_or_default(), &rules);
        let agreement = agreement_after_write(
            &xmp_dom::metadata(output),
            &tags,
            metadata,
            &agreed,
            &actual,
        )
        .agreed_with(path);
        if agreement != SyncBase::read(metadata) {
            agreement.store(metadata);
            changed = true;
        }
    }
    if changed
        && sidecar.exists()
        && let Err(error) = publish(sidecar, metadata)
    {
        log::warn!("Failed to update {}: {error}", sidecar.display());
        return Outcome::Retry;
    }
    let _guard = xmp::lock_xmp(source);
    if Stamp::read(path) != Some(after) {
        return Outcome::Retry;
    }
    xmp::record(path, after, xmp::content_hash(output.as_bytes()), &actual);
    Outcome::Done
}

pub(crate) fn keyword_order(
    parsed: &xmp_dom::Metadata,
    paths: &[Vec<String>],
    rules: &crate::catalog::keywords::Tree,
    subject: &mut Vec<String>,
    hierarchy: &mut Vec<String>,
) {
    let internal: Vec<_> = parsed
        .hierarchy
        .iter()
        .filter(|path| {
            path.starts_with(DARKTABLE_TAG_PREFIX)
                && !export_keywords::is_private(&sidecar::keyword_path(path), rules)
        })
        .collect();
    for entry in internal {
        hierarchy.push(entry.clone());
        for name in names_in(entry) {
            if parsed.tags.iter().any(|tag| tag == name)
                && !subject.iter().any(|tag| tag == name)
                && !export_keywords::is_private(&[name.to_owned()], rules)
            {
                subject.push(name.to_owned());
            }
        }
    }
    let mut ordered = Vec::new();
    for term in SubjectKeywords::from_metadata(parsed).values {
        if subject.contains(&term) && !ordered.contains(&term) {
            ordered.push(term);
        }
    }
    for path in paths {
        for name in path {
            if subject.contains(name) && !ordered.contains(name) {
                ordered.push(name.clone());
            }
        }
    }
    for term in subject.drain(..) {
        if !ordered.contains(&term) {
            ordered.push(term);
        }
    }
    *subject = ordered;
    hierarchy.retain(|entry| {
        parsed.hierarchy.is_empty()
            || parsed.hierarchy.contains(entry)
            || !parsed.tags.contains(entry)
            || parsed
                .hierarchy
                .iter()
                .any(|old| is_path(old) && names_in(old).any(|name| name == entry))
            || paths
                .iter()
                .any(|path| path.len() > 1 && path.contains(entry))
    });
    hierarchy.sort_by_key(|entry| {
        parsed
            .hierarchy
            .iter()
            .position(|old| old == entry)
            .unwrap_or(usize::MAX)
    });
}
