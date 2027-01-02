use super::*;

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

// #1433: what was synced is not known now, so nothing is sent, fetched or noted.
#[test]
fn a_sync_state_that_cannot_be_read_now_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("IMG_1.ARW");
    let sidecar = sidecar_of(&source);
    let edits = r#"{"rating": 3, "adjustments": {"exposure": 1.25}}"#;
    fs::write(&sidecar, edits).unwrap();
    fs::create_dir(state_file(&source)).unwrap();
    assert!(local_changes(&source, &load_state(&source)).is_err());
    let remote = entry(json!({"rating": 5, "adjustments": {}}), "t1");
    assert!(apply_remote_locked(&source, &remote).is_err());
    remember(&source, None, &json!({}), Some("t1".into()));
    assert!(state_file(&source).is_dir());
    assert_eq!(fs::read_to_string(&sidecar).unwrap(), edits);
    assert!(copies(dir.path()).is_empty());

    // A damaged one is made again, and the edits of both sides stay.
    fs::remove_dir(state_file(&source)).unwrap();
    fs::write(state_file(&source), "{\"localHash").unwrap();
    let outcome = apply_remote_locked(&source, &remote).unwrap();
    assert_eq!(outcome, RemoteOutcome::KeptAsCopy);
    assert_eq!(fs::read_to_string(&sidecar).unwrap(), edits);
    assert_eq!(load_state(&source).remote_updated_at.as_deref(), Some("t1"));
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
