use super::*;
use crate::merge::frame_order_tests::photos;
use std::sync::atomic::AtomicBool;

fn with_context<T>(
    cancelled: &(dyn Fn() -> bool + Sync),
    run: impl FnOnce(&MergeContext) -> T,
) -> T {
    let (settings, memory_budget) = (AppSettings::default(), MemoryBudget::new(1 << 40));
    run(&MergeContext {
        app_handle: None,
        settings: &settings,
        memory_budget: &memory_budget,
        progress: &|_| {},
        cancelled,
    })
}

fn files_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn a_background_merge_writes_the_same_file_as_the_window() {
    let dir = tempfile::tempdir().unwrap();
    let paths = photos(dir.path());
    let settings = serde_json::json!({ "autoCrop": true, "deghost": "high" });

    let in_window = with_context(&|| false, |context| {
        let session = build_session(MergeKind::Hdr, &paths, context).unwrap();
        let slot = Mutex::new(MergeSlot {
            session: Some(session),
            ..MergeSlot::default()
        });
        render_and_save_merge(&slot, &settings, context, None).unwrap()
    });
    let is_quiet = Mutex::new(Vec::new());
    let in_background = with_context(&|| false, |context| {
        let progress = |_: String| is_quiet.lock().unwrap().push(IS_QUIET.get());
        let context = MergeContext {
            progress: &progress,
            ..*context
        };
        run_on(QUIET_THREADS.as_ref(), || {
            merge_and_save(&paths, &settings, &context, None).unwrap()
        })
    });

    assert!(in_window.ends_with("0_HDR.tiff"));
    assert!(in_background.path.ends_with("0_HDR_1.tiff"));
    assert!(std::fs::read(&in_window).unwrap() == std::fs::read(&in_background.path).unwrap());
    // Every step of it ran on the quiet threads, also the loading of each photo.
    let is_quiet = is_quiet.into_inner().unwrap();
    assert!(is_quiet.len() > paths.len() && is_quiet.iter().all(|&quiet| quiet));
}

#[test]
fn a_bracket_with_a_missing_photo_or_folder_leaves_no_file() {
    let dir = tempfile::tempdir().unwrap();
    let mut paths = photos(dir.path());
    let before = files_in(dir.path());
    let settings = serde_json::json!({});
    let merge = |paths: &[String], destination: Option<&Path>| {
        with_context(&|| false, |context| {
            merge_and_save(paths, &settings, context, destination)
        })
    };

    let gone = dir.path().join("not there");
    assert!(merge(&paths, Some(&gone)).is_err());
    paths[2] = dir
        .path()
        .join("deleted.png")
        .to_string_lossy()
        .into_owned();
    assert!(merge(&paths, None).unwrap_err().contains("deleted.png"));
    assert_eq!(files_in(dir.path()), before);
}

#[test]
fn a_second_merge_waits_for_the_first_and_can_be_cancelled_meanwhile() {
    let stopped = AtomicBool::new(false);
    let first = with_context(&|| false, |context| wait_for_turn(context)).unwrap();
    std::thread::scope(|scope| {
        let second = scope.spawn(|| {
            with_context(&|| stopped.load(Ordering::SeqCst), |context| {
                wait_for_turn(context).map(drop)
            })
        });
        std::thread::sleep(Duration::from_millis(200));
        assert!(!second.is_finished());
        stopped.store(true, Ordering::SeqCst);
        assert_eq!(second.join().unwrap().unwrap_err(), CANCELLED);
    });
    drop(first);
    with_context(&|| false, |context| wait_for_turn(context).map(drop)).unwrap();
}

#[test]
fn merged_brackets_are_recognised_by_the_name_of_their_result() {
    let dir = tempfile::tempdir().unwrap();
    for name in [
        "DSC_1.ARW",
        "DSC_2.ARW",
        "DSC_2_HDR_1.dng",
        "DSC_2_HDR.dng.rrdata",
        "DSC_3-hdr.DNG",
        "DSC_40_HDR.dng",
        "DSC_5_HDR_b.dng",
        "DSC_6_HDR.jpg",
    ] {
        std::fs::write(dir.path().join(name), b"").unwrap();
    }
    let bracket = |names: &[&str]| -> Vec<String> {
        names
            .iter()
            .map(|name| dir.path().join(name).to_string_lossy().into_owned())
            .collect()
    };
    let merged: Vec<Option<String>> = facts(&[
        bracket(&["DSC_1.ARW", "DSC_2.ARW"]),
        bracket(&["DSC_3.ARW"]),
        bracket(&["DSC_4.ARW", "DSC_5.ARW", "DSC_6.ARW"]),
    ])
    .into_iter()
    .inspect(|facts| assert!(facts.is_writable))
    .map(|facts| facts.merged)
    .collect();
    assert_eq!(
        merged,
        [
            Some("DSC_2_HDR_1.dng".to_string()),
            Some("DSC_3-hdr.DNG".to_string()),
            None
        ]
    );
    assert!(!facts(&[vec!["/not/there/a.arw".to_string()]])[0].is_writable);
}
