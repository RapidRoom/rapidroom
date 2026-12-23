use super::*;

#[test]
fn paths_that_could_not_be_written_are_reported_and_the_rest_are_saved() {
    let dir = tempfile::tempdir().unwrap();
    let good_a = dir.path().join("a.jpg");
    let good_b = dir.path().join("b.jpg");
    let bad = dir.path().join("missing").join("c.jpg");
    std::fs::write(&good_a, b"x").unwrap();
    std::fs::write(&good_b, b"x").unwrap();
    let paths: Vec<String> = [&good_a, &bad, &good_b]
        .iter()
        .map(|p| p.to_string_lossy().to_string())
        .collect();

    let tag = "user:2026".to_string();
    let failed =
        modify_tags_for_paths(&paths, None, "add tag", None, |tags| tags.push(tag.clone()));
    assert_eq!(failed, vec![bad.to_string_lossy().to_string()]);
    for photo in [&good_a, &good_b] {
        let (_, sidecar) = parse_virtual_path(&photo.to_string_lossy());
        assert_eq!(
            crate::metadata::sidecar::load_sidecar(&sidecar).legacy_tags(),
            Some(vec![tag.clone()])
        );
    }

    let failed = modify_tags_for_paths(&paths, None, "remove tag", Some(&tag), |tags| {
        tags.retain(|t| t != &tag)
    });
    assert_eq!(failed, vec![bad.to_string_lossy().to_string()]);
}

#[test]
fn clearing_tags_indexes_the_rating_imported_during_sync() {
    use crate::catalog::index;
    use crate::metadata::sidecar;

    let _catalog = index::rapidroom_tests::catalog_guard();
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("clear-and-merge.ARW");
    let path = sidecar::get_primary_sidecar_path(&source);
    fs::write(&source, []).unwrap();
    let saved = sidecar::update_sidecar_file(&path, |m| {
        m.rating = 3;
        m.keywords = vec![vec!["Beach".into()]];
    })
    .unwrap();
    assert!(xmp::sync_metadata_to_xmp(&source, &path, &saved, true));
    let packet = source.with_extension("xmp");
    let external = fs::read_to_string(&packet)
        .unwrap()
        .replace(r#"Rating="3""#, r#"Rating="5""#);
    fs::write(&packet, external).unwrap();
    assert_eq!(
        clear_tags_in_tree(dir.path().to_str().unwrap(), Some(true), |_| false).unwrap(),
        1
    );
    assert_eq!(sidecar::load_sidecar(&path).rating, 5);
    index::flush();
    let rating = index::get()
        .unwrap()
        .read(|conn| {
            conn.query_row(
                "SELECT images.rating FROM images JOIN files USING (file_id) WHERE files.name = ?1",
                ["clear-and-merge.ARW"],
                |row| row.get::<_, i64>(0),
            )
        })
        .unwrap();
    assert_eq!(rating, 5);
    index::note_paths_deleted(&[source]);
    index::flush();
}

#[test]
fn keywords_cleared_while_xmp_sync_was_off_stay_cleared() {
    use crate::metadata::xmp::rapidroom_tests::seed::{Listed, xmp_sync};

    let p = Listed::new("IMG.ARW");
    crate::metadata::sidecar::update_sidecar_file(&p.sidecar, |_| {}).unwrap();
    p.sync();
    xmp_sync(false);
    let keep_labels = |tag: &str| tag.starts_with(COLOR_TAG_PREFIX);
    assert_eq!(
        clear_tags_in_tree(p.dir.path().to_str().unwrap(), None, keep_labels).unwrap(),
        1
    );
    xmp_sync(true);
    p.sync();
    let cleared = (4, Some("red".to_string()), vec![]);
    assert_eq!(p.values(), [cleared.clone(), cleared]);
}
