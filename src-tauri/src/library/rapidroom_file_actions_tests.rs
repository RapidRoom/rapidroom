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
    let blocked = |target: &Path| begin_within(Some(Duration::ZERO), &[target]).is_err();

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
}

#[test]
fn an_action_that_hangs_gives_a_message_and_a_crashed_one_is_over() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();
    let running = begin(&[&path]).unwrap();
    let error = begin_within(Some(SOON), &[&path]).unwrap_err();
    assert_eq!(error, "Another file action is taking too long");
    drop(running);

    let target = path.clone();
    let crashed = std::thread::spawn(move || {
        let _running = begin(&[&target]).unwrap();
        panic!("a file action crashed");
    });
    assert!(crashed.join().is_err());
    assert!(begin_within(Some(SOON), &[&path]).is_ok());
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
    while !queue().entries.iter().any(|(entry, areas)| {
        *entry > id && areas.iter().any(|area| area.overlaps(&Area::of(&target)))
    }) {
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
        import_to(&source, &dest, None, &settings, None).map(drop)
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
