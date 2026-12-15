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
    let empty = Fields::default();
    let base = base.unwrap_or(&empty);
    let mut changes = fields::merge(base, theirs, &current.meta);
    let ours = exported(base, &current.meta);
    let local_rating = direct
        && policy.writes_rating()
        && match base.rating {
            Some(_) => ours.rating != base.rating,
            None => current.rating_is_explicit,
        };
    let local_flag = direct
        && policy.writes_rating()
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
    let mut rrdata = current.meta.clone();
    changes.apply(&mut rrdata);

    let packet_rating = packet_rating.map_or(0, i16::from);
    let base_rating = signed_rating(base).or(agreement.rating);
    if newest_wins
        && policy.writes_rating()
        && let Some(agreed) = base_rating
    {
        let ours_rating = if signed_rating(base).is_some() {
            signed_rating(&ours).unwrap_or(0)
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
                    Some(_) => theirs.flag != base.flag,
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
            if packet_rating == -1 {
                rrdata.flag = current.flag;
                rrdata.flag_is_explicit = current.flag_is_explicit;
            }
        }
    }
    if newest_wins && !matches!(policy, XmpCullingUpdate::Preserve) {
        let agreed = base
            .label
            .as_ref()
            .map(|label| label.clone().unwrap_or_default())
            .or_else(|| agreement.label.clone())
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
        rating: signed_rating(&xmp),
        label: xmp
            .label
            .as_ref()
            .map(|label| label.clone().unwrap_or_default()),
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
