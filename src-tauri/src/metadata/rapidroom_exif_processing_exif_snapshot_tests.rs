use super::*;
use crate::metadata::sidecar::read_exif_data;
use std::time::{Duration, SystemTime};

fn tiff_with_make(make: &[u8; 5]) -> Vec<u8> {
    let mut value = make.to_vec();
    value.push(0);
    rating_samples::tiff(true, &[(0x010f, 2, 6, value)])
}

fn set_mtime(path: &Path, time: SystemTime) {
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(time)
        .unwrap();
}

fn make(exif: &HashMap<String, String>) -> &str {
    exif["Make"].trim_matches('"')
}

/// IFD0 holding only the Exif IFD pointer, followed by an Exif IFD.
fn tiff_with_exif_ifd(entries: &[(u16, u16, u32, Vec<u8>)]) -> Vec<u8> {
    let mut out = b"II".to_vec();
    out.extend(42u16.to_le_bytes());
    out.extend(8u32.to_le_bytes());
    out.extend(1u16.to_le_bytes());
    let exif_at = 8 + 2 + 12 + 4;
    out.extend(0x8769u16.to_le_bytes());
    out.extend(4u16.to_le_bytes());
    out.extend(1u32.to_le_bytes());
    out.extend((exif_at as u32).to_le_bytes());
    out.extend(0u32.to_le_bytes());
    out.extend((entries.len() as u16).to_le_bytes());
    let mut data_offset = exif_at + 2 + entries.len() * 12 + 4;
    let mut data: Vec<u8> = Vec::new();
    for (tag, kind, count, value) in entries {
        out.extend(tag.to_le_bytes());
        out.extend(kind.to_le_bytes());
        out.extend(count.to_le_bytes());
        if value.len() <= 4 {
            let mut inline = value.clone();
            inline.resize(4, 0);
            out.extend(inline);
        } else {
            out.extend((data_offset as u32).to_le_bytes());
            data_offset += value.len();
            data.extend(value);
        }
    }
    out.extend(0u32.to_le_bytes());
    out.extend(data);
    out
}

#[test]
fn focal_length_is_not_fabricated_as_35mm_equivalent() {
    let rational = [18000u32.to_le_bytes(), 1000u32.to_le_bytes()].concat();
    let without_equivalent = tiff_with_exif_ifd(&[(0x920a, 5, 1, rational.clone())]);
    let map = extract_metadata(&without_equivalent).unwrap();
    assert_eq!(map["FocalLength"], "18");
    assert!(!map.contains_key("FocalLengthIn35mmFilm"));

    let with_equivalent = tiff_with_exif_ifd(&[
        (0x920a, 5, 1, rational),
        (0xa405, 3, 1, 29u16.to_le_bytes().to_vec()),
    ]);
    let map = extract_metadata(&with_equivalent).unwrap();
    assert_eq!(map["FocalLength"], "18");
    assert!(map["FocalLengthIn35mmFilm"].starts_with("29"));
}

#[test]
fn changed_source_replaces_a_stamped_snapshot_and_keeps_user_fields() {
    let dir = tempfile::tempdir().unwrap();
    let image = dir.path().join("photo.tif");
    fs::write(&image, tiff_with_make(b"Canon")).unwrap();
    update_primary_metadata(&image, true, |_| {}).unwrap();
    let first = read_exif_data(&image.to_string_lossy(), &fs::read(&image).unwrap());
    assert_eq!(make(&first), "Canon");
    assert_eq!(
        load_primary_metadata(&image).exif_stamp,
        get_file_stamp(&image)
    );
    update_primary_metadata(&image, false, |m| {
        let exif = m.exif.as_mut().unwrap();
        exif.insert("Artist".into(), "Me".into());
    })
    .unwrap();
    assert_eq!(make(&read_rrexif_sidecar(&image).unwrap()), "Canon");

    fs::write(&image, tiff_with_make(b"Nikon")).unwrap();
    set_mtime(&image, SystemTime::now() + Duration::from_secs(5));
    let after = read_rrexif_sidecar(&image).unwrap();
    assert_eq!(make(&after), "Nikon");
    assert_eq!(after["Artist"], "Me");
    let stored = load_primary_metadata(&image);
    assert_eq!(make(stored.exif.as_ref().unwrap()), "Nikon");
    assert_eq!(stored.exif_stamp, get_file_stamp(&image));
}

#[test]
fn unstamped_snapshot_is_refreshed_only_when_the_source_is_newer() {
    let dir = tempfile::tempdir().unwrap();
    let image = dir.path().join("photo.tif");
    fs::write(&image, tiff_with_make(b"Nikon")).unwrap();
    set_mtime(&image, SystemTime::now() - Duration::from_secs(60));
    update_primary_metadata(&image, true, |m| {
        m.exif = Some(HashMap::from([
            ("Make".to_string(), "Canon".to_string()),
            ("Artist".to_string(), "Me".to_string()),
        ]));
        m.exif_stamp = None;
    })
    .unwrap();
    assert_eq!(make(&read_rrexif_sidecar(&image).unwrap()), "Canon");
    assert!(load_primary_metadata(&image).exif_stamp.is_none());

    set_mtime(&image, SystemTime::now() + Duration::from_secs(5));
    let after = read_rrexif_sidecar(&image).unwrap();
    assert_eq!(make(&after), "Nikon");
    assert_eq!(after["Artist"], "Me");
    assert_eq!(
        load_primary_metadata(&image).exif_stamp,
        get_file_stamp(&image)
    );
}

#[test]
fn refresh_merges_from_the_locked_sidecar_and_takes_new_file_values() {
    let dir = tempfile::tempdir().unwrap();
    let image = dir.path().join("photo.tif");
    let mut artist = b"Studio".to_vec();
    artist.push(0);
    let mut nikon = b"Nikon".to_vec();
    nikon.push(0);
    fs::write(
        &image,
        rating_samples::tiff(true, &[(0x010f, 2, 6, nikon), (0x013b, 2, 7, artist)]),
    )
    .unwrap();
    let old = HashMap::from([("Make".to_string(), "Canon".to_string())]);
    update_primary_metadata(&image, true, |m| {
        let mut edited = old.clone();
        edited.insert("Copyright".into(), "Me".into());
        m.exif = Some(edited);
        m.exif_stamp = None;
    })
    .unwrap();

    // `old` is the copy read before the lock; the Copyright edit landed after it.
    let after = refresh_exif_snapshot(&image, old);
    assert_eq!(make(&after), "Nikon");
    assert_eq!(after["Artist"].trim_matches('"'), "Studio");
    assert_eq!(after["Copyright"], "Me");
    assert_eq!(load_primary_metadata(&image).exif, Some(after));
}

/// Every file under `root` with its bytes and mtime, so a rewrite with equal bytes shows.
fn tree(root: &Path) -> std::collections::BTreeMap<PathBuf, (Option<Vec<u8>>, SystemTime)> {
    walkdir::WalkDir::new(root)
        .into_iter()
        .filter_map(Result::ok)
        .map(|entry| {
            let bytes = entry
                .file_type()
                .is_file()
                .then(|| fs::read(entry.path()).unwrap());
            let modified = entry.metadata().unwrap().modified().unwrap();
            (entry.path().to_path_buf(), (bytes, modified))
        })
        .collect()
}

/// Makes a folder read-only for the test and restores it afterwards so the tempdir can go.
#[cfg(unix)]
struct ReadOnlyDir(PathBuf);

#[cfg(unix)]
impl ReadOnlyDir {
    /// `None` when the folder stays writable anyway (running as root).
    fn lock(path: &Path) -> Option<Self> {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o555)).unwrap();
        let guard = Self(path.to_path_buf());
        let probe = path.join("probe");
        if fs::write(&probe, b"").is_ok() {
            let _ = fs::remove_file(probe);
            return None;
        }
        Some(guard)
    }
}

#[cfg(unix)]
impl Drop for ReadOnlyDir {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755));
    }
}

#[cfg(unix)]
#[test]
fn failed_write_back_serves_the_file_exif_without_parsing_it_again() {
    let dir = tempfile::tempdir().unwrap();
    let image = dir.path().join("photo.tif");
    fs::write(&image, tiff_with_make(b"Canon")).unwrap();
    update_primary_metadata(&image, true, |m| {
        m.exif = Some(HashMap::from([
            ("Make".to_string(), "Canon".to_string()),
            ("Artist".to_string(), "Me".to_string()),
        ]));
        m.exif_stamp = get_file_stamp(&image);
    })
    .unwrap();
    fs::write(&image, tiff_with_make(b"Nikon")).unwrap();
    set_mtime(&image, SystemTime::now() + Duration::from_secs(5));
    let nikon_mtime = fs::metadata(&image).unwrap().modified().unwrap();
    let sidecar = get_primary_sidecar_path(&image);
    let sidecar_before = fs::read(&sidecar).unwrap();

    let Some(_readonly) = ReadOnlyDir::lock(dir.path()) else {
        return;
    };
    let first = read_rrexif_sidecar(&image).unwrap();
    assert_eq!(make(&first), "Nikon");
    assert_eq!(first["Artist"], "Me");
    assert_eq!(fs::read(&sidecar).unwrap(), sidecar_before);

    // Same size and mtime, different tag: only a second parse would see "Leica".
    fs::write(&image, tiff_with_make(b"Leica")).unwrap();
    set_mtime(&image, nikon_mtime);
    assert_eq!(get_file_stamp(&image).unwrap().0, {
        nikon_mtime
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    });
    let second = read_rrexif_sidecar(&image).unwrap();
    assert_eq!(make(&second), "Nikon", "the file was parsed again");
    assert_eq!(second["Artist"], "Me");

    // A real change to the file is picked up again.
    fs::write(&image, tiff_with_make(b"Sony!")).unwrap();
    set_mtime(&image, nikon_mtime + Duration::from_secs(5));
    assert_eq!(make(&read_rrexif_sidecar(&image).unwrap()), "Sony!");
    assert_eq!(fs::read(&sidecar).unwrap(), sidecar_before);
}

#[cfg(unix)]
#[test]
fn write_back_works_again_once_the_folder_is_writable() {
    let dir = tempfile::tempdir().unwrap();
    let image = dir.path().join("photo.tif");
    fs::write(&image, tiff_with_make(b"Canon")).unwrap();
    update_primary_metadata(&image, true, |m| {
        m.exif = Some(HashMap::from([("Make".to_string(), "Canon".to_string())]));
        m.exif_stamp = get_file_stamp(&image);
    })
    .unwrap();
    fs::write(&image, tiff_with_make(b"Nikon")).unwrap();
    set_mtime(&image, SystemTime::now() + Duration::from_secs(5));

    let Some(readonly) = ReadOnlyDir::lock(dir.path()) else {
        return;
    };
    assert_eq!(make(&read_rrexif_sidecar(&image).unwrap()), "Nikon");
    assert_eq!(
        make(load_primary_metadata(&image).exif.as_ref().unwrap()),
        "Canon"
    );
    drop(readonly);

    // The file changes again once the folder is writable: the refresh is saved.
    fs::write(&image, tiff_with_make(b"Leica")).unwrap();
    set_mtime(&image, SystemTime::now() + Duration::from_secs(10));
    assert_eq!(make(&read_rrexif_sidecar(&image).unwrap()), "Leica");
    let stored = load_primary_metadata(&image);
    assert_eq!(make(stored.exif.as_ref().unwrap()), "Leica");
    assert_eq!(stored.exif_stamp, get_file_stamp(&image));
}

#[test]
fn read_only_reads_never_write_and_return_the_stored_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path();

    // A stale stamped snapshot whose Make no longer matches the file.
    let stale = folder.join("stale.tif");
    fs::write(&stale, tiff_with_make(b"Canon")).unwrap();
    update_primary_metadata(&stale, true, |m| {
        m.exif = Some(HashMap::from([("Make".to_string(), "Canon".to_string())]));
        m.exif_stamp = get_file_stamp(&stale);
    })
    .unwrap();
    fs::write(&stale, tiff_with_make(b"Nikon")).unwrap();
    set_mtime(&stale, SystemTime::now() + Duration::from_secs(5));

    // A sidecar a normal read would auto-heal: one EXIF value over the 500-byte limit.
    let bloated = folder.join("bloated.tif");
    fs::write(&bloated, tiff_with_make(b"Canon")).unwrap();
    fs::write(
            get_primary_sidecar_path(&bloated),
            format!(
                r#"{{"version":1,"rating":0,"adjustments":{{}},"exif":{{"Make":"Canon","MakerNote":"{}"}}}}"#,
                "x".repeat(900)
            ),
        )
        .unwrap();

    // A legacy `.rrexif` a normal read would migrate and delete.
    let legacy = folder.join("legacy.tif");
    fs::write(&legacy, tiff_with_make(b"Canon")).unwrap();
    fs::write(get_rrexif_path(&legacy), r#"{"Make":"Canon"}"#).unwrap();

    // A photo with no stored EXIF at all.
    let bare = folder.join("bare.tif");
    fs::write(&bare, tiff_with_make(b"Nikon")).unwrap();

    // Folder-cache entries: one current, one stale (its file changed after it was cached).
    let cached = folder.join("cached.tif");
    let cached_stale = folder.join("cached-stale.tif");
    for path in [&cached, &cached_stale] {
        fs::write(path, tiff_with_make(b"Nikon")).unwrap();
        save_exif_to_rrcache(
            path,
            HashMap::from([("Make".to_string(), "Cached".to_string())]),
        );
    }
    set_mtime(&cached_stale, SystemTime::now() + Duration::from_secs(5));
    // Settle the seeding itself, so only the reads below can mark the folder dirty.
    crate::metadata::exif_cache::flush_all_dirty_caches();
    assert!(!crate::metadata::exif_cache::folder_cache_is_dirty(folder));

    let before = tree(folder);
    assert_eq!(
        make(&read_rrexif_sidecar_read_only(&cached).unwrap()),
        "Cached"
    );
    assert!(read_rrexif_sidecar_read_only(&cached_stale).is_none());
    assert_eq!(
        make(&read_rrexif_sidecar_read_only(&stale).unwrap()),
        "Canon"
    );
    assert_eq!(
        make(&read_rrexif_sidecar_read_only(&bloated).unwrap()),
        "Canon"
    );
    assert_eq!(
        make(&read_rrexif_sidecar_read_only(&legacy).unwrap()),
        "Canon"
    );
    assert!(read_rrexif_sidecar_read_only(&bare).is_none());
    for path in [&stale, &bloated, &legacy, &bare, &cached, &cached_stale] {
        let bytes = fs::read(path).unwrap();
        let exif =
            crate::metadata::sidecar::read_exif_data_read_only(&path.to_string_lossy(), &bytes);
        assert!(!exif.is_empty(), "{}", path.display());
    }
    assert_eq!(tree(folder), before);
    // Reading a stale folder-cache entry would have removed it and marked the folder dirty.
    assert!(!crate::metadata::exif_cache::folder_cache_is_dirty(folder));
    assert!(get_rrexif_path(&legacy).exists());
    assert!(!get_primary_sidecar_path(&bare).exists());
}

#[test]
fn derived_target_drops_a_copied_stamp_when_the_source_has_no_exif() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.bin");
    let target = dir.path().join("target.tif");
    fs::write(&source, b"no exif").unwrap();
    fs::write(&target, tiff_with_make(b"Nikon")).unwrap();
    update_primary_metadata(&target, true, |m| m.exif_stamp = Some((1, 2))).unwrap();
    write_rrexif_sidecar(&source.to_string_lossy(), &target).unwrap();
    assert!(load_primary_metadata(&target).exif_stamp.is_none());
}

/// A lens set outside the app counts before anything has read the file again (#1259, #1342):
/// for the lookup, for the editor's Auto lens, and for the batch writers.
#[test]
fn a_changed_file_gets_its_own_lens_before_the_snapshot_is_refreshed() {
    use little_exif::exif_tag::ExifTag;
    use little_exif::rational::uR64;
    crate::adjustments::lens_correction::init_test_lensfun_db();
    let dir = tempfile::tempdir().unwrap();
    let image = dir.path().join("adapted.jpg");
    let write = |lens: &str| {
        image::RgbImage::new(2, 1).save(&image).unwrap();
        let mut tags = little_exif::metadata::Metadata::new();
        tags.set_tag(ExifTag::Make("NIKON CORPORATION".into()));
        tags.set_tag(ExifTag::Model("NIKON D7100".into()));
        tags.set_tag(ExifTag::LensModel(lens.into()));
        tags.set_tag(ExifTag::FocalLength(vec![uR64 {
            nominator: 18,
            denominator: 1,
        }]));
        tags.write_to_file(&image).unwrap();
    };
    let auto = serde_json::json!({
        "lensCorrectionMode": "auto",
        "cameraLensCorrectionVersion": 3,
    });
    let has_lens = || {
        crate::render::geometry::get_geometry_params_from_json(image.to_str().unwrap(), &auto)
            .lens
            .is_some()
    };
    write("No Such Lens 1mm");
    update_primary_metadata(&image, true, |_| {}).unwrap();
    read_exif_data(&image.to_string_lossy(), &fs::read(&image).unwrap());
    update_primary_metadata(&image, false, |m| {
        let exif = m.exif.as_mut().unwrap();
        exif.insert("Artist".into(), "Edited in the app".into());
    })
    .unwrap();
    assert!(!has_lens());
    write("AF-S DX VR Zoom-Nikkor 18-105mm f/3.5-5.6G ED");
    set_mtime(&image, SystemTime::now() + Duration::from_secs(5));

    let sidecar = get_primary_sidecar_path(&image);
    let saved = fs::read(&sidecar).unwrap();
    assert!(has_lens());
    let (exif, is_current) = query_exif(&sidecar, &image);
    let exif = exif.unwrap();
    assert!(is_current);
    assert!(exif["LensModel"].contains("18-105mm"));
    assert_eq!(exif["Artist"], "Edited in the app");
    let stored = load_primary_metadata(&image);
    let mut adjustments = auto.clone();
    crate::library::sidecars::resolve_lens_params_in_adjustments(
        &mut adjustments,
        &stored.exif,
        &stored.exif_stamp,
        crate::adjustments::lens_correction::database(),
        &image,
    );
    assert!(
        adjustments["lensModel"]
            .as_str()
            .unwrap()
            .contains("18-105")
    );
    // None of this writes.
    assert_eq!(fs::read(&sidecar).unwrap(), saved);
}

/// The listing and the panel can find another photo there at the same time (#1347).
#[test]
fn a_second_refresh_keeps_the_note_of_the_photo_an_edit_was_made_for() {
    use crate::metadata::{rapidroom_edit_of::KEY, sidecar};
    let dir = tempfile::tempdir().unwrap();
    let image = dir.path().join("photo.jpg");
    std::fs::write(&image, [1; 3]).unwrap();
    let sidecar = sidecar::get_primary_sidecar_path(&image);
    sidecar::update_sidecar_file(&sidecar, |metadata| metadata.meta.rating = 3).unwrap();
    std::fs::write(&image, [1; 4]).unwrap();
    let exif = HashMap::from([
        (
            "DateTimeOriginal".to_string(),
            "2027:01:01 12:00:00".to_string(),
        ),
        ("SubSecTimeOriginal".to_string(), "120".to_string()),
    ]);
    sidecar::update_sidecar_file(&sidecar, |metadata| metadata.exif = Some(exif.clone())).unwrap();
    for _ in 0..2 {
        refresh_exif_snapshot(&image, exif.clone());
        let stored = sidecar::load_sidecar(&sidecar);
        assert!(stored.extra.contains_key(KEY));
    }
}
