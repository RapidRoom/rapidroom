use super::{SyncBase, XmpCullingUpdate, rapidroom_rating, xmp_wins};
use crate::metadata::sidecar::{ImageFlag, ImageMetadata, Meta};
use crate::metadata::xmp::fields::{self, Fields};

pub(crate) struct Input<'a> {
    pub base: Option<&'a Fields>,
    pub agreement: &'a SyncBase,
    pub current: &'a ImageMetadata,
    pub theirs: &'a Fields,
    pub packet_rating: Option<i8>,
    pub policy: XmpCullingUpdate,
    pub direct: bool,
    pub newest_wins: bool,
    pub xmp_newer: bool,
}

pub(crate) struct Resolution {
    pub rrdata: Meta,
    pub xmp: Fields,
    pub new_base: SyncBase,
}

fn exported(base: &Fields, meta: &Meta) -> Fields {
    let mut fields = Fields::from_meta(meta);
    if meta.flag == Some(ImageFlag::Reject)
        && (base.flag != fields.flag || base.rating.unwrap_or_default() == 0)
    {
        fields.rating = Some(0);
    }
    fields
}

fn signed_rating(fields: &Fields) -> Option<i16> {
    fields.rating.map(|rating| {
        if rating == 0 && fields.flag == Some(Some(ImageFlag::Reject)) {
            -1
        } else {
            i16::from(rating)
        }
    })
}

fn normalize_label(label: Option<String>) -> Option<String> {
    label
        .map(|label| label.to_lowercase())
        .filter(|label| !label.is_empty())
}

pub(crate) fn resolve(input: Input<'_>) -> Resolution {
    let Input {
        base,
        agreement,
        current,
        theirs,
        packet_rating,
        policy,
        direct,
        newest_wins,
        xmp_newer,
    } = input;
    let has_base = base.is_some();
    let empty = Fields::default();
    let normalized_base;
    // A recorded packet that omits xmp:Rating, xmpDM:pick or xmp:Label recorded
    // "unrated", "no flag" and "no label" (RapidRoom's own writer omits them), so
    // compare against those values rather than "unknown". No base (first start,
    // 2.5/2.6 data without xmp_state) keeps the unknown semantics.
    let base = match base {
        Some(base) => {
            normalized_base = Fields {
                rating: base.rating.or(Some(0)),
                flag: base.flag.or(Some(None)),
                label: base.label.clone().or(Some(None)),
                ..base.clone()
            };
            &normalized_base
        }
        None => &empty,
    };
    // An omitted xmpDM:pick in the current packet also means "no flag".
    let their_flag = theirs.flag.or(Some(None));
    let mut changes = fields::merge(base, theirs, &current.meta);
    let ours = exported(base, &current.meta);
    let local_rating = direct
        && policy.writes_rating()
        && match base.rating {
            Some(_) => ours.rating != base.rating,
            None => current.rating_is_explicit,
        };
    let local_flag = policy.writes_rating()
        && match base.flag {
            Some(_) => {
                ours.flag != base.flag
                    && (current.flag_is_explicit || changes.flag != Some(Some(ImageFlag::Pick)))
            }
            None => current.flag_is_explicit,
        };
    if local_rating {
        changes.rating = None;
        if packet_rating == Some(-1) && !local_flag {
            changes.flag = None;
        }
    }
    if local_flag {
        changes.flag = None;
        if packet_rating == Some(-1) && !local_rating {
            changes.rating = None;
        }
    }
    let label_edit = direct
        && match policy {
            XmpCullingUpdate::Label | XmpCullingUpdate::AllWithLabelEdit => true,
            XmpCullingUpdate::All => base.label.is_some() && ours.label != base.label,
            XmpCullingUpdate::Preserve => false,
        };
    if label_edit {
        changes.label = None;
    }
    let external_flag_change = changes.flag;
    changes.keywords = None;
    let mut rrdata = current.meta.clone();
    changes.apply(&mut rrdata);

    let packet_rating = packet_rating.map_or(0, i16::from);
    let base_rating = signed_rating(base)
        .or_else(|| has_base.then_some(0))
        .or(agreement.rating);
    if newest_wins
        && policy.writes_rating()
        && let Some(agreed) = base_rating
    {
        let ours_rating = if has_base {
            signed_rating(&ours).unwrap_or(0)
        } else if agreed > 0 && current.flag == Some(ImageFlag::Reject) {
            i16::from(current.rating)
        } else {
            rapidroom_rating(current).unwrap_or(0)
        };
        let flag_conflicts_with_reject = local_flag && packet_rating == -1 && ours_rating == agreed;
        if xmp_wins(&packet_rating, &ours_rating, &agreed, xmp_newer)
            && (!flag_conflicts_with_reject || xmp_newer)
        {
            if packet_rating == -1 {
                rrdata.flag = Some(ImageFlag::Reject);
                rrdata.flag_is_explicit = true;
            } else {
                rrdata.rating = theirs.rating.unwrap_or_default();
                rrdata.rating_is_explicit = true;
                let external_flag = match base.flag {
                    Some(_) => their_flag != base.flag,
                    None => external_flag_change.is_some(),
                };
                if ours_rating == -1 && rrdata.flag == Some(ImageFlag::Reject) {
                    rrdata.flag = None;
                }
                if !(local_flag && !external_flag && ours_rating != -1)
                    && let Some(flag) = theirs.flag
                {
                    rrdata.flag = flag;
                }
            }
        } else {
            rrdata.rating = current.rating;
            rrdata.rating_is_explicit = current.rating_is_explicit;
            if packet_rating == -1 || ours_rating == -1 || local_flag {
                rrdata.flag = current.flag;
                rrdata.flag_is_explicit = current.flag_is_explicit;
            }
        }
    }
    let agreed_flag = base.flag.or_else(|| has_base.then_some(None));
    if newest_wins
        && policy.writes_rating()
        && packet_rating >= 0
        && agreed_flag.is_some()
        && ours.flag != agreed_flag
        && their_flag != agreed_flag
        && their_flag != ours.flag
    {
        if xmp_wins(&their_flag, &ours.flag, &agreed_flag, xmp_newer) {
            rrdata.flag = their_flag.flatten();
        } else {
            rrdata.flag = current.flag;
            rrdata.flag_is_explicit = current.flag_is_explicit;
        }
    }
    if newest_wins && !matches!(policy, XmpCullingUpdate::Preserve) {
        let agreed = if has_base {
            Some(base.label.clone().flatten().unwrap_or_default())
        } else {
            agreement.label.clone()
        }
        .map(|label| label.to_lowercase());
        if let Some(agreed) = agreed {
            let external = theirs
                .label
                .clone()
                .flatten()
                .unwrap_or_default()
                .to_lowercase();
            let local = current.label.clone().unwrap_or_default().to_lowercase();
            rrdata.label = if xmp_wins(&external, &local, &agreed, xmp_newer) {
                normalize_label(Some(external))
            } else {
                current.label.clone()
            };
        }
    }

    let mut xmp = match policy {
        XmpCullingUpdate::Preserve => Fields {
            rating: theirs.rating,
            flag: theirs.flag,
            label: theirs.label.clone(),
            ..Fields::default()
        },
        XmpCullingUpdate::Label => Fields {
            rating: theirs.rating,
            flag: theirs.flag,
            label: Some(normalize_label(rrdata.label.clone())),
            ..Fields::default()
        },
        XmpCullingUpdate::All | XmpCullingUpdate::AllWithLabelEdit => {
            let exported = exported(theirs, &rrdata);
            Fields {
                rating: exported.rating,
                flag: exported.flag,
                label: exported.label,
                ..Fields::default()
            }
        }
    };
    xmp.label = xmp.label.map(normalize_label);
    let new_base = SyncBase {
        file: None,
        keywords: None,
        rating: Some(signed_rating(&xmp).unwrap_or(0)),
        label: Some(xmp.label.clone().flatten().unwrap_or_default()),
    };
    Resolution {
        rrdata,
        xmp,
        new_base,
    }
}

#[cfg(test)]
#[path = "rapidroom_culling_tests.rs"]
mod tests;
