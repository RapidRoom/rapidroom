//! Deleting files and folders: the trash first, and a permanent delete only on an explicit request.
//!
//! A failed trash (a network share without a trash folder, a read-only trash, no free space) never
//! turns into a permanent delete here. The caller gets a `DeleteOutcome` that lists what is still
//! on disk, the UI asks, and `delete_permanently` runs only after a yes.

use crate::library::linux_mounts::is_network_path;
use crate::library::sidecars::parse_virtual_path;
use serde::Serialize;
use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Moves every path to the system trash in one call.
pub(crate) type TrashFn<'a> = &'a dyn Fn(&[PathBuf]) -> Result<(), String>;

#[derive(Debug, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DeleteOutcome {
    /// Files and folders that went to the trash.
    pub trashed: usize,
    /// Files and folders the trash refused. They are untouched.
    pub not_trashed: Vec<String>,
    /// The paths the caller asked to delete whose own file is still on disk.
    pub unfinished_requests: Vec<String>,
    /// Why the trash failed (the first error).
    pub trash_error: Option<String>,
    /// True when something that is still on disk lives on a network share.
    pub network: bool,
}

pub(crate) fn system_trash(paths: &[PathBuf]) -> Result<(), String> {
    #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
    {
        trash::delete_all(paths).map_err(|e| e.to_string())
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        let _ = paths;
        Err("This platform has no trash.".to_string())
    }
}

pub(crate) fn is_gone(path: &Path) -> bool {
    matches!(fs::symlink_metadata(path), Err(e) if e.kind() == io::ErrorKind::NotFound)
}

fn any_on_network(paths: &[PathBuf]) -> bool {
    let mut checked = HashSet::new();
    paths.iter().any(|path| {
        let dir = path.parent().unwrap_or(path);
        checked.insert(dir.to_path_buf()) && is_network_path(dir)
    })
}

fn is_photo(path: &Path) -> bool {
    crate::decode::formats::is_supported_image_file(path)
        || crate::decode::formats::is_video_file(path)
        || crate::decode::formats::is_video_project_file(path)
}

/// True when `file` belongs to `photo`: `IMG_1.ARW.rrdata`, `IMG_1.ARW.xmp`, `IMG_1.xmp`, ...
pub(crate) fn belongs_to(file: &Path, photo: &Path) -> bool {
    let (Some(name), Some(photo_name)) = (file.file_name(), photo.file_name()) else {
        return false;
    };
    if file.parent() != photo.parent() {
        return false;
    }
    let name = name.to_string_lossy();
    let photo_name = photo_name.to_string_lossy();
    let stem = photo.file_stem().map(|s| s.to_string_lossy());
    name.starts_with(&format!("{photo_name}."))
        || stem.is_some_and(|stem| name.starts_with(&format!("{stem}.")))
        || crate::library::file_ops::is_video_companion_of(photo, &name)
}

/// Trashes `files` in one batch; after a failure each leftover is tried alone, so one bad file does
/// not keep the others out of the trash. Returns the files still on disk.
fn trash_group(files: &[PathBuf], trash: TrashFn<'_>, outcome: &mut DeleteOutcome) -> Vec<PathBuf> {
    let mut failed = Vec::new();
    if files.is_empty() {
        return failed;
    }
    match trash(files) {
        Ok(()) => outcome.trashed += files.len(),
        Err(batch_error) => {
            log::warn!("Could not move files to the trash: {batch_error}");
            outcome.trash_error.get_or_insert(batch_error);
            for file in files {
                if is_gone(file) {
                    outcome.trashed += 1;
                } else if let Err(error) = trash(std::slice::from_ref(file)) {
                    log::warn!("Could not trash {}: {error}", file.display());
                    failed.push(file.clone());
                } else {
                    outcome.trashed += 1;
                }
            }
        }
    }
    failed
}

/// Trashes `files`, photos first. A sidecar, history or XMP file of a photo the trash refused is
/// not even tried: it stays next to the kept photo and is listed in `not_trashed`, so a yes to the
/// permanent delete still removes it. Nothing is ever deleted permanently here.
pub(crate) fn trash_files(
    files: &[PathBuf],
    requests: &HashSet<String>,
    trash: TrashFn<'_>,
) -> DeleteOutcome {
    let mut outcome = DeleteOutcome::default();
    if files.is_empty() {
        return outcome;
    }

    let (photos, others): (Vec<PathBuf>, Vec<PathBuf>) =
        files.iter().cloned().partition(|file| is_photo(file));
    let mut failed = trash_group(&photos, trash, &mut outcome);
    let (held, to_trash): (Vec<PathBuf>, Vec<PathBuf>) = others
        .into_iter()
        .partition(|file| failed.iter().any(|photo| belongs_to(file, photo)));
    failed.extend(trash_group(&to_trash, trash, &mut outcome));
    failed.extend(held);

    outcome.network = any_on_network(&failed);
    outcome.unfinished_requests = unfinished_requests(requests, &failed);
    outcome.not_trashed = failed
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    if outcome.not_trashed.is_empty() {
        outcome.trash_error = None;
    }
    outcome
}

/// The requested paths whose own file (or virtual-copy sidecar) is among `remaining`.
pub(crate) fn unfinished_requests(
    requests: &HashSet<String>,
    remaining: &[PathBuf],
) -> Vec<String> {
    let mut unfinished: Vec<String> = requests
        .iter()
        .filter(|request| {
            let (source, sidecar) = parse_virtual_path(request);
            let own_file = if request.contains("?vc=") {
                sidecar
            } else {
                source
            };
            remaining.contains(&own_file)
        })
        .cloned()
        .collect();
    unfinished.sort();
    unfinished
}

/// Deletes `files` for good. Returns what could not be deleted, with the reason. Only call this
/// after the user said yes to a permanent delete. It never removes a folder (a symlink to a folder
/// is removed as a link): folders have their own command.
pub(crate) fn delete_permanently(files: &[PathBuf]) -> Vec<(PathBuf, String)> {
    let mut failed = Vec::new();
    for file in files {
        let result = match fs::symlink_metadata(file) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => Err(e),
            Ok(meta) if meta.is_dir() => Err(io::Error::other("is a folder")),
            Ok(_) => fs::remove_file(file),
        };
        if let Err(e) = result {
            log::warn!("Failed to delete {}: {e}", file.display());
            failed.push((file.clone(), e.to_string()));
        }
    }
    failed
}

/// A path the delete plan could have produced: absolute and free of `..`.
pub(crate) fn is_plain_absolute(path: &Path) -> bool {
    path.is_absolute()
        && path
            .components()
            .all(|c| !matches!(c, std::path::Component::ParentDir))
}

/// Trashes a folder. A refusal leaves the folder untouched.
pub(crate) fn trash_folder(path: &str, trash: TrashFn<'_>) -> DeleteOutcome {
    let requests = HashSet::from([path.to_string()]);
    trash_files(&[PathBuf::from(path)], &requests, trash)
}

/// Moves one import source to the trash; the import keeps the source when this fails.
pub(crate) fn trash_import_source(source: &Path, trash: TrashFn<'_>) -> Result<(), String> {
    trash(&[source.to_path_buf()]).map_err(|e| {
        format!(
            "Copied, but could not move {} to the trash, so it was kept: {e}",
            source.display()
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refuse_everything(_: &[PathBuf]) -> Result<(), String> {
        Err("no trash on this share".to_string())
    }

    /// A trash that works by deleting, except for the files named in `refused`.
    fn trash_except(refused: &'static [&'static str]) -> impl Fn(&[PathBuf]) -> Result<(), String> {
        move |paths: &[PathBuf]| {
            for path in paths {
                let name = path.file_name().unwrap().to_string_lossy().into_owned();
                if refused.contains(&name.as_str()) {
                    return Err(format!("cannot trash {name}"));
                }
                fs::remove_file(path).map_err(|e| e.to_string())?;
            }
            Ok(())
        }
    }

    fn requests(paths: &[&Path]) -> HashSet<String> {
        paths
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn failed_trash_leaves_every_file_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.raw");
        let b = dir.path().join("b.raw");
        fs::write(&a, "a").unwrap();
        fs::write(&b, "b").unwrap();

        let outcome = trash_files(
            &[a.clone(), b.clone()],
            &requests(&[&a, &b]),
            &refuse_everything,
        );

        assert!(a.exists() && b.exists());
        assert_eq!(outcome.trashed, 0);
        assert_eq!(outcome.not_trashed.len(), 2);
        assert_eq!(outcome.unfinished_requests.len(), 2);
        assert_eq!(
            outcome.trash_error.as_deref(),
            Some("no trash on this share")
        );
    }

    #[test]
    fn partial_batch_reports_what_was_trashed_and_deletes_nothing_else() {
        let dir = tempfile::tempdir().unwrap();
        let ok = dir.path().join("ok.raw");
        let bad = dir.path().join("bad.raw");
        let sidecar = dir.path().join("ok.raw.rrdata");
        for f in [&ok, &bad, &sidecar] {
            fs::write(f, "x").unwrap();
        }
        let trash = trash_except(&["bad.raw"]);

        let outcome = trash_files(
            &[ok.clone(), bad.clone(), sidecar.clone()],
            &requests(&[&ok, &bad]),
            &trash,
        );

        assert!(!ok.exists() && !sidecar.exists());
        assert!(bad.exists(), "a file the trash refused must stay");
        assert_eq!(outcome.trashed, 2);
        assert_eq!(
            outcome.not_trashed,
            vec![bad.to_string_lossy().into_owned()]
        );
        assert_eq!(
            outcome.unfinished_requests,
            vec![bad.to_string_lossy().into_owned()]
        );
    }

    #[test]
    fn successful_trash_reports_nothing_left() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.raw");
        fs::write(&a, "a").unwrap();
        let trash = trash_except(&[]);

        let outcome = trash_files(std::slice::from_ref(&a), &requests(&[&a]), &trash);

        assert!(!a.exists());
        assert_eq!(
            outcome,
            DeleteOutcome {
                trashed: 1,
                ..Default::default()
            }
        );
    }

    #[test]
    fn failed_folder_trash_keeps_the_folder_and_everything_in_it() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("2024-05-01");
        fs::create_dir_all(folder.join("sub")).unwrap();
        fs::write(folder.join("sub/IMG_1.raw"), "raw").unwrap();

        let outcome = trash_folder(&folder.to_string_lossy(), &refuse_everything);

        assert!(folder.join("sub/IMG_1.raw").exists());
        assert_eq!(
            outcome.not_trashed,
            vec![folder.to_string_lossy().into_owned()]
        );
        assert_eq!(outcome.trashed, 0);
    }

    #[test]
    fn virtual_copy_request_stays_unfinished_by_its_sidecar() {
        let dir = tempfile::tempdir().unwrap();
        let photo = dir.path().join("a.raw");
        let request = format!("{}?vc=abc123", photo.display());
        let sidecar = parse_virtual_path(&request).1;
        fs::write(&sidecar, "{}").unwrap();

        let outcome = trash_files(
            std::slice::from_ref(&sidecar),
            &HashSet::from([request.clone()]),
            &refuse_everything,
        );

        assert!(sidecar.exists());
        assert_eq!(outcome.unfinished_requests, vec![request]);
    }

    #[test]
    fn import_source_is_kept_when_the_trash_fails() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("IMG_0001.ARW");
        fs::write(&source, "raw").unwrap();

        let error = trash_import_source(&source, &refuse_everything).unwrap_err();

        assert!(source.exists());
        assert!(error.contains("kept"), "{error}");
    }

    #[test]
    fn permanent_delete_removes_files_and_skips_missing_but_refuses_folders() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.raw");
        let folder = dir.path().join("folder");
        fs::write(&file, "a").unwrap();
        fs::create_dir_all(folder.join("sub")).unwrap();
        fs::write(folder.join("sub/b.raw"), "b").unwrap();

        let failed = delete_permanently(&[file.clone(), folder.clone(), dir.path().join("gone")]);

        assert!(!file.exists());
        assert!(folder.join("sub/b.raw").exists(), "a folder must survive");
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].0, folder);
    }

    #[test]
    fn plain_absolute_paths_only() {
        assert!(is_plain_absolute(Path::new("/photos/a.raw")));
        assert!(!is_plain_absolute(Path::new("a.raw")));
        assert!(!is_plain_absolute(Path::new("/photos/../etc/a.raw")));
    }

    #[test]
    fn refused_video_keeps_only_its_companions() {
        let dir = tempfile::tempdir().unwrap();
        let names = [
            "GX123456.MP4",
            "GX123456.LRV",
            "GL123456.LRV",
            "GX123456M01.XML",
            "GL123457.LRV",
        ];
        let paths: Vec<PathBuf> = names.iter().map(|name| dir.path().join(name)).collect();
        for path in &paths {
            fs::write(path, "x").unwrap();
        }
        let trash = trash_except(&["GX123456.MP4"]);

        let outcome = trash_files(&paths, &requests(&[&paths[0]]), &trash);

        for path in &paths[..4] {
            assert!(path.exists(), "{} must stay with its video", path.display());
        }
        assert!(
            !paths[4].exists(),
            "the unrelated GoPro file should still be trashed"
        );
        assert_eq!(outcome.trashed, 1);
        assert_eq!(outcome.not_trashed.len(), 4);
        assert_eq!(
            outcome.unfinished_requests,
            vec![paths[0].to_string_lossy().into_owned()]
        );
    }

    #[test]
    fn refused_photo_keeps_its_sidecars_even_if_the_trash_would_take_them() {
        let dir = tempfile::tempdir().unwrap();
        let names = [
            "IMG_1.ARW",
            "IMG_1.ARW.rrdata",
            "IMG_1.ARW.rrhistory",
            "IMG_1.xmp",
            "IMG_2.ARW",
            "IMG_2.ARW.rrdata",
        ];
        let paths: Vec<PathBuf> = names.iter().map(|n| dir.path().join(n)).collect();
        for path in &paths {
            fs::write(path, "x").unwrap();
        }
        let trash = trash_except(&["IMG_1.ARW"]);

        let outcome = trash_files(&paths, &requests(&[&paths[0], &paths[4]]), &trash);

        for name in &names[..4] {
            assert!(
                dir.path().join(name).exists(),
                "{name} must stay with its photo"
            );
        }
        assert!(!dir.path().join("IMG_2.ARW").exists());
        assert!(!dir.path().join("IMG_2.ARW.rrdata").exists());
        assert_eq!(outcome.trashed, 2);
        let mut not_trashed = outcome.not_trashed.clone();
        not_trashed.sort();
        let mut expected: Vec<String> = paths[..4]
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        expected.sort();
        assert_eq!(not_trashed, expected);
        assert_eq!(
            outcome.unfinished_requests,
            vec![paths[0].to_string_lossy().into_owned()]
        );
    }
}
