use super::*;

fn test_session(server_url: &str) -> Arc<Session> {
    let settings = ImmichSettings {
        server_url: server_url.to_string(),
        ..Default::default()
    };
    Arc::new(Session {
        server: server_id(&settings),
        client: Arc::new(ImmichClient::new(server_url, "test-key").unwrap()),
        settings,
        cache_dir: PathBuf::new(),
    })
}

#[test]
fn settings_change_during_session_build_rejects_the_stale_session() {
    reset_session(false);
    let generation = SESSION_GENERATION.load(Ordering::Acquire);
    let stale = test_session("http://old.example");
    apply_settings(&ImmichSettings {
        server_url: "http://new.example".into(),
        ..Default::default()
    });

    assert!(cache_session(stale, generation).is_none());
    assert!(current_session().is_none());
    let generation = SESSION_GENERATION.load(Ordering::Acquire);
    let current = test_session("http://new.example");
    assert_eq!(
        cache_session(current, generation).unwrap().server,
        server_id(&ImmichSettings {
            server_url: "http://new.example".into(),
            ..Default::default()
        })
    );
    reset_session(false);
}

fn unopened(cache: &Path, n: u8, name: &str) -> String {
    let id = format!("00000000-0000-0000-0000-00000000134{n}");
    let photo = cache.join(&id).join(name);
    let image = registry::RemoteImage {
        listed_asset_id: id.clone(),
        asset_id: id,
        album_id: None,
    };
    registry::insert(photo.clone(), image);
    photo.to_string_lossy().into_owned()
}

// #1348: the folder of a photo that nobody has opened is not there yet.
#[test]
fn every_action_reaches_photos_that_were_never_opened() {
    use crate::library::sidecars::{
        apply_adjustments_to_path, parse_virtual_path, reset_adjustments_for_path,
        update_keyword_metadata_for_paths,
    };
    use crate::metadata::sidecar::{apply_user_rating, update_sidecar_file, write_style_sidecar};
    use serde_json::{Value, json};
    let cache = tempfile::tempdir().unwrap();
    let settings = crate::app::settings::AppSettings::default();
    let sidecar = |path: &str| parse_virtual_path(path).1;
    let read = |path: &str| -> Value {
        serde_json::from_slice(&std::fs::read(sidecar(path)).unwrap()).unwrap()
    };

    let starred = unopened(cache.path(), 0, "scan.png");
    update_sidecar_file(&sidecar(&starred), |metadata| {
        apply_user_rating(metadata, 3)
    })
    .unwrap();
    assert_eq!(read(&starred)["rating"], 3);

    let tagged = [1, 2].map(|n| unopened(cache.path(), n, "IMG.ARW"));
    let unsaved = update_keyword_metadata_for_paths(&tagged, |metadata| {
        metadata.meta.keywords.push(vec!["Sea".into()]);
    })
    .unwrap();
    assert!(unsaved.is_empty());
    assert_eq!(read(&tagged[1])["tags"], json!(["user:Sea"]));

    let pasted = unopened(cache.path(), 3, "IMG.jpg");
    let marks = crate::library::rapidroom_batch_undo::mark_in_test(1_348_001);
    crate::library::rapidroom_batch_undo::in_batch(&marks, &pasted, || {
        let edit = json!({ "exposure": 0.5 });
        apply_adjustments_to_path(&pasted, &edit, false, &settings, None, &Default::default())
    })
    .unwrap();
    assert_eq!(read(&pasted)["adjustments"]["exposure"], 0.5);
    for (undo, exposure) in [(true, None), (false, Some(0.5))] {
        let swapped =
            crate::library::rapidroom_batch_undo::swap_in_test(1_348_001, undo, &settings);
        assert_eq!(swapped, [1, 0, 0, 0]);
        let adjustments = &read(&pasted)["adjustments"];
        let now = adjustments.get("exposure").and_then(Value::as_f64);
        assert_eq!(now.filter(|value| *value != 0.0), exposure);
    }

    let reset = unopened(cache.path(), 4, "IMG.jpg");
    reset_adjustments_for_path(&reset, false, &settings, None).unwrap();
    assert!(sidecar(&reset).is_file());

    let styled = unopened(cache.path(), 5, "IMG.jpg");
    let edit = Some(json!({ "contrast": 10 }));
    write_style_sidecar(&sidecar(&styled), Value::Null, edit, "Style", None).unwrap();
    assert_eq!(read(&styled)["adjustments"]["contrast"], 10);

    // No picture was downloaded, and each edit will be sent, also that of a PNG.
    let sent = sync::unsent_edits(cache.path());
    assert_eq!(sent.len(), 6);
    assert!(sent.iter().all(|(_, photo)| !photo.exists()));
}

#[test]
fn the_edits_of_a_photo_are_asked_for_once_before_a_batch() {
    let cache = tempfile::tempdir().unwrap();
    let [first, second] = [6, 7].map(|n| unopened(cache.path(), n, "IMG.ARW"));
    ASKED.lock().unwrap().insert(PathBuf::from(&second));
    let paths = [
        first.clone(),
        format!("{first}?vc=a1b2c3"),
        second,
        "/photos/local.ARW".to_string(),
    ];
    assert_eq!(not_asked_yet(&paths), [PathBuf::from(first)]);
}

// #1348: the crop set in the camera and the defaults for a camera lie in the file. Saved without
// them, the edit would never get them.
#[test]
fn a_first_edit_that_needs_the_file_is_not_saved_without_it() {
    use crate::library::sidecars::{
        apply_adjustments_to_path, parse_virtual_path, reset_adjustments_for_path,
    };
    let cache = tempfile::tempdir().unwrap();
    let settings = crate::app::settings::AppSettings::default();
    let edit = serde_json::json!({ "exposure": 0.5 });
    let paste = |path: &str| {
        apply_adjustments_to_path(path, &edit, false, &settings, None, &Default::default())
    };
    let sony = unopened(cache.path(), 8, "IMG.ARW");
    assert_eq!(paste(&sony).unwrap_err(), NOT_DOWNLOADED);
    assert!(!parse_virtual_path(&sony).1.exists());
    // With an edit from the server, the photo has started already; a reset starts again.
    let sidecar = parse_virtual_path(&sony).1;
    std::fs::create_dir_all(sidecar.parent().unwrap()).unwrap();
    std::fs::write(&sidecar, r#"{"adjustments": {"contrast": 10}}"#).unwrap();
    paste(&sony).unwrap();
    assert!(reset_adjustments_for_path(&sony, false, &settings, None).is_err());
    reset_adjustments_for_path(&sony, true, &settings, None).unwrap();
}

#[test]
fn what_a_photo_had_is_known_once_the_server_answered() {
    let cache = tempfile::tempdir().unwrap();
    let source = PathBuf::from(unopened(cache.path(), 9, "IMG.jpg"));
    assert!(!is_known(&source));
    std::fs::create_dir_all(source.parent().unwrap()).unwrap();
    let state = source.with_file_name(".immich-sync.json");
    std::fs::write(&state, r#"{"remoteUpdatedAt": "2027-01-01"}"#).unwrap();
    assert!(is_known(&source));
    std::fs::remove_file(&state).unwrap();
    ASKED.lock().unwrap().insert(source.clone());
    assert!(is_known(&source));
}

// #1414: another computer can have given it a star since.
#[test]
fn a_photo_is_asked_for_again_once_the_album_was_loaded_again() {
    let source = PathBuf::from("/cache/listed-again/IMG.jpg");
    ASKED.lock().unwrap().insert(source.clone());
    ask_again([source.as_path()].into_iter());
    assert!(!ASKED.lock().unwrap().contains(&source));
}

// #1409
#[test]
fn a_virtual_copy_goes_to_the_trash_with_its_history_when_the_photo_is_deleted() {
    let dir = tempfile::tempdir().unwrap();
    for name in [
        "IMG.ARW.rrdata",
        "IMG.ARW.a1b2c3.rrdata",
        "IMG.ARW.a1b2c3.rrhistory",
        ".last-used",
    ] {
        std::fs::write(dir.path().join(name), "{}").unwrap();
    }
    let mut trashed = trash::only_here(&dir.path().join("IMG.ARW"));
    trashed.sort();
    let copy = |end: &str| dir.path().join(format!("IMG.ARW.a1b2c3.{end}"));
    assert_eq!(trashed, [copy("rrdata"), copy("rrhistory")]);
}
