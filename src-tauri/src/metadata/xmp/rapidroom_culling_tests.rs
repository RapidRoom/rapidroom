use super::*;
use crate::metadata::sidecar::ImageFlag;

#[derive(Clone, Debug, PartialEq)]
struct Value {
    rating: i16,
    flag: Option<ImageFlag>,
    label: Option<String>,
}

fn v(rating: i16, flag: Option<ImageFlag>, label: Option<&str>) -> Value {
    Value {
        rating,
        flag,
        label: label.map(str::to_owned),
    }
}

const NONE: Option<ImageFlag> = None;
const PICK: Option<ImageFlag> = Some(ImageFlag::Pick);
const REJECT: Option<ImageFlag> = Some(ImageFlag::Reject);

struct Case {
    id: u8,
    base: Option<Value>,
    current: Value,
    theirs: Value,
    expected_rrdata: Value,
    expected_xmp: Value,
    policy: XmpCullingUpdate,
    rating_explicit: bool,
    flag_explicit: bool,
    newest_wins: bool,
    xmp_newer: bool,
    direct: bool,
    omit_base_rating: bool,
    omit_base_label: bool,
    omit_base_flag: bool,
    omit_their_rating: bool,
    omit_their_label: bool,
    omit_their_flag: bool,
    agreement: Option<SyncBase>,
}

fn case(
    id: u8,
    base: Option<Value>,
    current: Value,
    theirs: Value,
    expected_rrdata: Value,
    expected_xmp: Value,
    policy: XmpCullingUpdate,
) -> Case {
    Case {
        id,
        base,
        current,
        theirs,
        expected_rrdata,
        expected_xmp,
        policy,
        rating_explicit: false,
        flag_explicit: false,
        newest_wins: false,
        xmp_newer: false,
        direct: true,
        omit_base_rating: false,
        omit_base_label: false,
        omit_base_flag: false,
        omit_their_rating: false,
        omit_their_label: false,
        omit_their_flag: false,
        agreement: None,
    }
}

fn newest(
    id: u8,
    base: Value,
    current: Value,
    theirs: Value,
    expected: Value,
    newer: bool,
) -> Case {
    Case {
        base: Some(base),
        newest_wins: true,
        xmp_newer: newer,
        expected_rrdata: expected.clone(),
        expected_xmp: expected.clone(),
        ..case(
            id,
            None,
            current,
            theirs,
            expected.clone(),
            expected,
            XmpCullingUpdate::All,
        )
    }
}

fn fields(value: Value) -> Fields {
    Fields {
        rating: Some(value.rating.clamp(0, 5) as u8),
        flag: Some(if value.rating == -1 {
            Some(ImageFlag::Reject)
        } else {
            value.flag
        }),
        label: Some(value.label),
        ..Fields::default()
    }
}

fn packet_value(fields: &Fields) -> Value {
    Value {
        rating: signed_rating(fields).unwrap_or_default(),
        flag: fields.flag.flatten(),
        label: fields.label.clone().flatten(),
    }
}

fn rrdata_value(meta: &Meta) -> Value {
    Value {
        rating: i16::from(meta.rating),
        flag: meta.flag,
        label: meta.label.clone(),
    }
}

fn resolve_case(case: &Case) -> Resolution {
    let mut base = case.base.clone().map(fields);
    if let Some(base) = &mut base {
        if case.omit_base_rating {
            base.rating = None;
        }
        if case.omit_base_label {
            base.label = None;
        }
        if case.omit_base_flag {
            base.flag = None;
        }
    }
    let mut theirs = fields(case.theirs.clone());
    if case.omit_their_rating {
        theirs.rating = None;
    }
    if case.omit_their_label {
        theirs.label = None;
    }
    if case.omit_their_flag {
        theirs.flag = None;
    }
    let agreement = case.agreement.clone().unwrap_or_default();
    let mut current = ImageMetadata::default();
    current.meta.rating = case.current.rating.clamp(0, 5) as u8;
    current.meta.flag = case.current.flag;
    current.meta.label = case.current.label.clone();
    current.rating_is_explicit = case.rating_explicit;
    current.flag_is_explicit = case.flag_explicit;
    resolve(Input {
        base: base.as_ref(),
        agreement: &agreement,
        current: &current,
        theirs: &theirs,
        packet_rating: (!case.omit_their_rating).then_some(case.theirs.rating as i8),
        policy: case.policy,
        direct: case.direct,
        newest_wins: case.newest_wins,
        xmp_newer: case.xmp_newer,
    })
}

fn assert_case(case: &Case) -> Resolution {
    let resolved = resolve_case(case);
    assert_eq!(
        rrdata_value(&resolved.rrdata),
        case.expected_rrdata,
        "row {} RRData",
        case.id
    );
    assert_eq!(
        packet_value(&resolved.xmp),
        case.expected_xmp,
        "row {} XMP",
        case.id
    );
    assert_eq!(
        resolved.new_base.rating,
        Some(case.expected_xmp.rating),
        "row {} base rating",
        case.id
    );
    assert_eq!(
        resolved.new_base.label.as_deref(),
        Some(case.expected_xmp.label.as_deref().unwrap_or("")),
        "row {} base label",
        case.id
    );
    resolved
}

#[test]
fn every_documented_culling_rule() {
    use XmpCullingUpdate::{All, AllWithLabelEdit, Label, Preserve};
    let cases = vec![
        case(
            1,
            None,
            v(0, NONE, None),
            v(0, NONE, None),
            v(0, NONE, None),
            v(0, NONE, None),
            All,
        ),
        case(
            2,
            None,
            v(0, NONE, None),
            v(4, NONE, None),
            v(4, NONE, None),
            v(4, NONE, None),
            All,
        ),
        case(
            3,
            None,
            v(0, NONE, None),
            v(-1, REJECT, None),
            v(0, REJECT, None),
            v(-1, REJECT, None),
            All,
        ),
        case(
            4,
            None,
            v(0, NONE, None),
            v(5, REJECT, None),
            v(5, REJECT, None),
            v(5, REJECT, None),
            All,
        ),
        Case {
            rating_explicit: true,
            ..case(
                5,
                None,
                v(5, NONE, None),
                v(0, NONE, None),
                v(5, NONE, None),
                v(5, NONE, None),
                All,
            )
        },
        Case {
            rating_explicit: true,
            ..case(
                6,
                None,
                v(5, NONE, None),
                v(0, PICK, Some("green")),
                v(5, PICK, Some("green")),
                v(5, PICK, Some("green")),
                All,
            )
        },
        Case {
            rating_explicit: true,
            ..case(
                7,
                None,
                v(5, NONE, None),
                v(-1, REJECT, None),
                v(5, NONE, None),
                v(5, NONE, None),
                All,
            )
        },
        Case {
            rating_explicit: true,
            ..case(
                8,
                None,
                v(0, NONE, None),
                v(-1, REJECT, None),
                v(0, NONE, None),
                v(0, NONE, None),
                All,
            )
        },
        Case {
            flag_explicit: true,
            ..case(
                9,
                None,
                v(3, PICK, None),
                v(-1, REJECT, None),
                v(3, PICK, None),
                v(3, PICK, None),
                All,
            )
        },
        Case {
            flag_explicit: true,
            ..case(
                10,
                None,
                v(3, NONE, None),
                v(-1, REJECT, None),
                v(3, NONE, None),
                v(3, NONE, None),
                All,
            )
        },
        case(
            11,
            None,
            v(0, NONE, None),
            v(0, NONE, Some("green")),
            v(0, NONE, Some("green")),
            v(0, NONE, Some("green")),
            All,
        ),
        case(
            12,
            None,
            v(0, NONE, None),
            v(0, NONE, Some("green")),
            v(0, NONE, None),
            v(0, NONE, None),
            AllWithLabelEdit,
        ),
        case(
            13,
            None,
            v(0, NONE, Some("blue")),
            v(4, PICK, Some("red")),
            v(4, PICK, Some("blue")),
            v(4, PICK, Some("blue")),
            Label,
        ),
        Case {
            rating_explicit: true,
            ..case(
                14,
                None,
                v(5, NONE, None),
                v(2, NONE, None),
                v(5, NONE, None),
                v(2, NONE, None),
                Preserve,
            )
        },
        case(
            15,
            None,
            v(0, NONE, None),
            v(4, PICK, Some("green")),
            v(4, PICK, Some("green")),
            v(4, PICK, Some("green")),
            Preserve,
        ),
        case(
            16,
            None,
            v(0, NONE, None),
            v(0, NONE, Some("green")),
            v(0, NONE, None),
            v(0, NONE, None),
            Label,
        ),
        case(
            17,
            Some(v(3, NONE, None)),
            v(3, NONE, None),
            v(3, NONE, None),
            v(3, NONE, None),
            v(3, NONE, None),
            All,
        ),
        case(
            18,
            Some(v(3, NONE, Some("red"))),
            v(3, NONE, Some("red")),
            v(5, PICK, Some("green")),
            v(5, PICK, Some("green")),
            v(5, PICK, Some("green")),
            All,
        ),
        Case {
            rating_explicit: true,
            ..case(
                19,
                Some(v(3, NONE, None)),
                v(5, NONE, None),
                v(-1, REJECT, None),
                v(5, NONE, None),
                v(5, NONE, None),
                All,
            )
        },
        Case {
            rating_explicit: true,
            ..case(
                20,
                Some(v(3, NONE, None)),
                v(0, NONE, None),
                v(-1, REJECT, None),
                v(0, NONE, None),
                v(0, NONE, None),
                All,
            )
        },
        Case {
            flag_explicit: true,
            ..case(
                21,
                Some(v(3, NONE, None)),
                v(3, PICK, None),
                v(-1, REJECT, None),
                v(3, PICK, None),
                v(3, PICK, None),
                All,
            )
        },
        Case {
            flag_explicit: true,
            ..case(
                22,
                Some(v(3, PICK, None)),
                v(3, NONE, None),
                v(-1, REJECT, None),
                v(3, NONE, None),
                v(3, NONE, None),
                All,
            )
        },
        Case {
            rating_explicit: true,
            ..case(
                23,
                Some(v(3, NONE, None)),
                v(5, NONE, None),
                v(4, REJECT, None),
                v(5, REJECT, None),
                v(5, REJECT, None),
                All,
            )
        },
        case(
            24,
            Some(v(-1, REJECT, None)),
            v(5, REJECT, None),
            v(4, NONE, None),
            v(4, NONE, None),
            v(4, NONE, None),
            All,
        ),
        case(
            25,
            Some(v(3, NONE, Some("red"))),
            v(3, NONE, Some("blue")),
            v(4, PICK, Some("green")),
            v(4, PICK, Some("blue")),
            v(4, PICK, Some("blue")),
            Label,
        ),
        case(
            26,
            Some(v(3, NONE, Some("red"))),
            v(3, NONE, Some("red")),
            v(5, REJECT, Some("green")),
            v(5, REJECT, Some("green")),
            v(5, REJECT, Some("green")),
            All,
        ),
        Case {
            rating_explicit: true,
            ..case(
                27,
                Some(v(3, NONE, Some("red"))),
                v(5, NONE, Some("blue")),
                v(4, PICK, Some("green")),
                v(4, PICK, Some("green")),
                v(4, PICK, Some("green")),
                Preserve,
            )
        },
        case(
            28,
            Some(v(3, NONE, Some("red"))),
            v(3, NONE, None),
            v(3, NONE, Some("red")),
            v(3, NONE, None),
            v(3, NONE, None),
            All,
        ),
        newest(
            29,
            v(3, NONE, None),
            v(3, NONE, None),
            v(4, NONE, None),
            v(4, NONE, None),
            false,
        ),
        Case {
            rating_explicit: true,
            ..newest(
                30,
                v(3, NONE, None),
                v(5, NONE, None),
                v(1, NONE, None),
                v(5, NONE, None),
                false,
            )
        },
        Case {
            rating_explicit: true,
            ..newest(
                31,
                v(3, NONE, None),
                v(4, NONE, None),
                v(5, PICK, None),
                v(5, PICK, None),
                true,
            )
        },
        Case {
            rating_explicit: true,
            ..newest(
                32,
                v(3, NONE, None),
                v(5, NONE, None),
                v(-1, REJECT, None),
                v(5, NONE, None),
                false,
            )
        },
        Case {
            rating_explicit: true,
            expected_rrdata: v(4, REJECT, None),
            expected_xmp: v(-1, REJECT, None),
            ..newest(
                33,
                v(3, NONE, None),
                v(4, NONE, None),
                v(-1, REJECT, None),
                v(4, REJECT, None),
                true,
            )
        },
        newest(
            34,
            v(3, NONE, None),
            v(3, NONE, None),
            v(3, PICK, None),
            v(3, PICK, None),
            false,
        ),
        Case {
            rating_explicit: true,
            ..newest(
                35,
                v(3, NONE, None),
                v(5, NONE, None),
                v(3, PICK, None),
                v(5, PICK, None),
                false,
            )
        },
        Case {
            flag_explicit: true,
            ..newest(
                36,
                v(3, NONE, None),
                v(3, PICK, None),
                v(4, NONE, None),
                v(4, PICK, None),
                false,
            )
        },
        Case {
            flag_explicit: true,
            ..newest(
                37,
                v(3, PICK, None),
                v(3, NONE, None),
                v(4, PICK, None),
                v(4, NONE, None),
                false,
            )
        },
        Case {
            flag_explicit: true,
            ..newest(
                38,
                v(3, NONE, None),
                v(3, PICK, None),
                v(-1, REJECT, None),
                v(3, PICK, None),
                false,
            )
        },
        Case {
            flag_explicit: true,
            expected_rrdata: v(3, REJECT, None),
            expected_xmp: v(-1, REJECT, None),
            ..newest(
                39,
                v(3, NONE, None),
                v(3, PICK, None),
                v(-1, REJECT, None),
                v(3, REJECT, None),
                true,
            )
        },
        newest(
            40,
            v(3, NONE, None),
            v(3, NONE, None),
            v(5, REJECT, None),
            v(5, REJECT, None),
            true,
        ),
        Case {
            policy: Label,
            ..newest(
                41,
                v(3, NONE, Some("red")),
                v(3, NONE, Some("blue")),
                v(4, NONE, Some("green")),
                v(4, NONE, Some("blue")),
                false,
            )
        },
        Case {
            policy: Preserve,
            rating_explicit: true,
            ..newest(
                42,
                v(3, NONE, None),
                v(5, NONE, None),
                v(4, NONE, None),
                v(4, NONE, None),
                false,
            )
        },
        Case {
            newest_wins: true,
            ..case(
                43,
                None,
                v(0, NONE, None),
                v(4, PICK, Some("green")),
                v(4, PICK, Some("green")),
                v(4, PICK, Some("green")),
                All,
            )
        },
        Case {
            policy: AllWithLabelEdit,
            ..newest(
                44,
                v(3, NONE, Some("red")),
                v(3, NONE, Some("blue")),
                v(3, NONE, Some("green")),
                v(3, NONE, Some("green")),
                true,
            )
        },
        Case {
            policy: Label,
            ..newest(
                45,
                v(3, NONE, Some("red")),
                v(3, NONE, Some("blue")),
                v(3, NONE, Some("green")),
                v(3, NONE, Some("green")),
                true,
            )
        },
        Case {
            rating_explicit: true,
            ..newest(
                46,
                v(3, REJECT, None),
                v(5, REJECT, None),
                v(2, REJECT, None),
                v(5, REJECT, None),
                false,
            )
        },
        Case {
            flag_explicit: true,
            ..newest(
                47,
                v(3, NONE, None),
                v(3, PICK, None),
                v(3, REJECT, None),
                v(3, REJECT, None),
                true,
            )
        },
        Case {
            flag_explicit: true,
            ..newest(
                48,
                v(3, NONE, None),
                v(3, PICK, None),
                v(3, REJECT, None),
                v(3, PICK, None),
                false,
            )
        },
        Case {
            flag_explicit: true,
            direct: false,
            ..newest(
                49,
                v(3, NONE, None),
                v(3, PICK, None),
                v(3, REJECT, None),
                v(3, REJECT, None),
                true,
            )
        },
        Case {
            flag_explicit: true,
            direct: false,
            ..newest(
                50,
                v(3, NONE, None),
                v(3, PICK, None),
                v(3, REJECT, None),
                v(3, PICK, None),
                false,
            )
        },
        Case {
            flag_explicit: true,
            direct: false,
            ..newest(
                51,
                v(3, NONE, None),
                v(3, PICK, None),
                v(4, NONE, None),
                v(4, PICK, None),
                true,
            )
        },
        Case {
            flag_explicit: true,
            direct: false,
            expected_rrdata: v(5, REJECT, None),
            expected_xmp: v(-1, REJECT, None),
            ..newest(
                52,
                v(3, NONE, None),
                v(5, REJECT, None),
                v(4, PICK, None),
                v(5, REJECT, None),
                false,
            )
        },
        Case {
            flag_explicit: true,
            expected_xmp: v(-1, REJECT, None),
            ..case(
                53,
                Some(v(3, NONE, None)),
                v(5, REJECT, None),
                v(4, PICK, None),
                v(5, REJECT, None),
                v(5, REJECT, None),
                All,
            )
        },
        Case {
            flag_explicit: true,
            ..newest(
                54,
                v(3, NONE, None),
                v(5, REJECT, None),
                v(4, PICK, None),
                v(4, PICK, None),
                true,
            )
        },
        newest(
            55,
            v(-1, REJECT, None),
            v(5, REJECT, None),
            v(4, PICK, None),
            v(4, PICK, None),
            false,
        ),
        Case {
            newest_wins: true,
            agreement: Some(SyncBase {
                rating: Some(5),
                label: Some(String::new()),
                ..Default::default()
            }),
            ..case(
                56,
                None,
                v(5, REJECT, None),
                v(4, NONE, None),
                v(4, NONE, None),
                v(4, NONE, None),
                All,
            )
        },
        Case {
            newest_wins: true,
            direct: false,
            agreement: Some(SyncBase {
                rating: Some(5),
                label: Some(String::new()),
                ..Default::default()
            }),
            ..case(
                57,
                None,
                v(5, REJECT, None),
                v(4, NONE, None),
                v(4, NONE, None),
                v(4, NONE, None),
                All,
            )
        },
        Case {
            policy: AllWithLabelEdit,
            omit_base_label: true,
            ..newest(
                58,
                v(3, NONE, None),
                v(3, NONE, Some("blue")),
                v(3, NONE, Some("green")),
                v(3, NONE, Some("green")),
                true,
            )
        },
        Case {
            policy: AllWithLabelEdit,
            omit_base_label: true,
            ..newest(
                59,
                v(3, NONE, None),
                v(3, NONE, Some("blue")),
                v(3, NONE, Some("green")),
                v(3, NONE, Some("blue")),
                false,
            )
        },
        Case {
            policy: AllWithLabelEdit,
            omit_their_label: true,
            ..newest(
                60,
                v(3, NONE, Some("red")),
                v(3, NONE, Some("blue")),
                v(3, NONE, None),
                v(3, NONE, None),
                true,
            )
        },
        Case {
            rating_explicit: true,
            omit_base_rating: true,
            ..newest(
                61,
                v(0, NONE, None),
                v(5, NONE, None),
                v(4, NONE, None),
                v(4, NONE, None),
                true,
            )
        },
        Case {
            rating_explicit: true,
            omit_base_rating: true,
            ..newest(
                62,
                v(0, NONE, None),
                v(5, NONE, None),
                v(4, NONE, None),
                v(5, NONE, None),
                false,
            )
        },
        Case {
            rating_explicit: true,
            omit_their_rating: true,
            ..newest(
                63,
                v(3, NONE, None),
                v(5, NONE, None),
                v(0, NONE, None),
                v(0, NONE, None),
                true,
            )
        },
        Case {
            flag_explicit: true,
            ..case(
                64,
                Some(v(3, NONE, None)),
                v(3, PICK, None),
                v(4, NONE, None),
                v(4, PICK, None),
                v(4, PICK, None),
                All,
            )
        },
        Case {
            rating_explicit: true,
            newest_wins: true,
            ..case(
                65,
                None,
                v(5, NONE, None),
                v(2, NONE, None),
                v(5, NONE, None),
                v(5, NONE, None),
                All,
            )
        },
        Case {
            rating_explicit: true,
            ..case(
                66,
                None,
                v(5, NONE, None),
                v(2, NONE, None),
                v(5, NONE, None),
                v(2, NONE, None),
                Label,
            )
        },
        Case {
            flag_explicit: true,
            omit_base_flag: true,
            omit_their_flag: true,
            ..newest(
                67,
                v(3, NONE, None),
                v(3, PICK, None),
                v(4, NONE, None),
                v(4, PICK, None),
                true,
            )
        },
        Case {
            flag_explicit: true,
            omit_base_flag: true,
            omit_their_flag: true,
            ..case(
                68,
                Some(v(3, NONE, None)),
                v(3, PICK, None),
                v(4, NONE, None),
                v(4, PICK, None),
                v(4, PICK, None),
                All,
            )
        },
        Case {
            flag_explicit: true,
            omit_base_flag: true,
            ..case(
                69,
                Some(v(3, NONE, None)),
                v(3, NONE, None),
                v(3, PICK, None),
                v(3, PICK, None),
                v(3, PICK, None),
                All,
            )
        },
        Case {
            flag_explicit: true,
            omit_base_flag: true,
            ..newest(
                70,
                v(3, NONE, None),
                v(3, NONE, None),
                v(3, REJECT, None),
                v(3, REJECT, None),
                true,
            )
        },
        Case {
            flag_explicit: true,
            omit_base_flag: true,
            direct: false,
            ..case(
                71,
                Some(v(3, NONE, None)),
                v(3, NONE, None),
                v(3, PICK, None),
                v(3, PICK, None),
                v(3, PICK, None),
                All,
            )
        },
        Case {
            rating_explicit: true,
            omit_base_rating: true,
            ..case(
                72,
                Some(v(0, NONE, None)),
                v(0, NONE, None),
                v(4, NONE, None),
                v(4, NONE, None),
                v(4, NONE, None),
                All,
            )
        },
    ];
    assert_eq!(cases.len(), 72);
    for (index, case) in cases.iter().enumerate() {
        assert_eq!(case.id as usize, index + 1);
        assert_case(case);
    }
    assert_case(&Case {
        id: 40,
        base: Some(v(5, REJECT, None)),
        current: v(5, REJECT, None),
        theirs: v(4, NONE, None),
        expected_rrdata: v(4, NONE, None),
        expected_xmp: v(4, NONE, None),
        policy: All,
        rating_explicit: false,
        flag_explicit: false,
        newest_wins: true,
        xmp_newer: false,
        direct: true,
        omit_base_rating: false,
        omit_base_label: false,
        omit_base_flag: false,
        omit_their_rating: false,
        omit_their_label: false,
        omit_their_flag: false,
        agreement: None,
    });
}
