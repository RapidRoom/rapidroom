//! Metadata of offline photos: only what the catalog stores, never a read of the photo, its
//! sidecar or its folder.

use super::{HashMap, Path, PathBuf, SortValues, indexed_exif, indexed_sort_values, roots};
use crate::library::offline::is_offline_path;
use crate::library::sidecars::parse_virtual_path;
use chrono::{DateTime, Utc};

const ANY_PHOTO: &str = "";

/// Splits `paths` into offline and online ones. `all_offline`: the caller is showing an offline
/// folder, so none of them may be read.
pub(super) fn split(paths: &[String], all_offline: bool) -> (Vec<String>, Vec<String>) {
    paths
        .iter()
        .cloned()
        .partition(|path| all_offline || is_offline_path(&parse_virtual_path(path).0))
}

/// Outside the library folders, locating a photo's catalog root would probe its volume.
fn in_library(path: &str) -> bool {
    let (source, _) = parse_virtual_path(path);
    roots::library_roots()
        .iter()
        .any(|root| roots::rel_under(&root.mount, &source).is_some())
}

fn cataloged(paths: Vec<String>) -> Vec<String> {
    paths.into_iter().filter(|path| in_library(path)).collect()
}

pub(super) fn exif(paths: Vec<String>) -> HashMap<String, HashMap<String, String>> {
    let paths = cataloged(paths);
    let found = indexed_exif(&paths, ANY_PHOTO);
    paths
        .into_iter()
        .zip(found)
        .filter_map(|(path, exif)| Some((path, exif??)))
        .collect()
}

pub(super) fn sort_values(paths: Vec<String>) -> HashMap<String, SortValues> {
    let paths = cataloged(paths);
    let found = indexed_sort_values(&paths, ANY_PHOTO);
    paths
        .into_iter()
        .zip(found)
        .filter_map(|(path, values)| Some((path, values?)))
        .collect()
}

pub(super) fn creation_dates<'a>(
    sources: impl Iterator<Item = &'a PathBuf>,
) -> HashMap<PathBuf, Option<DateTime<Utc>>> {
    exif(
        sources
            .map(|source| source.to_string_lossy().into_owned())
            .collect(),
    )
    .into_iter()
    .map(|(path, exif)| {
        let date = exif
            .get("DateTimeOriginal")
            .or(exif.get("CreateDate"))
            .and_then(|text| crate::metadata::exif_processing::parse_creation_datetime(text));
        (
            Path::new(&path).to_path_buf(),
            date.map(|date| date.and_utc()),
        )
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use crate::catalog::index::rapidroom_tests::catalog_guard;
    use crate::catalog::index::roots::{Root, RootKind, RootState};
    use crate::library::offline::{OFFLINE_REASON, offline_refusal};

    struct Library {
        _catalog: std::sync::MutexGuard<'static, ()>,
        dir: tempfile::TempDir,
    }

    impl Drop for Library {
        fn drop(&mut self) {
            roots::set_library_roots(Vec::new());
        }
    }

    impl Library {
        fn folder(&self) -> PathBuf {
            self.dir.path().join("photos")
        }

        fn set_state(&self, state: RootState) {
            roots::set_library_roots(vec![Root {
                id: roots::root_id(&self.folder()),
                kind: RootKind::Library,
                mount: self.folder(),
                name: "photos".to_string(),
                network: false,
                rotational: false,
                state,
            }]);
        }

        fn path(&self, name: &str) -> String {
            self.folder().join(name).to_string_lossy().into_owned()
        }

        fn list(&self) -> Vec<ImageFile> {
            list_from_index(
                &self.folder().to_string_lossy(),
                false,
                &ListingContext::current(),
            )
            .unwrap()
        }
    }

    /// A catalog folder with an original, its virtual copy and stored EXIF, now offline. The
    /// files stay on disk with other values, so any read of them shows up in the results.
    fn offline_library(catalog_override: Option<&str>) -> Library {
        let library = Library {
            _catalog: catalog_guard(),
            dir: tempfile::tempdir().unwrap(),
        };
        fs::create_dir(library.folder()).unwrap();
        library.set_state(RootState::Online);
        fs::write(library.path("a.ARW"), b"raw").unwrap();
        fs::write(library.path("b.ARW"), b"raw").unwrap();
        let sidecar = |date: Option<&str>| {
            serde_json::json!({ "version": 1, "rating": 0, "adjustments": null,
                "capture_time_override": date, "exif": { "Model": "from disk", "ISO": "1" } })
            .to_string()
        };
        fs::write(library.path("a.ARW.rrdata"), sidecar(catalog_override)).unwrap();
        fs::write(library.path("a.ARW.abc123.rrdata"), sidecar(None)).unwrap();
        list_from_disk_io(
            &library.folder().to_string_lossy(),
            false,
            &ListingContext::current(),
        )
        .unwrap();
        let file = index::rows::FileRef::of(Path::new(&library.path("a.ARW"))).unwrap();
        index::submit_wait(1, move |conn| {
            let id = conn.query_row(
                "SELECT file_id FROM files JOIN dirs USING (dir_id) WHERE root_id = ?1 AND name = 'a.ARW'",
                [&file.root.id],
                |row| row.get(0),
            )?;
            let exif = HashMap::from([
                ("Model".to_string(), "ILCE-7CM2".to_string()),
                ("PhotographicSensitivity".to_string(), "800".to_string()),
                ("DateTimeOriginal".to_string(), "2026:12:05 10:00:00".to_string()),
            ]);
            index::rows::store_exif(conn, id, &exif, &exif_columns(&exif))
        })
        .unwrap();
        library.set_state(RootState::Offline);
        fs::write(
            library.path("a.ARW.rrdata"),
            sidecar(Some("2001-01-01T00:00:00")),
        )
        .unwrap();
        library
    }

    #[test]
    fn offline_photos_get_stored_exif_and_sort_values_without_disk_reads() {
        let library = offline_library(None);
        let paths = [
            library.path("a.ARW"),
            library.path("a.ARW?vc=abc123"),
            library.path("b.ARW"),
        ];
        let exif = exif_for_paths(&paths, false, false, false);
        assert_eq!(exif[&paths[0]]["Model"], "ILCE-7CM2");
        assert_eq!(exif[&paths[1]]["Model"], "ILCE-7CM2");
        assert!(!exif.contains_key(&paths[2]));

        let values = sort_values_for_paths(&paths, false, false);
        assert_eq!(values.len(), 3);
        assert_eq!(
            (values[0].1, values[1].1, values[2].1),
            (Some(800), Some(800), None)
        );
        assert!(values[0].0.is_some());

        let dates = super::creation_dates([PathBuf::from(&paths[0])].iter());
        let date = dates[Path::new(&paths[0])].unwrap();
        assert_eq!(date.to_rfc3339(), "2026-12-05T10:00:00+00:00");
    }

    #[test]
    fn offline_virtual_copies_use_the_stored_photo_date() {
        for stored in [None, Some("2026-03-03T12:00:00")] {
            let library = offline_library(stored);
            let images = library.list();
            assert_eq!(images.len(), 3);
            for image in &images {
                assert!(image.is_offline);
                let expected = stored.filter(|_| image.path.contains("a.ARW"));
                assert_eq!(
                    image.capture_time_override.as_deref(),
                    expected,
                    "{}",
                    image.path
                );
            }
        }
    }

    #[test]
    fn offline_catalog_roots_refuse_writes_without_being_opened() {
        let library = offline_library(None);
        let root = library.folder().to_string_lossy().into_owned();
        let parent = library.dir.path().to_string_lossy().into_owned();
        let rate = serde_json::json!({ "paths": [library.path("a.ARW?vc=abc123")], "rating": 3 });
        let import =
            serde_json::json!({ "sourcePaths": ["/card/b.arw"], "destinationFolder": root });
        let refused = |command: &str, args: &serde_json::Value| offline_refusal(command, args);
        assert_eq!(refused("set_rating_for_paths", &rate), Some(OFFLINE_REASON));
        assert_eq!(refused("import_files", &import), Some(OFFLINE_REASON));
        let whole_parent = serde_json::json!({ "path": parent });
        for command in ["copy_folder", "delete_folder"] {
            assert_eq!(refused(command, &whole_parent), Some(OFFLINE_REASON));
        }
        assert_eq!(refused("create_folder", &whole_parent), None);
        assert_eq!(refused("load_metadata", &rate), None);

        library.set_state(RootState::Online);
        assert_eq!(refused("set_rating_for_paths", &rate), None);
        assert_eq!(refused("delete_folder", &whole_parent), None);
    }

    /// Keyword renames, catalog imports and undo name no path that the command guard could see.
    #[test]
    fn writers_without_a_path_argument_refuse_an_offline_library() {
        use crate::library::file_ops::{write_file_atomic_unmerged, write_unique_output};
        let library = offline_library(None);
        let sidecar = PathBuf::from(library.path("a.ARW.rrdata"));
        let before = fs::read(&sidecar).unwrap();
        let journal = library.dir.path().join("undo.json");
        let renamed = serde_json::json!({ "renamedAt": "1", "outcome": { "files": [
            { "from": library.path("old.ARW"), "to": library.path("a.ARW") }], "images": [] } });
        fs::write(&journal, renamed.to_string()).unwrap();
        let link = library.dir.path().join("link.rrdata");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&sidecar, &link).unwrap();

        assert!(write_file_atomic_unmerged(&sidecar, b"{}").is_err());
        #[cfg(unix)]
        assert!(write_file_atomic_unmerged(&link, b"{}").is_err());
        assert!(write_unique_output(&library.folder(), "a_denoised", "tiff", b"job").is_err());
        assert!(crate::library::batch_rename::undo_from_journal(&journal).is_err());
        assert_eq!(fs::read(&sidecar).unwrap(), before);
        assert!(!Path::new(&library.path("old.ARW")).exists());

        library.set_state(RootState::Online);
        write_file_atomic_unmerged(&sidecar, b"{}").unwrap();
        write_unique_output(&library.folder(), "a_denoised", "tiff", b"job").unwrap();
        crate::library::batch_rename::undo_from_journal(&journal).unwrap();
        assert!(Path::new(&library.path("old.ARW")).exists());
    }

    #[test]
    fn only_local_library_folders_leave_offline_browsing_to_the_catalog() {
        let library = offline_library(None);
        let local = "24 1 0:22 / / rw - btrfs /dev/sda2 rw\n";
        let mounted = format!(
            "{local}40 24 8:1 / {} rw - ext4 /dev/sdb1 rw\n",
            library.folder().display()
        );
        let covered = |folder: &Path, mounts: &str| {
            crate::library::offline::catalog_covers_with(folder, mounts)
        };
        assert!(covered(&library.folder(), local));
        assert!(!covered(&library.folder(), &mounted));
        assert!(!covered(library.dir.path(), local));
    }
}
