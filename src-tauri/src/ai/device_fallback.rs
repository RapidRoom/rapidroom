//! GPU first, CPU once: the retry and the memory for OpenVINO-backed denoise models.
//!
//! A model that runs on the Intel GPU through the OpenVINO plugin can still fail at compile time
//! or mid-run (driver error, out of memory, a nonfinite output). The job then runs again on the
//! CPU, once. If the CPU run succeeds the GPU is blamed: it is not tried again until the AI
//! sessions are reset (the GPU Acceleration setting changes). If the CPU run fails too, the
//! error belongs to the input, not the device, and the GPU stays available.
use anyhow::{Result, anyhow};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Default)]
pub(crate) struct DeviceHealth {
    gpu_failed: AtomicBool,
}

impl DeviceHealth {
    pub(crate) const fn new() -> Self {
        Self {
            gpu_failed: AtomicBool::new(false),
        }
    }

    pub(crate) fn gpu_failed(&self) -> bool {
        self.gpu_failed.load(Ordering::Acquire)
    }

    /// Returns true only for the call that flips the flag, so the log line appears once.
    pub(crate) fn record_gpu_failure(&self) -> bool {
        !self.gpu_failed.swap(true, Ordering::AcqRel)
    }

    pub(crate) fn reset(&self) {
        self.gpu_failed.store(false, Ordering::Release);
    }
}

/// The process-wide record for the OpenVINO GPU plugin.
pub(crate) static OPENVINO_GPU: DeviceHealth = DeviceHealth::new();

/// An error from work that ran on the GPU, kept apart from errors in the input or the cancel.
#[derive(Debug)]
pub(crate) struct GpuFailure(pub anyhow::Error);

impl std::fmt::Display for GpuFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:#}", self.0)
    }
}

impl std::error::Error for GpuFailure {}

/// Marks an error from `session_on_gpu` inference as the device's.
pub(crate) fn gpu_error(session_on_gpu: bool, error: anyhow::Error) -> anyhow::Error {
    if session_on_gpu {
        anyhow::Error::new(GpuFailure(error))
    } else {
        error
    }
}

/// Runs `run(true)` on the GPU when `want_gpu` and the GPU has not failed yet, and `run(false)`
/// otherwise. A GPU run that fails with a `GpuFailure` is repeated once on the CPU, unless the
/// job was cancelled. Other errors (bad input, cancel) are returned as they are.
pub(crate) fn run_with_cpu_retry<T>(
    health: &DeviceHealth,
    want_gpu: bool,
    cancelled: impl Fn() -> bool,
    what: &str,
    mut run: impl FnMut(bool) -> Result<T>,
) -> Result<T> {
    if !want_gpu || health.gpu_failed() {
        return run(false);
    }
    let error = match run(true) {
        Ok(value) => return Ok(value),
        Err(error) => error,
    };
    if cancelled() || error.downcast_ref::<GpuFailure>().is_none() {
        return Err(error);
    }
    log::warn!("{what} failed on the GPU, retrying on the CPU: {error:#}");
    match run(false) {
        Ok(value) => {
            if health.record_gpu_failure() {
                log::warn!(
                    "OpenVINO GPU failed ({error:#}); using the CPU for AI denoise from now on"
                );
            }
            Ok(value)
        }
        // The CPU failed as well, so the input is at fault and the GPU is not blamed.
        Err(cpu) => Err(cpu.context(anyhow!("the GPU run failed first: {error:#}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn device_lost() -> anyhow::Error {
        gpu_error(true, anyhow!("CL_DEVICE_NOT_AVAILABLE"))
    }

    #[test]
    fn a_failing_gpu_run_is_repeated_once_on_the_cpu_and_remembered() {
        let health = DeviceHealth::new();
        let runs = RefCell::new(Vec::new());
        let result = run_with_cpu_retry(
            &health,
            true,
            || false,
            "Okeinla",
            |gpu| {
                runs.borrow_mut().push(gpu);
                if gpu {
                    Err(device_lost())
                } else {
                    Ok("cpu result")
                }
            },
        );
        assert_eq!(result.unwrap(), "cpu result");
        assert_eq!(*runs.borrow(), [true, false]);
        assert!(health.gpu_failed());
        // The next job does not touch the GPU again.
        runs.borrow_mut().clear();
        run_with_cpu_retry(
            &health,
            true,
            || false,
            "Okeinla",
            |gpu| {
                runs.borrow_mut().push(gpu);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(*runs.borrow(), [false]);
        health.reset();
        run_with_cpu_retry(
            &health,
            true,
            || false,
            "Okeinla",
            |gpu| {
                runs.borrow_mut().push(gpu);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(*runs.borrow(), [false, true]);
    }

    #[test]
    fn cancel_input_errors_and_cpu_runs_are_not_retried() {
        let health = DeviceHealth::new();
        let count = RefCell::new(0);
        // Cancelled while the GPU run failed: no CPU run, no blame.
        let result: Result<()> = run_with_cpu_retry(
            &health,
            true,
            || true,
            "x",
            |_| {
                *count.borrow_mut() += 1;
                Err(device_lost())
            },
        );
        assert!(result.is_err());
        assert_eq!(*count.borrow(), 1);
        // An error that is not the device's (unsupported camera, bad metadata) is returned as it is.
        let result: Result<()> = run_with_cpu_retry(
            &health,
            true,
            || false,
            "x",
            |_| {
                *count.borrow_mut() += 1;
                Err(anyhow!("RAW has no ISO metadata"))
            },
        );
        assert!(result.unwrap_err().to_string().contains("ISO"));
        assert_eq!(*count.borrow(), 2);
        // A CPU session never retries: a failure there is the final answer.
        let result: Result<()> = run_with_cpu_retry(
            &health,
            false,
            || false,
            "x",
            |gpu| {
                assert!(!gpu);
                *count.borrow_mut() += 1;
                Err(gpu_error(false, anyhow!("out of memory")))
            },
        );
        assert!(result.is_err());
        assert_eq!(*count.borrow(), 3);
        assert!(!health.gpu_failed());
    }

    #[test]
    fn when_the_cpu_fails_too_the_gpu_is_not_blamed() {
        let health = DeviceHealth::new();
        let result: Result<()> = run_with_cpu_retry(
            &health,
            true,
            || false,
            "x",
            |gpu| {
                Err(if gpu {
                    device_lost()
                } else {
                    anyhow!("Unexpected output shape")
                })
            },
        );
        let message = format!("{:#}", result.unwrap_err());
        assert!(message.contains("Unexpected output shape"), "{message}");
        assert!(message.contains("CL_DEVICE_NOT_AVAILABLE"), "{message}");
        assert!(!health.gpu_failed());
    }
}
