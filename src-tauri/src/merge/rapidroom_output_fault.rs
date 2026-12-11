use std::cell::Cell;

thread_local! {
    static SIDECAR_FAILURES: Cell<u32> = const { Cell::new(0) };
}

/// Makes the next `count` sidecar writes on this thread fail.
pub(crate) fn fail_sidecar_writes(count: u32) {
    SIDECAR_FAILURES.set(count);
}

pub(super) fn take_sidecar_failure() -> bool {
    SIDECAR_FAILURES.with(|failures| {
        let remaining = failures.get();
        failures.set(remaining.saturating_sub(1));
        remaining > 0
    })
}
