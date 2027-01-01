use super::*;
use crate::catalog::index::rapidroom_tests::catalog_guard;
use crate::metadata::exif_processing::rating_samples;
use crate::metadata::sidecar::{
    ImageMetadata, read_exif_data, try_load_stamped, update_sidecar_file,
};
use std::sync::mpsc;

/// A photo with camera data in the file but not yet in its `.rrdata`, as after an import.
struct Move {
    _catalog: std::sync::MutexGuard<'static, ()>,
    dir: tempfile::TempDir,
    source: PathBuf,
    dest: PathBuf,
}

const EDITS: &str = r#"{"version":1,"rating":4,"adjustments":{"exposure":0.5}}"#;

impl Move {
    fn new() -> Self {
        let _catalog = catalog_guard();
        let dir = tempfile::tempdir().unwrap();
        let (source, dest) = (dir.path().join("from/P1.tif"), dir.path().join("to/P1.tif"));
        for photo in [&source, &dest] {
            fs::create_dir(photo.parent().unwrap()).unwrap();
        }
        let make = (0x010f, 2, 6, b"Canon\0".to_vec());
        fs::write(&source, rating_samples::tiff(true, &[make])).unwrap();
        fs::write(sidecar(&source), EDITS).unwrap();
        Self {
            _catalog,
            dir,
            source,
            dest,
        }
    }

    /// Runs `meanwhile` while the photo itself goes over: its sidecar is in the target folder by
    /// then, and nothing has been removed yet.
    fn run(&self, hard_links: bool, meanwhile: impl Fn()) -> Result<(), String> {
        let is_photo = |from: &Path| from == self.source;
        let (moved, result) = move_files_on_disk_with_ops(
            &[self.source.to_string_lossy().into_owned()],
            &self.dir.path().join("to").to_string_lossy(),
            |from, to| {
                if !hard_links {
                    return Err(std::io::Error::other("another disk"));
                }
                fs::hard_link(from, to)?;
                if is_photo(from) {
                    meanwhile();
                }
                Ok(())
            },
            |from, to| {
                fs::copy(from, to)?;
                if is_photo(from) {
                    meanwhile();
                }
                Ok(())
            },
        );
        assert_eq!(moved.len(), usize::from(result.is_ok()));
        result
    }

    /// What the app does when it lists the photo under that name.
    fn show_camera_data(&self, photo: &Path) {
        let bytes = fs::read(&self.source).unwrap();
        let exif = read_exif_data(&photo.to_string_lossy(), &bytes);
        assert!(exif["Make"].contains("Canon"));
    }

    fn assert_moved_with_edits(&self) -> crate::metadata::sidecar::ImageMetadata {
        let left: Vec<_> = fs::read_dir(self.dir.path().join("from"))
            .unwrap()
            .collect();
        assert!(left.is_empty(), "left behind: {left:?}");
        assert!(self.dest.is_file());
        let (metadata, _) = try_load_stamped(&sidecar(&self.dest)).unwrap();
        assert_eq!(metadata.rating, 4);
        assert_eq!(metadata.adjustments["exposure"], 0.5);
        metadata
    }
}

fn sidecar(photo: &Path) -> PathBuf {
    crate::metadata::sidecar::get_primary_sidecar_path(photo)
}

#[test]
fn camera_data_stored_during_a_move_goes_along() {
    for hard_links in [true, false] {
        let photo = Move::new();
        let result = photo.run(hard_links, || {
            photo.show_camera_data(&photo.source);
            assert_ne!(fs::read_to_string(sidecar(&photo.source)).unwrap(), EDITS);
        });
        assert_eq!(result, Ok(()), "hard links: {hard_links}");
        let metadata = photo.assert_moved_with_edits();
        assert!(metadata.exif.unwrap()["Make"].contains("Canon"));
    }
}

#[test]
fn camera_data_stored_in_the_target_folder_does_not_stop_the_move() {
    for hard_links in [true, false] {
        let photo = Move::new();
        let result = photo.run(hard_links, || photo.show_camera_data(&photo.dest));
        assert_eq!(result, Ok(()), "hard links: {hard_links}");
        let metadata = photo.assert_moved_with_edits();
        assert!(metadata.exif.unwrap()["Make"].contains("Canon"));
    }
}

#[test]
fn a_rating_that_is_being_saved_is_waited_for() {
    let photo = Move::new();
    let result = std::thread::scope(|scope| {
        photo.run(true, || {
            let (started, saving) = mpsc::channel();
            let sidecar = sidecar(&photo.source);
            scope.spawn(move || {
                let save = |metadata: &mut ImageMetadata| {
                    started.send(()).unwrap();
                    std::thread::sleep(std::time::Duration::from_millis(200));
                    metadata.title = "Island".into();
                };
                update_sidecar_file(&sidecar, save).unwrap();
            });
            saving.recv().unwrap();
        })
    });
    assert_eq!(result, Ok(()));
    let metadata = photo.assert_moved_with_edits();
    assert_eq!(metadata.title, "Island");
}

#[test]
fn a_copy_changed_by_another_program_stops_the_move_and_loses_nothing() {
    const OTHER: &str = r#"{"version":1,"rating":2,"adjustments":{},"exif":{"Make":"Canon"}}"#;
    for (hard_links, also_the_source) in [(true, false), (false, false), (true, true)] {
        let photo = Move::new();
        let result = photo.run(hard_links, || {
            fs::remove_file(sidecar(&photo.dest)).unwrap();
            fs::write(sidecar(&photo.dest), OTHER).unwrap();
            if also_the_source {
                photo.show_camera_data(&photo.source);
            }
        });
        assert!(result.unwrap_err().contains("changed"));
        assert!(photo.source.is_file() && photo.dest.is_file());
        assert_eq!(fs::read_to_string(sidecar(&photo.dest)).unwrap(), OTHER);
        let (metadata, _) = try_load_stamped(&sidecar(&photo.source)).unwrap();
        assert_eq!(metadata.rating, 4);
    }
}

#[test]
fn nobody_writes_to_either_folder_while_the_sources_are_removed() {
    let photo = Move::new();
    fs::copy(&photo.source, &photo.dest).unwrap();
    let member = |source: &Path, dest: &Path, is_image| PlannedMove {
        source: source.to_path_buf(),
        dest: dest.to_path_buf(),
        retain_source: false,
        is_image,
        published: None,
    };
    let members = [
        member(&sidecar(&photo.source), &sidecar(&photo.dest), false),
        member(&photo.source, &photo.dest, true),
    ];
    let writers = hold_writers(&members);
    let (written, has_written) = mpsc::channel();
    for photo in [&photo.source, &photo.dest] {
        let (sidecar, written) = (sidecar(photo), written.clone());
        std::thread::spawn(move || {
            update_sidecar_file(&sidecar, |metadata| metadata.rating = 5).unwrap();
            written.send(()).unwrap();
        });
    }
    let wait = |millis| has_written.recv_timeout(std::time::Duration::from_millis(millis));
    assert!(wait(300).is_err());
    drop(writers);
    assert!(wait(20_000).is_ok() && wait(20_000).is_ok());
}
