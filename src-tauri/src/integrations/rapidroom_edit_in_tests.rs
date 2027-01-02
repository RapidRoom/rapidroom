use super::*;

#[test]
fn edit_in_original_ignores_unrelated_existing_and_app_written_images() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("a.jpg");
    let prior = dir.path().join("a-old.jpg");
    fs::write(&source, b"original").unwrap();
    fs::write(&prior, b"before").unwrap();
    let before = snapshot_images(dir.path());

    fs::write(&prior, b"changed size").unwrap();
    fs::create_dir(dir.path().join("export")).unwrap();
    fs::write(dir.path().join("export/b.jpg"), b"unrelated").unwrap();
    fs::write(dir.path().join("apple.jpg"), b"unrelated prefix").unwrap();
    let export = dir.path().join("a_export.tif");
    fs::write(&export, b"app export").unwrap();
    let app_outputs = HashSet::from([output_key(&export).unwrap()]);
    let select = || {
        original_output_candidate(
            &source,
            &before,
            snapshot_images(dir.path()),
            Some(&app_outputs),
        )
        .map(|candidate| candidate.map(|(path, _)| path))
    };
    assert_eq!(select(), Ok(None));

    let candidate = dir.path().join("a.tif");
    fs::write(&candidate, b"external edit").unwrap();
    assert_eq!(select(), Ok(Some(candidate.clone())));
    let nested = dir.path().join("export/a-edit.jpg");
    fs::write(&nested, b"another external edit").unwrap();
    assert_eq!(select(), Err(()));

    let app = EditInApp {
        name: "GIMP".into(),
        path: String::new(),
        args: String::new(),
        mode: EditInMode::Original,
    };
    let sidecar = dir.path().join("a.jpg.rrdata");
    let returned = finish_original(&app, &source, &sidecar, &nested).unwrap();
    assert_eq!(returned, nested);
    assert_eq!(fs::read(returned).unwrap(), b"another external edit");
    let renamed = finish_original(&app, &source, &sidecar, &candidate).unwrap();
    assert_eq!(renamed, dir.path().join("a_GIMP.tif"));
    assert_eq!(fs::read(renamed).unwrap(), b"external edit");
    assert!(!candidate.exists());
    assert_eq!(fs::read(prior).unwrap(), b"changed size");
    assert_eq!(fs::read(export).unwrap(), b"app export");
}

#[test]
fn a_file_from_another_app_keeps_values_that_only_the_xmp_has() {
    let p = crate::metadata::xmp::rapidroom_tests::seed::Listed::new("IMG.jpg");
    let app = EditInApp {
        name: "GIMP".into(),
        path: String::new(),
        args: String::new(),
        mode: EditInMode::Original,
    };
    let output = p.dir.path().join("IMG.tif");
    fs::write(&output, b"external edit").unwrap();
    let renamed = finish_original(&app, &p.photo, &p.sidecar, &output).unwrap();
    let (_, saved) = parse_virtual_path(&renamed.to_string_lossy());
    assert_eq!(crate::metadata::sidecar::load_sidecar(&saved).rating, 4);
    assert!(!p.sidecar.exists());

    // Edits left behind by a file that is gone stay, also when the photo's own `.rrdata` is empty.
    fs::write(&p.sidecar, b"").unwrap();
    fs::remove_file(&renamed).unwrap();
    fs::write(&saved, b"earlier edits").unwrap();
    fs::write(&output, b"external edit").unwrap();
    assert_eq!(
        finish_original(&app, &p.photo, &p.sidecar, &output).unwrap(),
        renamed
    );
    assert_eq!(fs::read(&saved).unwrap(), b"earlier edits");
}

#[test]
fn an_edited_copy_leaves_the_xmp_file_of_an_older_copy_alone() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("a.jpg");
    fs::write(dir.path().join("a_PureRAW.tif"), b"older copy").unwrap();
    fs::write(dir.path().join("a_PureRAW.XMP"), b"its values").unwrap();
    fs::write(
        dir.path().join("a_pureraw (1).dng.xmp"),
        b"of a file that is gone",
    )
    .unwrap();
    let app = EditInApp {
        name: "PureRAW".into(),
        path: String::new(),
        args: String::new(),
        mode: EditInMode::Original,
    };
    assert_eq!(
        output_destination(&app, &source, "dng"),
        dir.path().join("a_PureRAW (2).dng")
    );
}

#[test]
fn a_virtual_copy_on_screen_is_rendered_with_its_edit_on_screen() {
    for path in ["/photos/IMG.ARW", "/photos/IMG.ARW?vc=a1b2c3"] {
        let edit = serde_json::json!({ "exposure": 1.5 });
        let ExportAdjustmentsMode::UseSidecars {
            active_path,
            active_adjustments,
        } = current_edit(path, Some(edit.clone()))
        else {
            panic!("the saved edit has to stay the base");
        };
        // The export compares it with the path it was given.
        assert_eq!(active_path.as_deref(), Some(path));
        assert_eq!(active_adjustments, Some(edit));
    }
}
