use super::super::outside_tests::{Folder, shown, sync};
use super::*;
use crate::integrations::immich::registry;

const EDITED: &str = r#"{"version":1,"rating":5,"tags":["color:blue","user:Kyoto"],"flag":"reject","adjustments":{"exposure":0.5}}"#;
const CLEARED: &str = r#"{"version":1,"rating":0,"rating_is_explicit":true,"adjustments":null}"#;

fn over() -> ListingContext {
    ListingContext {
        fill: Fill::Until(Instant::now()),
        videos_supported: true,
        ..ListingContext::current()
    }
}

fn complete() -> ListingContext {
    ListingContext {
        videos_supported: true,
        ..ListingContext::current()
    }
}

fn list(f: &Folder, ctx: &ListingContext) -> Vec<ImageFile> {
    list_from_disk_io(&f.path(), false, ctx).unwrap()
}

fn pending(files: &[ImageFile]) -> Vec<String> {
    files
        .iter()
        .filter(|file| file.is_pending)
        .map(|file| file.path.clone())
        .collect()
}

fn stored_pending(f: &Folder) -> usize {
    pending(&list_from_index(&f.path(), false, &complete()).unwrap()).len()
}

/// One photo of every kind the brief of #632 names.
fn every_kind(f: &Folder) {
    for name in [
        "camera", "sidecar", "cleared", "xmp", "xmp0", "both", "copy", "vcopy",
    ] {
        f.raw(&format!("{name}.ARW"), 3);
    }
    f.write("sidecar.ARW.rrdata", EDITED);
    f.write("cleared.ARW.rrdata", CLEARED);
    f.xmp("cleared.xmp", 0, "Red", "Hawaii");
    f.xmp("xmp.xmp", 4, "Red", "Hawaii");
    f.xmp("xmp0.ARW.xmp", 0, "Red", "Hawaii");
    f.write("both.ARW.rrdata", EDITED);
    f.xmp("both.xmp", 2, "Green", "Kauai");
    let copy = virtual_path(&f.file("vcopy.ARW").to_string_lossy(), "abc123");
    fs::write(parse_virtual_path(&copy).1, EDITED).unwrap();
    f.write("clip.mp4", "video");
    f.write("clip.mp4.rrdata", EDITED);
    f.write("film.rrproj", "{}");
}

fn by_name(f: &Folder, files: Vec<ImageFile>) -> Vec<ImageFile> {
    let mut files: Vec<ImageFile> = files
        .into_iter()
        .map(|file| ImageFile {
            path: file.path.replace(&f.path(), ""),
            modified: 0,
            group_id: None,
            ..file
        })
        .collect();
    files.sort_by(|a, b| a.path.cmp(&b.path));
    files
}

#[test]
fn values_read_after_the_rows_are_the_ones_a_complete_listing_shows() {
    let expected = {
        let f = Folder::new();
        every_kind(&f);
        by_name(&f, list(&f, &complete()))
    };
    let f = Folder::new();
    every_kind(&f);
    let names = |files: &[ImageFile]| -> Vec<String> {
        files.iter().map(|file| file.path.clone()).collect()
    };
    let rows = list(&f, &over());
    let waiting = pending(&rows);
    assert_eq!(names(&by_name(&f, rows)), names(&expected));
    // Not the project, and not the original of the clip-less virtual copy twice.
    assert_eq!(waiting.len(), expected.len() - 1, "{waiting:?}");
    assert!(!waiting.iter().any(|path| path.ends_with(".rrproj")));

    assert_eq!(read_values(waiting).len(), expected.len() - 1);
    let filled = list_from_index(&f.path(), false, &complete()).unwrap();
    assert_eq!(by_name(&f, filled), expected);
    let ratings: Vec<u8> = expected.iter().map(|file| file.rating).collect();
    assert!(
        ratings.contains(&4) && ratings.contains(&5) && ratings.contains(&3),
        "{ratings:?}"
    );
    assert!(!f.file("camera.ARW.rrdata").exists());
    assert!(!f.file("xmp.ARW.rrdata").exists());
}

#[test]
fn a_folder_read_in_time_has_no_pending_photos() {
    let f = Folder::new();
    every_kind(&f);
    let ctx = ListingContext {
        fill: Fill::Until(Instant::now() + Duration::from_secs(60)),
        ..complete()
    };
    assert!(pending(&list(&f, &ctx)).is_empty());
}

#[test]
fn callers_that_cannot_wait_get_every_value() {
    let f = Folder::new();
    every_kind(&f);
    let rows = list(&f, &over());
    let paths: Vec<String> = rows.iter().map(|file| file.path.clone()).collect();
    let listed = by_name(&f, read_pending(rows, &AppSettings::default()));
    assert!(pending(&listed).is_empty());
    assert_eq!(stored_pending(&f), 0);

    index::submit_wait(1, |conn| {
        conn.execute_batch("UPDATE images SET pending = 1, rating = 0")
    });
    assert_eq!(by_name(&f, album_images(paths)), listed);
}

#[test]
fn a_pending_photo_shows_what_the_catalog_knew_until_it_is_read() {
    let f = Folder::new();
    f.raw("a.ARW", 3);
    f.xmp("a.xmp", 4, "Red", "Hawaii");
    f.raw("b.ARW", 3);
    f.write("b.ARW.rrdata", EDITED);
    let before = list(&f, &complete());
    f.xmp("a.xmp", 2, "Green", "Kauai");
    // Another app version lists the folder again.
    let ctx = ListingContext {
        key: "new version".into(),
        ..over()
    };
    let rows = list(&f, &ctx);
    assert_eq!(pending(&rows).len(), 2);
    for (row, old) in rows.iter().zip(&before) {
        assert_eq!(shown(row), shown(old));
    }
    let read = read_values(pending(&rows));
    let a = read
        .iter()
        .find(|file| file.path.ends_with("a.ARW"))
        .unwrap();
    assert_eq!(shown(a), (2, "green".into(), "Kauai".into(), false));
}

#[test]
fn a_background_check_leaves_pending_photos_to_the_grid_but_reads_changed_ones() {
    let f = Folder::new();
    f.raw("a.ARW", 3);
    f.raw("b.ARW", 3);
    list(&f, &over());
    let check = ListingContext {
        fill: Fill::Changed,
        ..complete()
    };
    assert!(!refresh_dir(f.dir.path(), &check).unwrap().visible_change);
    assert_eq!(stored_pending(&f), 2);

    // A check that started before the values came in must not make them pending again.
    f.raw("new.ARW", 1);
    let older = scan_dir(f.dir.path(), &check).unwrap().snapshot.unwrap();
    read_values(vec![f.file("a.ARW").to_string_lossy().into_owned()]);
    assert!(write_snapshots(vec![older], true));
    assert_eq!(f.stored("a.ARW").0, 3);
    assert_eq!(f.stored("new.ARW").0, 1);
    assert_eq!(stored_pending(&f), 1);

    f.write("b.ARW.rrdata", EDITED);
    refresh_dir(f.dir.path(), &check).unwrap();
    assert_eq!(f.stored("b.ARW").0, 5);
    assert_eq!(stored_pending(&f), 0);
}

#[test]
fn values_read_before_a_user_change_do_not_replace_it() {
    let f = Folder::new();
    f.raw("a.ARW", 3);
    list(&f, &over());
    let raw = f.file("a.ARW");
    let member = Member::read(raw.to_string_lossy().into_owned()).unwrap();
    let (_, old) = member.listed(member.row().unwrap());
    crate::metadata::sidecar::update_sidecar(&get_primary_sidecar_path(&raw), &raw, |m| {
        m.rating = 1
    })
    .unwrap();
    index::submit_wait(1, move |conn| index::rows::fill_pending(conn, &[old]));
    assert_eq!(f.stored("a.ARW").0, 1);
}

#[test]
fn a_photo_that_cannot_be_reached_stays_pending() {
    let f = Folder::new();
    f.raw("a.ARW", 3);
    let waiting = pending(&list(&f, &over()));
    let away = tempfile::tempdir().unwrap();
    fs::rename(f.file("a.ARW"), away.path().join("a.ARW")).unwrap();
    assert!(read_values(waiting.clone()).is_empty());
    assert_eq!(stored_pending(&f), 1);
    fs::rename(away.path().join("a.ARW"), f.file("a.ARW")).unwrap();
    assert_eq!(read_values(waiting)[0].rating, 3);
    assert_eq!(stored_pending(&f), 0);
}

#[test]
fn a_folder_left_early_is_completed_for_library_searches() {
    let f = Folder::new();
    every_kind(&f);
    let expected = by_name(&f, list(&f, &complete()));
    let f = {
        drop(f);
        Folder::new()
    };
    every_kind(&f);
    list(&f, &over());
    read_rest(f.dir.path(), || false);
    let stored = list_from_index(&f.path(), false, &complete()).unwrap();
    assert_eq!(by_name(&f, stored), expected);
}

#[cfg(unix)]
#[test]
fn photos_that_cannot_be_read_do_not_keep_the_rest_of_a_folder_pending() {
    use std::os::unix::fs::PermissionsExt;
    let f = Folder::new();
    for index in 0..CHUNK {
        f.raw(&format!("a{index:03}.ARW"), 3);
        let sidecar = format!("a{index:03}.ARW.rrdata");
        f.write(&sidecar, EDITED);
        fs::set_permissions(f.file(&sidecar), fs::Permissions::from_mode(0o000)).unwrap();
    }
    f.raw("b.ARW", 3);
    list(&f, &over());
    read_rest(f.dir.path(), || false);
    assert_eq!(f.stored("b.ARW").0, 3);
    assert_eq!(stored_pending(&f), CHUNK);
}

#[cfg(unix)]
#[test]
fn a_dead_link_does_not_keep_a_folder_pending() {
    let f = Folder::new();
    f.raw("a.ARW", 3);
    std::os::unix::fs::symlink("/nowhere/b.ARW", f.file("b.ARW")).unwrap();
    assert!(pending(&list(&f, &complete())).is_empty());
}

#[test]
fn a_photo_waiting_for_its_download_is_not_read_by_the_grid() {
    let f = Folder::new();
    let row = ImageRow {
        pending: true,
        ..default_row("")
    };
    let pending = |name: &str| {
        let source = f.file(name);
        let path = source.to_string_lossy().into_owned();
        image_file(&source, path, 0, 0, false, &row, RowOrigin::Disk).is_pending
    };
    let remote = registry::RemoteImage {
        asset_id: "a".into(),
        listed_asset_id: "a".into(),
        album_id: None,
    };
    for placeholder in ["a.ARW.rrdata", "b.xmp", "c.ARW.xmp"] {
        registry::insert(f.file(placeholder), remote.clone());
    }
    assert_eq!(
        ["a.ARW", "b.ARW", "c.ARW", "d.ARW"].map(pending),
        [false, false, false, true]
    );
    for placeholder in ["a.ARW.rrdata", "b.xmp", "c.ARW.xmp"] {
        registry::remove(&f.file(placeholder));
    }
}

#[test]
fn an_offline_snapshot_never_replaces_values_with_unread_ones() {
    let f = Folder::new();
    f.raw("a.ARW", 3);
    f.raw("b.ARW", 2);
    let before = list(&f, &complete());
    let mut rows = before.clone();
    for row in &mut rows {
        row.rating = 0;
        row.is_pending = true;
    }
    settle_for_snapshot(&mut rows, &before[..1]);
    assert_eq!(
        rows.iter().map(|row| row.rating).collect::<Vec<_>>(),
        [3, 0]
    );
    assert!(pending(&rows).is_empty());
    sync(false);
}

#[test]
fn a_background_check_and_the_grid_do_not_wait_for_each_other() {
    let f = Folder::new();
    f.raw("a.ARW", 3);
    let release = std::sync::RwLock::new(());
    let hold = release.write().unwrap();
    // Every thread the grid lists with is busy.
    rayon::in_place_scope(|scope| {
        scope.spawn_broadcast(|_, _| drop(release.read()));
        let (done, checked) = std::sync::mpsc::channel();
        let (dir, ctx) = (f.dir.path().to_path_buf(), complete());
        std::thread::spawn(move || done.send(refresh_dir(&dir, &ctx).is_some()));
        let result = checked.recv_timeout(std::time::Duration::from_secs(20));
        drop(hold);
        assert_eq!(result, Ok(true));
    });
}

#[cfg(unix)]
#[test]
fn a_photo_whose_edits_cannot_be_read_keeps_its_stars_and_its_edited_mark() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |path: &Path, mode| {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    };
    let f = Folder::new();
    for name in ["a", "both"] {
        f.raw(&format!("{name}.ARW"), 3);
        f.write(&format!("{name}.ARW.rrdata"), EDITED);
    }
    f.xmp("both.xmp", 5, "Blue", "Kyoto");
    let before = list(&f, &complete());
    assert!(before.iter().all(|file| file.rating == 5 && file.is_edited));
    // The next files have the same sizes: without a later time they count as unchanged.
    std::thread::sleep(Duration::from_millis(20));

    let sidecars = ["a.ARW.rrdata", "both.ARW.rrdata"];
    for name in sidecars {
        f.write(name, EDITED.replace("5,\"tags", "2,\"tags"));
        mode(&f.file(name), 0o000);
        assert!(fs::read(f.file(name)).is_err(), "do not run this as root");
    }
    f.xmp("both.xmp", 2, "Blue", "Kyoto");
    let unread = list(&f, &complete());
    for file in &unread {
        assert_eq!((file.rating, file.is_edited), (5, true), "{}", file.path);
    }
    let waiting = pending(&unread);
    assert_eq!(waiting.len(), 2);
    // The grid takes an answer as final, so there is none yet.
    assert!(read_values(waiting.clone()).is_empty());
    index_paths(&waiting);
    for name in sidecars {
        assert_eq!(f.stored(name.trim_end_matches(".rrdata")).0, 5);
        mode(&f.file(name), 0o644);
    }
    assert!(read_values(waiting).iter().all(|file| file.rating == 2));
}
