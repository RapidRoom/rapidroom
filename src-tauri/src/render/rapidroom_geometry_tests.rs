use super::*;
use crate::adjustments::auto_ca::AutoCa;
use crate::adjustments::lens_correction::LensProfile;

fn fit() -> AutoCa {
    AutoCa {
        red: [0.0006, 0.0, 0.0],
        blue: [-0.0004, 0.0, 0.0],
        reach: 0.8,
    }
}

/// The lens table's lateral CA that the warp would use with this measurement.
fn table_ca(enabled: bool, measured: Option<AutoCa>, has_table: bool) -> bool {
    let mut params = GeometryParams {
        lens: has_table.then(|| LensProfile {
            tca: Some([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]),
            ..Default::default()
        }),
        ..Default::default()
    };
    params.lens_tca_auto = auto_ca_to_apply(enabled, measured, params.lens_tca().is_some());
    params.lens_tca().is_some()
}

#[test]
fn switch_off_changes_nothing() {
    for measured in [None, Some(AutoCa::NONE), Some(fit())] {
        assert_eq!(auto_ca_to_apply(false, measured, true), None);
        assert!(table_ca(false, measured, true));
    }
}

#[test]
fn a_clean_photo_drops_the_lens_tables_ca() {
    assert_eq!(
        auto_ca_to_apply(true, Some(AutoCa::NONE), true),
        Some(AutoCa::NONE)
    );
    assert!(!table_ca(true, Some(AutoCa::NONE), true));
}

#[test]
fn a_clean_photo_with_no_table_adds_no_warp() {
    assert_eq!(auto_ca_to_apply(true, Some(AutoCa::NONE), false), None);
}

#[test]
fn an_unmeasured_photo_keeps_the_lens_tables_ca() {
    assert_eq!(auto_ca_to_apply(true, None, true), None);
    assert!(table_ca(true, None, true));
}

#[test]
fn a_measurement_replaces_the_table_with_or_without_one() {
    for has_table in [true, false] {
        assert_eq!(auto_ca_to_apply(true, Some(fit()), has_table), Some(fit()));
        assert!(!table_ca(true, Some(fit()), has_table));
    }
}
