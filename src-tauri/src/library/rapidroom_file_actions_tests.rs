use super::*;
use crate::library::file_ops::ImportSettings;
use crate::library::folders::rename_folder_on_disk;
use crate::library::rapidroom_file_ops::{
    copy_files_with_app, duplicate_file_on_disk_with, import_to, move_files_and_update_references,
    rename_files_on_disk,
};
use std::fs;
use std::sync::mpsc::{Receiver, channel};

const SOON: Duration = Duration::from_millis(100);
const LATE: Duration = Duration::from_secs(20);

fn photo(folder: &Path, name: &str) -> String {
    fs::create_dir_all(folder).unwrap();
    let path = folder.join(name);
    fs::write(&path, name).unwrap();
    fs::write(folder.join(format!("{name}.rrdata")), r#"{"rating":3}"#).unwrap();
    path.to_string_lossy().into_owned()
}

fn on_thread<T: Send + 'static>(action: impl FnOnce() -> T + Send + 'static) -> Receiver<T> {
    let (done, result) = channel();
    std::thread::spawn(move || done.send(action()));
    result
}

fn names(folder: &Path) -> Vec<String> {
    let entries = fs::read_dir(folder).unwrap();
    let mut names: Vec<_> = entries
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// Runs `action` on a second thread while the first one has an action in `busy`: nothing may
/// happen in `watched` until that one is over.
fn waits_for<T: Send + 'static>(
    busy: &Path,
    watched: &Path,
    action: impl FnOnce() -> T + Send + 'static,
) -> T {
    let running = begin(&[busy]).unwrap();
    let before = names(watched);
    let result = on_thread(action);
    assert!(result.recv_timeout(SOON).is_err(), "did not wait");
    assert_eq!(names(watched), before);
    drop(running);
    result.recv_timeout(LATE).unwrap()
}

#[test]
fn actions_wait_only_for_the_same_folder() {
    let dir = tempfile::tempdir().unwrap();
    let day = dir.path().join("2026/day");
    let a = photo(&day, "A.ARW");
    let b = photo(&day, "B.ARW");
    let above = photo(&dir.path().join("2026"), "C.ARW");
    let other = photo(&dir.path().join("2027"), "D.ARW");
    let blocked = |target: &Path| begin_within(Some(Duration::ZERO), &[target], false).is_err();

    let running = begin(&[&a]).unwrap();
    assert!(blocked(Path::new(&b)));
    assert!(blocked(Path::new(&format!("{a}?vc=abc123"))));
    assert!(blocked(&day));
    assert!(blocked(&dir.path().join("2026")));
    assert!(!blocked(Path::new(&above)));
    assert!(!blocked(Path::new(&other)));
    #[cfg(unix)]
    {
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&day, &link).unwrap();
        assert!(blocked(&link.join("B.ARW")));
    }
    drop(running);
    assert!(!blocked(Path::new(&b)));

    let _folder = begin(&[&day]).unwrap();
    assert!(blocked(Path::new(&b)));
    assert!(blocked(&day.join("new/E.ARW")));
    assert!(!blocked(Path::new(&above)));

    // The target of a folder copy does not exist yet when the copy starts.
    let copy = dir.path().join("2028/day");
    let _copy = begin(&[&dir.path().join("2027"), &copy]).unwrap();
    fs::create_dir_all(&copy).unwrap();
    assert!(blocked(&copy.join("A.ARW")));
    assert!(blocked(&copy));
}

/// Commands run on the async workers. If those that wait use them all up, the app stands still.
#[test]
fn waiting_actions_leave_the_async_workers_free() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .build()
        .unwrap();
    let running = begin(&[&path]).unwrap();
    for _ in 0..2 {
        let path = path.clone();
        runtime.spawn(async move { drop(begin(&[&path])) });
    }
    std::thread::sleep(SOON);
    let (done, other) = channel();
    runtime.spawn(async move { done.send(()) });
    let other = other.recv_timeout(Duration::from_secs(5));
    drop(running);
    assert!(other.is_ok());
}

/// After `IMG_2` and `IMG_3` became `IMG_1` and `IMG_2`, `IMG_2` is not the photo that was chosen.
#[test]
fn a_delete_that_waited_for_a_rename_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let photos = ["IMG_2.ARW", "IMG_3.ARW"].map(|name| photo(dir.path(), name));
    let rename = begin_rename(&photos).unwrap();
    let target = photos[0].clone();
    let delete = on_thread(move || begin_removal(&[&target]).map(drop));
    assert!(delete.recv_timeout(SOON).is_err());
    rename_files_on_disk(&photos, "IMG_{sequence}", &Default::default()).unwrap();
    assert_eq!(fs::read_to_string(&photos[0]).unwrap(), "IMG_3.ARW");
    drop(rename);
    assert_eq!(delete.recv_timeout(LATE).unwrap().unwrap_err(), RENAMED);
    assert!(begin_removal(&photos).is_ok());
}

#[test]
fn an_action_that_hangs_gives_a_message_and_a_crashed_one_is_over() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();
    let running = begin(&[&path]).unwrap();
    let error = begin_within(Some(SOON), &[&path], false).unwrap_err();
    assert_eq!(error, "Another file action is taking too long");
    drop(running);

    let target = path.clone();
    let crashed = std::thread::spawn(move || {
        let _running = begin(&[&target]).unwrap();
        panic!("a file action crashed");
    });
    assert!(crashed.join().is_err());
    assert!(begin_within(Some(SOON), &[&path], false).is_ok());
}

/// An import starts its next photo right away; without a turn a rename would never get in.
#[test]
fn a_waiting_action_comes_before_the_next_photo_of_an_import() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("IMG.ARW");
    let first = begin_photo(&path, &path).unwrap();
    let id = first.0;
    let target = path.clone();
    let (go, wait) = channel::<()>();
    let rename = on_thread({
        let target = target.clone();
        move || {
            let _action = begin(&[&target]).unwrap();
            wait.recv().unwrap();
        }
    });
    while !queue()
        .entries
        .iter()
        .any(|entry| entry.id > id && entry.areas.contains(&Area::Files(real_path(dir.path()))))
    {
        std::thread::sleep(Duration::from_millis(1));
    }
    drop(first);
    let next = on_thread(move || drop(begin_photo(&path, &path).unwrap()));
    assert!(next.recv_timeout(SOON).is_err());
    go.send(()).unwrap();
    rename.recv_timeout(LATE).unwrap();
    next.recv_timeout(LATE).unwrap();
}

#[test]
fn photo_actions_wait_for_an_action_in_their_folder() {
    let dir = tempfile::tempdir().unwrap();
    let (from, to) = (dir.path().join("from"), dir.path().join("to"));
    let a = photo(&from, "A.ARW");
    let b = photo(&from, "B.ARW");
    fs::create_dir(&to).unwrap();
    let target = to.to_string_lossy().into_owned();

    let source = a.clone();
    waits_for(&from, &from, move || {
        duplicate_file_on_disk_with(&source, None)
    })
    .unwrap();
    assert!(from.join("A_copy.ARW").is_file());

    let (source, folder) = (a.clone(), target.clone());
    let copied = waits_for(&from, &to, move || {
        copy_files_with_app(vec![source], folder, None)
    });
    assert_eq!(copied.unwrap().completed, 1);

    let (source, dest) = (PathBuf::from(&a), to.join("new/I.ARW"));
    waits_for(&to, &to, move || {
        let settings = ImportSettings {
            filename_template: String::new(),
            organize_by_date: false,
            date_folder_format: String::new(),
            delete_after_import: false,
        };
        let step = &mut crate::library::rapidroom_import_batch::ImportStep {
            index: None,
            copy: &mut crate::library::file_transfer::copy_bytes,
            trash: &mut |_| Ok(()),
            in_library: false,
        };
        import_to(&source, &dest, None, &settings, step).map(drop)
    })
    .unwrap();
    assert!(to.join("new/I.ARW").is_file());

    let receipts = dir.path().join("receipts");
    let moved = waits_for(&to, &from, move || {
        move_files_and_update_references(&[b], &target, &receipts, |_| Ok(()))
    });
    assert_eq!(moved.unwrap().moved.len(), 1);
    assert_eq!(
        names(&to),
        ["A.ARW", "A.ARW.rrdata", "B.ARW", "B.ARW.rrdata", "new"]
    );
}

#[test]
fn duplicating_a_photo_twice_at_once_gives_two_copies() {
    let dir = tempfile::tempdir().unwrap();
    let source = photo(dir.path(), "A.ARW");
    let copies: Vec<_> = (0..8)
        .map(|_| {
            let source = source.clone();
            on_thread(move || duplicate_file_on_disk_with(&source, None).unwrap())
        })
        .collect();
    let copies: std::collections::HashSet<_> = copies
        .into_iter()
        .map(|copy| copy.recv_timeout(LATE).unwrap())
        .collect();
    assert_eq!(copies.len(), 8);
    assert_eq!(names(dir.path()).len(), 18);
}

/// Without the lock the folder moves away while its photos have their temporary names.
#[test]
fn photos_and_their_folder_are_renamed_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("day");
    let photos: Vec<_> = (0..200)
        .map(|n| photo(&folder, &format!("{n:03}.ARW")))
        .collect();
    let photos = on_thread(move || {
        let _action = begin(&photos).unwrap();
        rename_files_on_disk(&photos, "P{sequence}", &Default::default())
    });
    let target = folder.clone();
    let renamed = on_thread(move || {
        while names(&target)
            .iter()
            .all(|name| name.starts_with('0') || name.starts_with('1'))
        {
            std::thread::yield_now();
        }
        let _action = begin(&[&target]).unwrap();
        rename_folder_on_disk(&target.to_string_lossy(), "night")
    });
    photos.recv_timeout(LATE).unwrap().unwrap();
    renamed.recv_timeout(LATE).unwrap().unwrap();
    let names = names(&dir.path().join("night"));
    assert_eq!(names.len(), 400);
    assert!(names.iter().all(|name| name.starts_with('P')), "{names:?}");
}

/// The commands need the running app, so this reads their source: an upstream merge must not drop
/// the call that keeps them apart.
#[test]
fn every_command_that_moves_files_away_starts_a_file_action() {
    let sources = [
        include_str!("rapidroom_file_ops.rs"),
        include_str!("file_ops.rs"),
        include_str!("folders.rs"),
        include_str!("rapidroom_copy_undo.rs"),
        include_str!("rapidroom_move_undo.rs"),
        include_str!("rapidroom_rename_undo.rs"),
    ];
    for command in [
        "rename_files",
        "undo_last_rename",
        "delete_files_from_disk",
        "delete_files_with_associated",
        "delete_files_by_choice",
        "delete_files_permanently",
        "rename_folder",
        "delete_folder",
        "delete_folder_permanently",
        "move_folder",
        "copy_folder",
        "undo_copied_files",
        "undo_copied_folder",
        "undo_merged",
        "take_back_rename",
        "remove_empty_folders",
    ] {
        let start = format!("fn {command}(");
        let body = sources
            .iter()
            .find_map(|source| source.split_once(&start))
            .and_then(|(_, rest)| rest.split("\n}\n").next())
            .unwrap_or_else(|| panic!("{command} is gone"));
        assert!(
            body.contains("let _action") && body.contains("rapidroom_file_actions::begin"),
            "{command} does not start a file action"
        );
    }
}

#[test]
fn writes_of_one_job_go_side_by_side_but_not_with_a_rename() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (photo(dir.path(), "A.ARW"), photo(dir.path(), "B.ARW"));
    let first = begin_write(Path::new(&a));
    let other = b.clone();
    let second = on_thread(move || begin_write(Path::new(&other)));
    let second = second.recv_timeout(LATE).unwrap();
    let renamed = on_thread(move || begin_rename(&[b]).map(drop));
    assert!(renamed.recv_timeout(SOON).is_err());
    drop(first);
    assert!(renamed.recv_timeout(SOON).is_err());
    drop(second);
    renamed.recv_timeout(LATE).unwrap().unwrap();
}

/// These write beside photos for minutes, and need the running app.
#[test]
fn every_long_job_lets_renames_in_only_between_two_photos() {
    for (job, source, turn) in [
        (
            "update_sidecars_from_images",
            include_str!("sidecars.rs"),
            "rapidroom_file_actions::begin_write",
        ),
        (
            "import_matching_xmp_sidecars_in_folder",
            include_str!("sidecars/rapidroom.rs"),
            "import_in_turn(since",
        ),
        (
            "import_xmp_adjustments_for_image_blocking",
            include_str!("sidecars/rapidroom.rs"),
            ".write(&path",
        ),
        (
            "import_source",
            include_str!("../catalog/importers/apply.rs"),
            "since.begin_write(",
        ),
        (
            "clear_all_sidecars_blocking",
            include_str!("sidecars/rapidroom.rs"),
            "rapidroom_file_actions::begin",
        ),
        (
            "clear_tags_in_tree",
            include_str!("tagging/rapidroom_mod.rs"),
            "rapidroom_file_actions::begin",
        ),
    ] {
        let (_, rest) = source.split_once(&format!("fn {job}(")).expect(job);
        let body = rest.split("\n}\n").next().unwrap();
        assert!(body.contains(turn), "{job} takes no turn");
    }
}

/// A command without `async` runs on the window's own thread: nothing moves and no key works until the last photo is
/// written, which takes seconds on a slow share.
#[test]
fn no_command_that_writes_to_photos_holds_the_window() {
    let sources = [
        include_str!("tagging/mod.rs"),
        include_str!("../catalog/iptc.rs"),
        include_str!("../ai/denoise_queue.rs"),
        include_str!("capture_dates.rs"),
        include_str!("history.rs"),
        include_str!("../export/export_framing.rs"),
        include_str!("folders.rs"),
        include_str!("../integrations/mcp/mod.rs"),
    ];
    for command in [
        "add_keywords_for_paths",
        "remove_keywords_for_paths",
        "set_meta_for_paths",
        "set_denoise_mark",
        "set_capture_time_override",
        "restore_capture_times",
        "history_clear",
        "snapshot_create",
        "snapshot_from_step",
        "snapshot_rename",
        "snapshot_update",
        "snapshot_put_back",
        "snapshot_delete",
        "snapshot_to_virtual_copy",
        "save_instagram_framing",
        "create_folder",
        "set_mcp_image_metadata",
        "create_mcp_virtual_copy",
    ] {
        let start = format!("fn {command}(");
        let before = sources
            .iter()
            .find_map(|source| source.split_once(&start))
            .and_then(|(before, _)| before.rsplit("#[tauri::command").next())
            .unwrap_or_else(|| panic!("{command} is gone"));
        assert!(
            before.contains("async"),
            "{command} runs on the window's thread"
        );
    }
}
