
use super::write_file_atomic;
use std::fs;

fn leftover_temp_files(dir: &std::path::Path) -> usize {
    fs::read_dir(dir)
        .unwrap()
        .filter(|entry| {
            entry
                .as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".rr-")
        })
        .count()
}

#[test]
fn replaces_contents_and_keeps_permissions() {
    let dir = tempfile::tempdir().unwrap();
    let sidecar = dir.path().join("photo.cr3.rrdata");
    write_file_atomic(&sidecar, b"{\"rating\":1}").unwrap();
    assert_eq!(fs::read_to_string(&sidecar).unwrap(), "{\"rating\":1}");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&sidecar).unwrap().permissions().mode() & 0o777,
            0o644
        );
        fs::set_permissions(&sidecar, fs::Permissions::from_mode(0o664)).unwrap();
    }
    write_file_atomic(&sidecar, b"{\"rating\":5}").unwrap();
    assert_eq!(fs::read_to_string(&sidecar).unwrap(), "{\"rating\":5}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&sidecar).unwrap().permissions().mode() & 0o777,
            0o664
        );
    }
    assert_eq!(leftover_temp_files(dir.path()), 0);
}

#[cfg(unix)]
#[test]
fn writes_through_a_symlinked_sidecar() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("shared.rrdata");
    let link = dir.path().join("photo.cr3.rrdata");
    fs::write(&target, r#"{"rating":1}"#).unwrap();
    std::os::unix::fs::symlink(&target, &link).unwrap();

    write_file_atomic(&link, br#"{"rating":2}"#).unwrap();
    assert!(
        fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(fs::read_to_string(&target).unwrap(), r#"{"rating":2}"#);
}

#[test]
fn failed_replace_keeps_the_existing_entry() {
    let dir = tempfile::tempdir().unwrap();
    // A directory cannot be replaced by a file, so the final rename fails.
    let occupied = dir.path().join("photo.cr3.rrdata");
    fs::create_dir(&occupied).unwrap();
    fs::write(occupied.join("keep"), "kept").unwrap();

    assert!(write_file_atomic(&occupied, b"new").is_err());
    assert_eq!(fs::read_to_string(occupied.join("keep")).unwrap(), "kept");
    assert_eq!(leftover_temp_files(dir.path()), 0);
}
