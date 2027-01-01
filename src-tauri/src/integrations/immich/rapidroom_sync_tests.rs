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
}
