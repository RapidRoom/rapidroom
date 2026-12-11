use super::*;
use crate::video::ffmpeg::probe;
use crate::video::libav::tests::{EIO, Fault, clip, fail, lock};

fn run(info: &MediaInfo, path: &Path) -> Vec<Produced> {
    let feed = Feed {
        path: path.to_path_buf(),
        info: info.clone(),
        range: FrameRange {
            start: 0.0,
            speed: 1.0,
            fps: Some(10.0),
            frames: None,
            size: Some((32, 24)),
            hwaccel: false,
            preview: false,
            keyframe: false,
        },
        anchor: 0.0,
        step: 0.1,
        plan: None,
        wanted: Arc::new(AtomicU64::new(1000)),
        tick: Arc::new(AtomicU64::new(0)),
        deferred: false,
    };
    let (sender, frames) = sync_channel(256);
    let mut reader = feed.reader(0.0).unwrap();
    feed.run(&mut reader, (0, 200), &sender);
    drop(sender);
    frames.into_iter().collect()
}

#[test]
fn a_read_error_ends_the_feed_with_a_failure_but_the_real_end_does_not() {
    let Some(_serial) = lock() else {
        eprintln!("skipped: the FFmpeg libraries are not available or were loaded already");
        return;
    };
    let path = clip();
    let info = probe(&path).unwrap();

    fail(None);
    let produced = run(&info, &path);
    assert!(matches!(produced.last(), Some(Produced::End)));
    assert_eq!(produced.len(), 31);

    fail(Some(Fault {
        after: 12,
        code: EIO,
        times: usize::MAX,
    }));
    let produced = run(&info, &path);
    fail(None);
    let Some(Produced::Failed(error)) = produced.last() else {
        panic!("a read error half way through the clip was taken for its end");
    };
    let time = error
        .strip_prefix("Could not read 'clip.mp4' at ")
        .and_then(|rest| rest.strip_suffix(" s: Input/output error"))
        .and_then(|time| time.parse::<f64>().ok())
        .unwrap_or_else(|| panic!("the failure should name the clip and time: {}", error));
    assert!((0.0..3.0).contains(&time), "{}", error);
    assert!(!produced.iter().any(|p| matches!(p, Produced::End)));
}
