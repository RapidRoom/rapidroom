use std::ffi::c_int;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

use super::audio::{AudioInput, AudioMix};
use super::sys::types::{AVFormatContext, AVPacket};
use super::video::{VideoPipe, VideoSpec};
use super::{LIBAV, load};

pub(crate) const EIO: c_int = -5;
const INVALID_DATA: c_int = -1_094_995_529;
const FRAMES: usize = 30;
const SAMPLES: usize = 16_000 * 3;

type Read = unsafe extern "C" fn(*mut AVFormatContext, *mut AVPacket) -> c_int;

static REAL: Mutex<Option<Read>> = Mutex::new(None);
static SERIAL: Mutex<()> = Mutex::new(());
static INSTALLED: OnceLock<bool> = OnceLock::new();
static FAULT: Mutex<Option<Fault>> = Mutex::new(None);
static FAULTS: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, Copy)]
pub(crate) struct Fault {
    pub after: usize,
    pub code: c_int,
    pub times: usize,
}

unsafe extern "C" fn flaky(context: *mut AVFormatContext, packet: *mut AVPacket) -> c_int {
    if let Some(fault) = FAULT.lock().unwrap().as_mut() {
        if fault.after > 0 {
            fault.after -= 1;
        } else if fault.times > 0 {
            fault.times -= 1;
            FAULTS.fetch_add(1, Ordering::Relaxed);
            return fault.code;
        }
    }
    let real = REAL.lock().unwrap().expect("the real av_read_frame");
    unsafe { real(context, packet) }
}

fn install() -> bool {
    *INSTALLED.get_or_init(|| {
        let Some(mut libav) = load() else {
            return false;
        };
        *REAL.lock().unwrap() = Some(libav.format.av_read_frame);
        libav.format.av_read_frame = flaky;
        LIBAV.set(libav).is_ok()
    })
}

/// Holds the tests that make `av_read_frame` fail one at a time. `None` when the FFmpeg
/// libraries could not be loaded here.
pub(crate) fn lock() -> Option<MutexGuard<'static, ()>> {
    let guard = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
    install().then_some(guard)
}

pub(crate) fn fail(fault: Option<Fault>) {
    *FAULT.lock().unwrap() = fault;
    FAULTS.store(0, Ordering::Relaxed);
}

pub(crate) fn clip() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/video-read/clip.mp4")
}

fn frames() -> Result<usize, String> {
    let path = clip();
    let mut pipe = VideoPipe::open(&VideoSpec {
        path: &path,
        start: 0.0,
        timing: "",
        filters: "scale=32:24",
        pixel_format: "gray",
        frames: None,
        hwaccel: false,
        keyframes_only: false,
        low_delay: false,
        device_scale: None,
        gpu_orients: false,
    })?;
    let mut buffer = Vec::new();
    let mut count = 0;
    while pipe.read(&mut buffer)?.is_some() {
        count += 1;
    }
    Ok(count)
}

fn samples() -> Result<usize, String> {
    let path = clip();
    let mut mix = AudioMix::open(
        &[AudioInput {
            path: &path,
            seek: 0.0,
        }],
        "[in0]aresample=16000,aformat=sample_fmts=s16:channel_layouts=mono[out]",
        &[],
        None,
    )?;
    Ok(mix.read_all()?.len() / 2)
}

#[test]
fn only_a_real_end_of_file_ends_a_clip() {
    let Some(_serial) = lock() else {
        eprintln!("skipped: the FFmpeg libraries are not available or were loaded already");
        return;
    };

    assert_eq!(frames().unwrap(), FRAMES);
    assert!(samples().unwrap() >= SAMPLES - 2048);

    fail(Some(Fault {
        after: 12,
        code: EIO,
        times: usize::MAX,
    }));
    let error = frames().expect_err("a read error half way through the video is not the end");
    assert!(error.contains("Input/output error"), "{}", error);
    fail(Some(Fault {
        after: 20,
        code: EIO,
        times: usize::MAX,
    }));
    let error = samples().expect_err("a read error half way through the audio is not the end");
    assert!(error.contains("Input/output error"), "{}", error);

    fail(Some(Fault {
        after: 0,
        code: EIO,
        times: 1,
    }));
    frames().expect_err("a read error on the first packet is not an empty clip");

    fail(Some(Fault {
        after: FRAMES,
        code: EIO,
        times: 1,
    }));
    frames().expect_err("a read error where the clip should end is not the end");

    fail(Some(Fault {
        after: 12,
        code: INVALID_DATA,
        times: 1,
    }));
    assert!(frames().unwrap() >= FRAMES - 2);
    assert_eq!(FAULTS.load(Ordering::Relaxed), 1);

    fail(Some(Fault {
        after: 12,
        code: INVALID_DATA,
        times: usize::MAX,
    }));
    frames().expect_err("a clip that stays damaged is not a clip that ended");
    fail(None);
}
