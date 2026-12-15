use super::super::{
    self as xmp,
    fields::{self, Fields},
    rdf,
};
use super::*;
use crate::catalog::{
    export_keywords,
    index::{self, rows::Stamp},
};
use crate::metadata::sidecar::{self, Meta};

pub(crate) enum Outcome {
    Done,
    Refused,
    Retry,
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
    if crate::catalog::lrbridge::carries(source) {
        if let Some(targets) = xmp::targets(source, Duration::ZERO) {
            for path in targets.existing {
                xmp::reconcile_file(source, sidecar, &path, true);
            }
        }
        return Outcome::Done;
    }
    sidecar::with_sidecar_lock(sidecar, || {
        let mut metadata = if sidecar.exists() {
            match sidecar::try_load(sidecar) {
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

pub(crate) fn merge(
    path: &Path,
    sidecar: &Path,
    current: &ImageMetadata,
    base: &Fields,
    theirs: &Fields,
    parsed: &xmp_dom::Metadata,
    request: Option<&Request<'_>>,
) -> Meta {
    let mut changes = fields::merge(base, theirs, &current.meta);
    if let Some(request) = request.filter(|r| r.snapshot.is_some()) {
        // Without a base, fields::merge already protects non-default values and
        // explicit clears. Compare synced values as written (a reject hides stars).
        let ours = base.written(&current.meta);
        if request.culling.writes_rating() {
            let local_rating = match base.rating {
                Some(_) => ours.rating != base.rating,
                None => current.rating_is_explicit,
            };
            if local_rating {
                changes.rating = None;
                // A reject encoded by the losing rating is part of that edit.
                // An independent pick field alongside positive stars still merges.
                if parsed.rating == Some(XMP_REJECTED_RATING) && current.rating > 0 {
                    changes.flag = None;
                }
            }
            if base.flag.is_some()
                && ours.flag != base.flag
                && (current.flag_is_explicit || changes.flag != Some(Some(ImageFlag::Pick)))
            {
                changes.flag = None;
            }
        }
        let label_edit = match request.culling {
            XmpCullingUpdate::Label | XmpCullingUpdate::AllWithLabelEdit => true,
            XmpCullingUpdate::All => base.label.is_some() && ours.label != base.label,
            XmpCullingUpdate::Preserve => false,
        };
        if label_edit {
            changes.label = None;
        }
    }
    if request.is_some_and(|r| r.rewrite) && base.keywords.is_none() {
        changes.keywords = None;
    } else if let Some(paths) = &mut changes.keywords {
        let rules = export_keywords::rules();
        paths.0.retain(|path| {
            current.keywords.contains(path)
                || (request.is_none_or(|r| (r.retain)(&user_tag(&path.join("|"))))
                    && rules
                        .as_ref()
                        .is_none_or(|rules| !export_keywords::is_private(path, rules)))
        });
    }
    let mut merged = current.meta.clone();
    changes.apply(&mut merged);
    if XmpPolicy::current().newest_wins {
        let agreed = SyncBase::for_xmp(current, path);
        let newer = is_newer(path, sidecar);
        if let Some(rating) = agreed.rating {
            let packet_rating = parsed.rating.map_or(0, i16::from);
            let ours = rapidroom_rating(current).unwrap_or(0);
            if xmp_wins(&packet_rating, &ours, &rating, newer) {
                let mut imported = current.clone();
                apply_xmp_rating(&mut imported, packet_rating);
                merged.rating = imported.rating;
                merged.rating_is_explicit = imported.rating_is_explicit;
                merged.flag = theirs.flag.unwrap_or(imported.flag);
                merged.flag_is_explicit = imported.flag_is_explicit;
            } else {
                merged.rating = current.rating;
                // Only a losing rating edit loses its flag too. A flag-only
                // change still goes through the ordinary field merge.
                if packet_rating != rating && packet_rating != ours {
                    merged.flag = current.flag;
                }
            }
        }
        if let Some(label) = agreed.label {
            let theirs = packet_label(parsed).unwrap_or_default();
            let ours = xmp_label_of(&current.legacy_tags().unwrap_or_default());
            merged.label = if xmp_wins(&theirs, &ours, &label, newer) {
                (!theirs.is_empty()).then(|| theirs.to_lowercase())
            } else {
                current.label.clone()
            };
        }
        if let Some(old) = agreed.keywords {
            let packet = PacketKeywords::new(parsed);
            let present = packet.keywords();
            merged.keywords.retain(|path| {
                let term = path.join("|");
                !old.contains(&term)
                    || (current.keywords.contains(path) && present.contains(&term.as_str()))
            });
        }
    }
    merged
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
    let mut agreed = SyncBase::default();
    let previous = metadata.meta.clone();
    if existing.is_some() && !repaired {
        if let Some(state) = index::xmp_state(path) {
            base = Fields::from_json(&state.base);
        }
        agreed = SyncBase::for_xmp(metadata, path);
        let mut known = base.known_keywords().to_vec();
        known.extend(metadata.keywords.iter().cloned());
        let theirs = fields::read(&doc, &base, &known);
        metadata.meta = merge(
            path,
            sidecar,
            metadata,
            &base,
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
        if let Err(error) = file_ops::write_file_atomic(path, output.as_bytes()) {
            log::warn!("Failed to write {}: {error}", path.display());
            return Outcome::Retry;
        }
        if existing.is_none() {
            xmp::forget_dir(xmp::listing_dir(path));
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
        let agreement = agreement_after_write(&xmp_dom::metadata(output), &tags, metadata, &agreed)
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
