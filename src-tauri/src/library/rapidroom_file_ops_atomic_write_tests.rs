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

/// Denoised copies and merged photos get their name here (#1205).
#[test]
fn a_new_copy_does_not_take_over_the_xmp_file_of_an_older_one() {
    use super::write_unique_output;
    use crate::metadata::xmp::resolve_xmp_path;

    let new_copy = |others: &[&str]| {
        let dir = tempfile::tempdir().unwrap();
        for name in others {
            fs::write(dir.path().join(name), b"older").unwrap();
        }
        let path = write_unique_output(dir.path(), "X_Denoised", "dng", b"new").unwrap();
        assert_eq!(resolve_xmp_path(&path), None, "{others:?}");
        for name in others {
            assert_eq!(fs::read(dir.path().join(name)).unwrap(), b"older");
        }
        path.file_name().unwrap().to_string_lossy().into_owned()
    };
    let taken = "X_Denoised_1.dng";
    assert_eq!(new_copy(&["X_Denoised.tiff", "X_Denoised.xmp"]), taken);
    assert_eq!(new_copy(&["X_Denoised.XMP"]), taken);
    assert_eq!(new_copy(&["x_denoised.DNG.Xmp"]), taken);
    assert_eq!(
        new_copy(&["X_Denoised.xmp", "X_Denoised_1.dng.xmp"]),
        "X_Denoised_2.dng"
    );
    let free = "X_Denoised.dng";
    assert_eq!(new_copy(&["X_Denoised.tiff", "X_Denoised.tiff.xmp"]), free);
    assert_eq!(new_copy(&["X.ARW", "X.xmp", "X_Denoised_1.xmp"]), free);
}
