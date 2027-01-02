use super::*;
use std::collections::BTreeMap;
use std::fs;

/// Names and contents of what is in the folder.
fn files(folder: &Path) -> BTreeMap<String, Vec<u8>> {
    let entries = fs::read_dir(folder).unwrap().map(|entry| entry.unwrap());
    entries
        .map(|entry| {
            let name = entry.file_name().into_string().unwrap();
            (name, fs::read(entry.path()).unwrap())
        })
        .collect()
}

#[test]
fn a_damaged_file_is_set_aside_once_and_named() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("list.json");
    assert!(read::<Vec<u32>>(&path).unwrap().is_empty());
    for damaged in [&b""[..], b"\0\0\0\0", b"[1, 2, 3", b"{}"] {
        fs::write(&path, damaged).unwrap();
        assert!(read::<Vec<u32>>(&path).unwrap().is_empty());
        let notices = take_notices_in(dir.path());
        let copy = notices[0].copy.clone().unwrap();
        assert_eq!((notices.len(), &notices[0].file), (1, &path));
        assert_eq!(fs::read(&copy).unwrap(), damaged);
        // The next start has nothing to read, to copy or to say.
        let before = files(dir.path());
        assert!(!path.exists());
        assert!(read::<Vec<u32>>(&path).unwrap().is_empty());
        assert_eq!(files(dir.path()), before);
        assert!(take_notices_in(dir.path()).is_empty());
    }
    assert_eq!(copies_of(&path).len(), KEPT);
}

#[test]
fn the_entries_that_can_be_read_stay() {
    let dir = tempfile::tempdir().unwrap();
    let list = dir.path().join("list.json");
    fs::write(&list, r#"["a", {"from": "a newer version"}, "b"]"#).unwrap();
    assert_eq!(read::<Vec<String>>(&list).unwrap(), ["a", "b"]);
    let map = dir.path().join("map.json");
    fs::write(&map, r#"{"a": "1", "b": 2}"#).unwrap();
    let kept = BTreeMap::from([("a".to_string(), "1".to_string())]);
    assert_eq!(read::<BTreeMap<String, String>>(&map).unwrap(), kept);
    assert_eq!(take_notices_in(dir.path()).len(), 2);
    // Also for the next start.
    assert_eq!(read::<Vec<String>>(&list).unwrap(), ["a", "b"]);
    assert_eq!(read::<BTreeMap<String, String>>(&map).unwrap(), kept);
    assert!(take_notices_in(dir.path()).is_empty());
}

#[test]
fn a_file_that_cannot_be_read_now_stays_as_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("list.json");
    fs::create_dir(&path).unwrap();
    assert!(read::<Vec<u32>>(&path).is_err());
    assert!(read_replaceable::<Vec<u32>>(&path).is_err());
    assert!(path.is_dir() && take_notices_in(dir.path()).is_empty());
}

#[cfg(unix)]
#[test]
fn a_damaged_file_that_cannot_be_set_aside_is_not_taken_for_an_empty_one() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("list.json");
    fs::write(&path, "[1, 2").unwrap();
    let mode = |mode| fs::set_permissions(dir.path(), fs::Permissions::from_mode(mode)).unwrap();
    mode(0o500);
    let is_root = fs::write(dir.path().join("probe"), "").is_ok();
    let result = read::<Vec<u32>>(&path);
    mode(0o700);
    if !is_root {
        assert!(result.is_err());
        assert_eq!(fs::read(&path).unwrap(), b"[1, 2");
    }
}
