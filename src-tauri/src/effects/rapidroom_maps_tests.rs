
use super::*;

#[test]
fn map_references_cannot_leave_the_cache_folder() {
    let dir = tempfile::tempdir().unwrap();
    let _cache = lock_cache_dir_for_test(dir.path().to_path_buf());
    let outside = dir.path().join("secret.png");
    RgbaImage::new(2, 2).save(&outside).unwrap();

    for name in [
        "../secret.png",
        "a/b.png",
        "/etc/passwd",
        outside.to_str().unwrap(),
        "..",
        "",
    ] {
        assert!(map_file_path(name).is_none(), "{name:?} must be refused");
        assert!(decode_data_url(&format!("{MAP_REFERENCE_PREFIX}{name}")).is_none());
    }

    let name = map_file_name(EffectMapKind::Depth, "abc");
    let path = map_file_path(&name).unwrap();
    assert_eq!(path.parent().unwrap(), dir.path().join("ai_maps"));
}
