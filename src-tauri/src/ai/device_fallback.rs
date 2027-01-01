//! GPU first, CPU once: the retry and the memory for the raw denoise models. The same goes for
//! OpenVINO called directly on the CPU, with ONNX Runtime's own CPU provider as the second try (#858).
//!
//! A model that runs on the GPU, through the OpenVINO or the WebGPU plugin, can still fail at
//! compile time or mid-run (driver error, out of memory, a nonfinite output). The job then runs
//! again on the CPU, once. If the CPU run succeeds the GPU is blamed: it is not tried again until the AI
//! sessions are reset (the GPU Acceleration setting changes). If the CPU run fails too, the
//! error belongs to the input, not the device, and the GPU stays available.
use anyhow::{Result, anyhow, ensure};
use std::sync::atomic::{AtomicBool, Ordering};

pub(crate) struct DeviceHealth {
    failed: AtomicBool,
    /// What can fail, and what replaces it, for the log.
    engine: &'static str,
    fallback: &'static str,
}

impl DeviceHealth {
    pub(crate) const fn new(engine: &'static str, fallback: &'static str) -> Self {
        Self {
            failed: AtomicBool::new(false),
            engine,
            fallback,
        }
    }

    pub(crate) fn failed(&self) -> bool {
        self.failed.load(Ordering::Acquire)
    }

    /// Returns true only for the call that flips the flag, so the log line appears once.
    pub(crate) fn record_failure(&self) -> bool {
        !self.failed.swap(true, Ordering::AcqRel)
    }

    pub(crate) fn reset(&self) {
        self.failed.store(false, Ordering::Release);
    }
}

/// The process-wide record for the raw denoise models, whichever plugin runs them.
pub(crate) static DENOISE_GPU: DeviceHealth = DeviceHealth::new("the GPU", "the CPU");
/// The same for OpenVINO without its ONNX Runtime plugin.
pub(crate) static DIRECT_OPENVINO: DeviceHealth =
    DeviceHealth::new("OpenVINO", "ONNX Runtime's CPU provider");

/// An error from work that ran on the GPU or on OpenVINO directly, kept apart from errors in the input or the cancel.
#[derive(Debug)]
pub(crate) struct EngineFailure(pub anyhow::Error);

impl std::fmt::Display for EngineFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:#}", self.0)
    }
}

impl std::error::Error for EngineFailure {}

/// Marks an error from `session_on_gpu` inference as the device's.
pub(crate) fn engine_error(session_on_gpu: bool, error: anyhow::Error) -> anyhow::Error {
    if session_on_gpu {
        anyhow::Error::new(EngineFailure(error))
    } else {
        error
    }
}

/// A tile that came back as one flat value although its input varies. WebGPU did that for some
/// graphs without reporting an error (#858). The threshold skips tiles that are flat to begin with.
pub(crate) fn went_flat<'a>(
    input: impl IntoIterator<Item = &'a f32>,
    output: impl IntoIterator<Item = &'a f32>,
) -> bool {
    let range = |values: &mut dyn Iterator<Item = &'a f32>| {
        let (low, high) = values.fold((f32::INFINITY, f32::NEG_INFINITY), |(low, high), &v| {
            (low.min(v), high.max(v))
        });
        high - low
    };
    range(&mut output.into_iter()) == 0. && range(&mut input.into_iter()) > 1. / 1024.
}

/// Refuses values a graphics driver can return without an error: not a number, or one flat value
/// for a varied photo. `ModelSession::run` then repeats the run on the CPU.
pub(crate) fn ensure_plausible<'a>(
    input: impl IntoIterator<Item = &'a f32>,
    output: impl IntoIterator<Item = &'a f32> + Clone,
) -> Result<()> {
    let finite = output.clone().into_iter().all(|v| v.is_finite());
    ensure!(
        finite && !went_flat(input, output),
        crate::ai::models::INVALID_OUTPUT
    );
    Ok(())
}

/// Runs `run(true)` on the engine of `health` when it is wanted and has not failed yet, and
/// `run(false)` otherwise. A run that fails with an `EngineFailure` is repeated once, unless the
/// job was cancelled. Other errors (bad input, cancel) are returned as they are.
pub(crate) fn run_with_cpu_retry<T>(
    health: &DeviceHealth,
    wanted: bool,
    cancelled: impl Fn() -> bool,
    what: &str,
    mut run: impl FnMut(bool) -> Result<T>,
) -> Result<T> {
    if !wanted || health.failed() {
        return run(false);
    }
    let error = match run(true) {
        Ok(value) => return Ok(value),
        Err(error) => error,
    };
    if cancelled() || error.downcast_ref::<EngineFailure>().is_none() {
        return Err(error);
    }
    let (engine, fallback) = (health.engine, health.fallback);
    log::warn!("{what} failed on {engine}, retrying on {fallback}: {error:#}");
    match run(false) {
        Ok(value) => {
            if health.record_failure() {
                log::warn!(
                    "AI denoise uses {fallback} from now on, because {engine} failed: {error:#}"
                );
            }
            Ok(value)
        }
        // The second try failed as well, so the input is at fault and the engine is not blamed.
        Err(second) => Err(second.context(anyhow!("the run on {engine} failed first: {error:#}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn device_lost() -> anyhow::Error {
        engine_error(true, anyhow!("CL_DEVICE_NOT_AVAILABLE"))
    }

    #[test]
    fn only_a_flat_tile_from_a_varied_input_is_refused() {
        let varied: Vec<f32> = (0..64).map(|i| i as f32 / 64.).collect();
        assert!(went_flat(&varied, &[0.; 64]));
        assert!(!went_flat(&varied, &varied));
        assert!(!went_flat(&[1.; 64], &[0.5; 64]));
        assert!(ensure_plausible(&varied, &varied).is_ok());
        assert!(ensure_plausible(&varied, &[0.; 64]).is_err());
        let mut broken = varied.clone();
        broken[7] = f32::NAN;
        assert!(ensure_plausible(&varied, &broken).is_err());
    }

    #[test]
    fn a_failing_gpu_run_is_repeated_once_on_the_cpu_and_remembered() {
        let health = DeviceHealth::new("the GPU", "the CPU");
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
        assert!(health.failed());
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
        let health = DeviceHealth::new("the GPU", "the CPU");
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
                Err(engine_error(false, anyhow!("out of memory")))
            },
        );
        assert!(result.is_err());
        assert_eq!(*count.borrow(), 3);
        assert!(!health.failed());
    }

    #[test]
    fn when_the_cpu_fails_too_the_gpu_is_not_blamed() {
        let health = DeviceHealth::new("the GPU", "the CPU");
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
        assert!(!health.failed());
    }
}
