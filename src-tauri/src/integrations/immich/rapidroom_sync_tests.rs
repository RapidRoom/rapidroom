use super::*;
use crate::integrations::immich::rapidroom_test_server::{ID, TestServer, answer};

fn entry(value: Value, updated_at: &str) -> MetadataEntry {
    MetadataEntry {
        key: EDITS_KEY.to_string(),
        value,
        updated_at: updated_at.to_string(),
    }
}

fn copies(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            let name = p.file_name().unwrap().to_string_lossy().into_owned();
            name.starts_with("IMG_1.ARW.")
                && name.ends_with(".rrdata")
                && name != "IMG_1.ARW.rrdata"
        })
        .collect()
}

// #422: a local save that lands while a remote edit is being applied must survive,
// and the remote edit must be kept as a conflict copy instead of overwriting it.
#[test]
fn local_save_during_remote_apply_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("IMG_1.ARW");
    fs::write(&source, b"raw").unwrap();
    let sidecar = sidecar_of(&source);
    let synced = json!({"rating": 1, "adjustments": {"exposure": 0.0}});
    fs::write(&sidecar, serde_json::to_vec_pretty(&synced).unwrap()).unwrap();
    remember(
        &source,
        modified_ms(&sidecar).unwrap(),
        &synced,
        Some("t0".into()),
    );

    // The editor holds the sidecar lock for its save transaction.
    let editor = crate::metadata::sidecar::lock_sidecar(&sidecar).unwrap();
    let worker = {
        let source = source.clone();
        std::thread::spawn(move || {
            apply_remote_locked(
                &source,
                &entry(json!({"rating": 5, "adjustments": {}}), "t1"),
            )
        })
    };
    std::thread::sleep(Duration::from_millis(200));
    let local = json!({"rating": 3, "adjustments": {"exposure": 1.0}});
    crate::library::file_ops::write_file_atomic_unmerged(
        &sidecar,
        &serde_json::to_vec_pretty(&local).unwrap(),
    )
    .unwrap();
    drop(editor);

    assert_eq!(worker.join().unwrap().unwrap(), RemoteOutcome::KeptAsCopy);
    let on_disk: Value = serde_json::from_slice(&fs::read(&sidecar).unwrap()).unwrap();
    assert_eq!(on_disk, local, "the local save must not be overwritten");
    let copies = copies(dir.path());
    assert_eq!(copies.len(), 1);
    let copy: Value = serde_json::from_slice(&fs::read(&copies[0]).unwrap()).unwrap();
    assert_eq!(copy["rating"], 5);
}

#[test]
fn unchanged_local_edit_takes_the_remote_edit() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("IMG_1.ARW");
    fs::write(&source, b"raw").unwrap();
    let sidecar = sidecar_of(&source);
    let synced = json!({"rating": 1, "exif": {"Model": "X"}});
    fs::write(&sidecar, serde_json::to_vec_pretty(&synced).unwrap()).unwrap();
    remember(
        &source,
        modified_ms(&sidecar).unwrap(),
        &shared(synced),
        Some("t0".into()),
    );

    let outcome = apply_remote_locked(&source, &entry(json!({"rating": 4}), "t1")).unwrap();
    assert_eq!(outcome, RemoteOutcome::Applied);
    let on_disk: Value = serde_json::from_slice(&fs::read(&sidecar).unwrap()).unwrap();
    assert_eq!(on_disk["rating"], 4);
    assert_eq!(on_disk["exif"]["Model"], "X");
    assert!(copies(dir.path()).is_empty());
    assert_eq!(
        apply_remote_locked(&source, &entry(json!({"rating": 4}), "t1")).unwrap(),
        RemoteOutcome::AlreadyApplied
    );
}

// #1421: the server was set up again from a backup, or moved with one.
#[test]
fn an_older_edit_on_the_server_does_not_replace_the_newer_one_here() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("IMG_1.ARW");
    let sidecar = sidecar_of(&source);
    let synced = json!({"rating": 5, "adjustments": {"exposure": 1.0}});
    fs::write(&sidecar, synced.to_string()).unwrap();
    let sent = Some("2026-12-02T10:00:00.000Z".into());
    remember(&source, modified_ms(&sidecar).unwrap(), &synced, sent);
    let current = load_state(&source);
    assert!(local_changes(&source, &current).unwrap().is_none());

    let older = entry(json!({"rating": 2}), "2026-12-01T10:00:00+00:00");
    let outcome = apply_remote_locked(&source, &older).unwrap();
    assert_eq!(outcome, RemoteOutcome::KeptAsCopy);
    let here: Value = serde_json::from_slice(&fs::read(&sidecar).unwrap()).unwrap();
    assert_eq!(here, synced);
    assert_eq!(copies(dir.path()).len(), 1);
    // It goes to the server again.
    let unsent = local_changes(&source, &load_state(&source)).unwrap();
    assert_eq!(unsent, Some(synced));
    let again = apply_remote_locked(&source, &older).unwrap();
    assert_eq!(again, RemoteOutcome::AlreadyApplied);
}

// #1193: edits that can't be read are neither "none" nor "unchanged".
#[test]
fn edits_that_cannot_be_read_are_neither_replaced_nor_sent() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("IMG_1.ARW");
    fs::write(&source, b"raw").unwrap();
    let sidecar = sidecar_of(&source);
    let edits = r#"{"rating": 3, "exif": {"Model": "X"}, "adjustments": {"exposure": 1.25}}"#;
    fs::write(&sidecar, edits).unwrap();
    let remote = entry(json!({"rating": 5, "adjustments": {}}), "t1");

    crate::metadata::sidecar::read_faults::fail(1);
    assert!(local_changes(&source, &load_state(&source)).is_err());
    crate::metadata::sidecar::read_faults::fail(1);
    assert!(apply_remote_locked(&source, &remote).is_err());
    assert_eq!(fs::read_to_string(&sidecar).unwrap(), edits);
    assert!(copies(dir.path()).is_empty());

    assert_eq!(
        apply_remote_locked(&source, &remote).unwrap(),
        RemoteOutcome::KeptAsCopy
    );
    assert_eq!(fs::read_to_string(&sidecar).unwrap(), edits);
    let copy = fs::read(&copies(dir.path())[0]).unwrap();
    let copy: Value = serde_json::from_slice(&copy).unwrap();
    assert_eq!(copy["copyNumber"]["number"], 1);
}

// #1302: a star on a photo that was never fetched joins the edits on the server.
#[test]
fn a_star_given_before_the_edits_are_fetched_is_added_to_them() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("IMG_1.ARW");
    let sidecar = sidecar_of(&source);
    let star =
        r#"{"version": 2, "rating": 4, "adjustments": null, "tags": ["color:red", "user:Sea"]}"#;
    fs::write(&sidecar, star).unwrap();
    let edits = json!({
        "rating": 1,
        "adjustments": {"exposure": 1.25},
        "tags": ["color:blue", "user:Hilo"],
        "title": "Lava",
    });

    let outcome = apply_remote_locked(&source, &entry(edits, "t1")).unwrap();
    assert_eq!(outcome, RemoteOutcome::Applied);
    assert!(copies(dir.path()).is_empty());
    // Still to be sent, as one edit with the one from the server.
    let sent = local_changes(&source, &load_state(&source)).unwrap();
    assert_eq!(
        sent,
        Some(json!({
            "rating": 4,
            "adjustments": {"exposure": 1.25},
            "tags": ["user:Hilo", "color:red", "user:Sea"],
            "title": "Lava",
        }))
    );
}

#[test]
fn a_title_alone_is_sent_and_kept_when_the_edits_are_fetched() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("IMG_1.ARW");
    let title =
        r#"{"version": 2, "rating": 0, "adjustments": null, "tags": null, "title": "Lava"}"#;
    fs::write(sidecar_of(&source), title).unwrap();
    let sent = local_changes(&source, &load_state(&source))
        .unwrap()
        .unwrap();
    assert_eq!(sent["title"], "Lava");

    let edits = json!({"rating": 3, "adjustments": {"exposure": 1.25}});
    apply_remote_locked(&source, &entry(edits, "t1")).unwrap();
    let saved = read_edits(&sidecar_of(&source)).unwrap().unwrap();
    assert_eq!(
        (&saved["title"], &saved["rating"]),
        (&json!("Lava"), &json!(3))
    );
}

#[test]
fn the_photo_s_own_edits_are_sent_with_a_copy_beside_it_or_before_it_is_downloaded() {
    let cache = tempfile::tempdir().unwrap();
    let id = |n: u8| format!("00000000-0000-0000-0000-00000000000{n}");
    for (n, files) in [
        // #1301: the denoised copy has an edit of its own.
        (
            1,
            &[
                "IMG_1_Denoised.tiff",
                "IMG_1_Denoised.tiff.rrdata",
                "IMG_1.ARW",
                "IMG_1.ARW.rrdata",
            ][..],
        ),
        // #1302: only a star so far.
        (2, &["IMG_2.ARW.rrdata"][..]),
        (
            3,
            &[
                "IMG_3_Denoised.tiff",
                "IMG_3_Denoised.tiff.rrdata",
                "IMG_3.ARW",
            ][..],
        ),
    ] {
        fs::create_dir(cache.path().join(id(n))).unwrap();
        for file in files {
            fs::write(cache.path().join(id(n)).join(file), "{}").unwrap();
        }
    }
    let mut unsent = unsent_edits(cache.path());
    unsent.sort();
    assert_eq!(
        unsent,
        [
            (id(1), cache.path().join(id(1)).join("IMG_1.ARW")),
            (id(2), cache.path().join(id(2)).join("IMG_2.ARW")),
        ]
    );
}

/// An Immich server on which another computer has edited the photo. `refuses`: it lets edits be
/// read but not changed.
async fn edited_elsewhere(edits: Value, refuses: bool) -> TestServer {
    let entry = json!({ "key": EDITS_KEY, "value": edits, "updatedAt": "t1" }).to_string();
    TestServer::start(move |request| {
        if request.contains(" /api/server/version ") {
            answer(200, r#"{"major": 2, "minor": 5, "patch": 0}"#)
        } else if request.starts_with("PUT") && refuses {
            answer(
                403,
                r#"{"message": "Missing required permission: asset.update"}"#,
            )
        } else if request.starts_with("PUT") {
            answer(
                200,
                r#"[{"key": "rapidraw", "value": {}, "updatedAt": "t2"}]"#,
            )
        } else if request.contains("/metadata/") {
            answer(200, &entry)
        } else if request.contains("/users/me") {
            answer(200, r#"{"id": "me", "name": "", "email": ""}"#)
        } else {
            answer(
                200,
                &format!(
                    r#"{{"id": "{ID}", "type": "IMAGE", "originalFileName": "a", "ownerId": "me"}}"#
                ),
            )
        }
    })
    .await
}

fn client_of(server: &TestServer) -> ImmichClient {
    ImmichClient::new(&server.url, "test-key").unwrap()
}

fn virtual_copies(source: &Path) -> Vec<Value> {
    super::super::commands::virtual_copies(source)
        .iter()
        .map(|copy| {
            let (_, sidecar) = crate::library::sidecars::parse_virtual_path(copy);
            read_edits(&sidecar).unwrap().unwrap()
        })
        .collect()
}

/// A photo or video with an edit that was sent, and a newer one that was not.
fn edited_here(folder: &Path, name: &str) -> PathBuf {
    let source = folder.join(name);
    fs::write(&source, b"file").unwrap();
    let edits = r#"{"rating": 2, "adjustments": {"exposure": -0.5}}"#;
    fs::write(sidecar_of(&source), edits).unwrap();
    remember(&source, None, &json!({"rating": 1}), Some("t0".into()));
    source
}

// #1408
#[tokio::test]
async fn a_video_that_was_edited_on_two_computers_keeps_both_edits() {
    let server = edited_elsewhere(json!({"rating": 5}), false).await;
    let client = client_of(&server);
    let dir = tempfile::tempdir().unwrap();
    let video = edited_here(dir.path(), "clip.mp4");
    let told = Mutex::new(0);
    let tell = |news: News| {
        assert!(matches!(news, News::KeptAsCopy));
        *told.lock().unwrap() += 1;
    };
    assert!(push_telling(&client, ID, &video, &tell).await.unwrap());
    assert_eq!(*told.lock().unwrap(), 1);
    assert_eq!(server.count("PUT"), 1);
    let own = read_edits(&sidecar_of(&video)).unwrap().unwrap();
    assert_eq!(own["rating"], 2);
    let copies = virtual_copies(&video);
    assert_eq!((copies.len(), &copies[0]["rating"]), (1, &json!(5)));
}

#[tokio::test]
async fn an_uploaded_video_that_immich_has_with_edits_keeps_both_edits() {
    let server = edited_elsewhere(json!({"rating": 5}), false).await;
    let client = client_of(&server);
    let dir = tempfile::tempdir().unwrap();
    let edits = dir.path().join("local.mp4.rrdata");
    fs::write(&edits, r#"{"rating": 2}"#).unwrap();
    let target = dir.path().join("clip.mp4");
    adopt_telling(&client, ID, &target, &edits, true, &|_| {})
        .await
        .unwrap();
    assert_eq!(server.count("PUT"), 0);
    let shown = read_edits(&sidecar_of(&target)).unwrap().unwrap();
    assert_eq!(shown["rating"], 5);
    assert_eq!(virtual_copies(&target)[0]["rating"], 2);
}

// #1412
#[tokio::test]
async fn edits_that_immich_refuses_make_one_copy_and_one_message_and_wait() {
    let server = edited_elsewhere(json!({"rating": 5}), true).await;
    let client = client_of(&server);
    let cache = tempfile::tempdir().unwrap();
    let folder = cache.path().join(ID);
    fs::create_dir(&folder).unwrap();
    let source = edited_here(&folder, "IMG_1.ARW");
    let errors = Mutex::new(Vec::new());
    let tell = |_: &Path, news: News| {
        if let News::NotSent(error) = news {
            errors.lock().unwrap().push(error.to_string());
        }
    };
    let sent = |waits| send_all(&client, cache.path(), waits, false, &tell);
    for _ in 0..3 {
        let status = sent(true).await;
        assert_eq!((status.pending, status.offline), (1, false));
    }
    assert_eq!(server.count("PUT"), 2);
    assert_eq!(virtual_copies(&source).len(), 1);

    // Before the window closes, or once the photo is changed again, it does not wait.
    assert_eq!(sent(false).await.pending, 1);
    assert_eq!(server.count("PUT"), 3);
    let changed = std::time::SystemTime::now() + Duration::from_secs(5);
    let sidecar = fs::File::options()
        .write(true)
        .open(sidecar_of(&source))
        .unwrap();
    sidecar.set_modified(changed).unwrap();
    sent(true).await;
    assert_eq!(server.count("PUT"), 4);
    assert_eq!(virtual_copies(&source).len(), 1);
    let errors = errors.into_inner().unwrap();
    assert_eq!(errors.len(), 1);
    assert!(errors[0].contains("asset.update"), "{}", errors[0]);
}

// #1414
#[test]
fn every_kind_of_first_edit_is_sent_and_kept_when_the_edits_are_fetched() {
    for (key, value) in [
        ("capture_time_override", json!("2027-01-01T10:00:00")),
        ("stack", json!({"id": "s"})),
        ("snapshots", json!([{"name": "Before"}])),
        ("denoise", json!({"strength": 50})),
        ("exportFraming", json!({"ratio": 1})),
        ("cleared", json!(["title"])),
        ("rating_is_explicit", json!(true)),
        ("flag_is_explicit", json!(true)),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("IMG_1.ARW");
        let edit = json!({"version": 2, "rating": 0, "adjustments": null, key: value});
        fs::write(sidecar_of(&source), edit.to_string()).unwrap();
        // An older version took it for no edit and remembered that.
        let modified = modified_ms(&sidecar_of(&source)).unwrap();
        remember(&source, modified, &edit, None);
        let unsent = local_changes(&source, &load_state(&source)).unwrap();
        assert_eq!(unsent, Some(edit), "{key}");

        apply_remote_locked(&source, &entry(json!({"creator": "Kai"}), "t1")).unwrap();
        let saved = read_edits(&sidecar_of(&source)).unwrap().unwrap();
        assert_eq!(saved[key], value, "{key}");
    }
    // What the app writes for a photo that was only looked at is no edit.
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("IMG_1.ARW");
    let looked_at = r#"{"version": 2, "rating": 0, "adjustments": null, "tags": null, "exif": {"Model": "X"}, "exif_stamp": [1, 2]}"#;
    fs::write(sidecar_of(&source), looked_at).unwrap();
    for _ in 0..2 {
        let unsent = local_changes(&source, &load_state(&source)).unwrap();
        assert_eq!(unsent, None);
    }
}

#[test]
fn a_star_on_an_uploaded_png_is_sent_before_it_is_opened() {
    let cache = tempfile::tempdir().unwrap();
    let folder = cache.path().join(ID);
    fs::create_dir(&folder).unwrap();
    let scan = folder.join("scan.png");
    fs::write(&scan, b"png").unwrap();
    fs::write(sidecar_of(&scan), r#"{"rating": 4}"#).unwrap();
    // Uploaded with an older version: the next look at the album notes the name.
    super::super::files::note_original(&scan);
    assert_eq!(unsent_edits(cache.path()), [(ID.to_string(), scan)]);
}

// #1412: a server that wakes its disks up answers the first question too late.
#[tokio::test]
async fn edits_that_failed_once_are_sent_in_the_next_round_without_a_message() {
    let failed = std::sync::atomic::AtomicBool::new(false);
    let server = TestServer::start(move |request| {
        if request.contains(" /api/server/version ") {
            answer(200, r#"{"major": 2, "minor": 5, "patch": 0}"#)
        } else if !failed.swap(true, Ordering::SeqCst) {
            answer(504, "")
        } else if request.starts_with("PUT") {
            answer(
                200,
                r#"[{"key": "rapidraw", "value": {}, "updatedAt": "t1"}]"#,
            )
        } else {
            answer(404, "")
        }
    })
    .await;
    let client = client_of(&server);
    let cache = tempfile::tempdir().unwrap();
    let folder = cache.path().join(ID);
    fs::create_dir(&folder).unwrap();
    edited_here(&folder, "IMG_1.ARW");
    let told = AtomicBool::new(false);
    let tell = |_: &Path, _: News| told.store(true, Ordering::SeqCst);
    let first = send_all(&client, cache.path(), true, false, &tell).await;
    let second = send_all(&client, cache.path(), true, false, &tell).await;
    assert_eq!((first.pending, second.pending), (1, 0));
    assert!(!told.load(Ordering::SeqCst));
}

// #1412: the cached photo can have an edit that Immich did not take.
#[tokio::test]
async fn a_file_that_is_added_again_does_not_replace_an_edit_that_was_not_sent() {
    let server = TestServer::start(|request| {
        if request.starts_with("PUT") {
            answer(403, "{}")
        } else {
            answer(404, "{}")
        }
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("IMG_1.ARW");
    fs::write(sidecar_of(&target), r#"{"rating": 5}"#).unwrap();
    let edits = dir.path().join("local.ARW.rrdata");
    fs::write(&edits, r#"{"rating": 2}"#).unwrap();
    let _ = adopt_telling(&client_of(&server), ID, &target, &edits, true, &|_| {}).await;
    let shown = read_edits(&sidecar_of(&target)).unwrap().unwrap();
    assert_eq!(shown["rating"], 5);
    assert_eq!(virtual_copies(&target)[0]["rating"], 2);
}

// #1412: the last try before the window closes can meet the one that is under way.
#[tokio::test]
async fn two_tries_at_once_make_one_copy() {
    let server = edited_elsewhere(json!({"rating": 5}), false).await;
    let client = client_of(&server);
    let dir = tempfile::tempdir().unwrap();
    let source = edited_here(dir.path(), "IMG_1.ARW");
    let push = || push_telling(&client, ID, &source, &|_| {});
    let (one, two) = tokio::join!(push(), push());
    one.unwrap();
    two.unwrap();
    assert_eq!(virtual_copies(&source).len(), 1);
}

// #1414: a star given and taken back here, after another computer had edited the photo.
#[tokio::test]
async fn a_star_that_was_taken_back_does_not_replace_the_edits_on_the_server() {
    let edits = json!({"rating": 4, "title": "Lava", "adjustments": {"exposure": 1.25}});
    let server = edited_elsewhere(edits, false).await;
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("IMG_1.ARW");
    let taken_back = r#"{"version": 2, "rating": 0, "adjustments": null, "rating_is_explicit": true, "cleared": ["rating", "title", "caption"]}"#;
    fs::write(sidecar_of(&source), taken_back).unwrap();

    push_telling(&client_of(&server), ID, &source, &|_| {})
        .await
        .unwrap();
    let sent = server.requests();
    let sent = sent.iter().filter(|request| request.starts_with("PUT"));
    assert!(sent.into_iter().all(|request| request.contains("1.25")));
    assert!(virtual_copies(&source).is_empty());
    let saved = read_edits(&sidecar_of(&source)).unwrap().unwrap();
    assert_eq!(saved["adjustments"]["exposure"], 1.25);
    assert_eq!(saved["title"], "Lava");
    // Only the caption: the server has the others.
    assert_eq!(saved["cleared"], json!(["caption"]));
}
