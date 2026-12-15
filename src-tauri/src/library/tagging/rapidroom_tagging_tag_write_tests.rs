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
