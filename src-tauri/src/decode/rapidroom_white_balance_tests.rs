
use super::*;

#[test]
fn stored_temperature_of_zero_is_clamped_without_a_shift() {
    for stored in [0.0, -100.0] {
        let wb = WhiteBalance {
            temperature: stored,
            tint: 0.0,
        }
        .shifted(0.0, 0.0);
        assert!(wb.temperature >= MIN_TEMPERATURE, "stored {stored}");
        let target = WhiteBalance {
            temperature: 6500.0,
            tint: 0.0,
        };
        assert!(
            adaptation_log_gains(wb, target)
                .iter()
                .all(|gain| gain.is_finite())
        );
    }
}

#[test]
fn in_range_values_pass_through_unchanged() {
    let wb = WhiteBalance {
        temperature: 1900.0,
        tint: 3.0,
    };
    assert_eq!(wb.shifted(0.0, 0.0), wb);
}
