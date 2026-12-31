//! What is on a memory card (issue #1091): the photos and clips an import offers, and what it
//! leaves on the card, so that nobody formats a card believing that everything was taken.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::library::import_index::{CardFileKind, CardPhoto};
use crate::library::rapidroom_card_clips::{camera_folders, in_camera_folder, recording_folders};

/// Files next to a photo or clip that say something about it. With their photo or clip they are
/// not worth a word.
const SIDECARS: [&str; 8] = [
    "xmp",
    "acr",
    "dop",
    "pp3",
    "rrdata",
    "rrhistory",
    "rrexif",
    "thm",
];

/// Folders and file types cameras and computers keep for themselves.
const OWN_FOLDERS: [&str; 8] = [
    "/private/sony/",
    "/m4root/thmbnl/",
    "/m4root/general/",
    "/avchd/avchdtn/",
    "/avchd/canonthm/",
    "/system volume information/",
    "/$recycle.bin/",
    "/lost+found/",
];
const OWN_TYPES: [&str; 10] = [
    "bdm", "bin", "cpi", "ctg", "dat", "db", "dsc", "ini", "mpl", "xml",
];

const PROXY_FOLDERS: [&str; 2] = ["/m4root/sub/", "/xdroot/sub/"];

#[derive(Debug, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct StaysOnCard {
    /// Sony's low-resolution copies of its clips.
    pub proxies: usize,
    /// Files an import doesn't take, by type, the most frequent first.
    pub others: Vec<OtherFiles>,
    /// Folders and files that couldn't be read, below the card.
    pub unreadable: Vec<String>,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct OtherFiles {
    /// `.WAV`, or the name of a file without a type.
    pub name: String,
    pub count: usize,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CardContents {
    pub photos: Vec<CardPhoto>,
    pub stays: StaysOnCard,
}

fn lower_extension(path: &Path) -> String {
    path.extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase()
}

/// The folder a read error without a path belongs to: the one the walk was in.
fn folder_at(last: &Path, last_depth: usize, depth: usize) -> PathBuf {
    let up = (last_depth + 1).saturating_sub(depth);
    last.ancestors().nth(up).unwrap_or(last).to_path_buf()
}

/// The names (without type, in small letters) of the photos or clips a sidecar may belong to:
/// `IMG.ARW.xmp`, `IMG.xmp`, `C0001M01.XML`, and GoPro's `GL010001.LRV` of `GX010001.MP4`.
fn owner_stems(path: &Path) -> Vec<String> {
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase();
    let stem = Path::new(&name).file_stem().unwrap_or_default();
    let mut stems = vec![stem.to_string_lossy().into_owned()];
    if let Some(inner) = Path::new(stem).file_stem() {
        stems.push(inner.to_string_lossy().into_owned());
    }
    stems.extend(crate::library::file_ops::video_companion_stem(&name).map(str::to_owned));
    if let Some(number) = stems[0].strip_prefix("gl") {
        let chapters = ["gx", "gh"].map(|start| format!("{start}{number}"));
        stems.extend(chapters);
    }
    stems
}

/// Every photo and clip on a card (in the camera's folders when it has them), in path order, and
/// what stays there. Hidden files and folders such as `.Trashes` are skipped.
pub(crate) fn read_card(root: &Path) -> CardContents {
    let has_camera_folders = !camera_folders(root).is_empty();
    let recorded = recording_folders(root);
    // The chosen folder's own name counts too: it may be `M4ROOT`.
    let above = root.parent().unwrap_or(root);
    let place = |path: &Path| {
        let below = path.strip_prefix(above).unwrap_or(path);
        let below = below.to_string_lossy().replace('\\', "/").to_lowercase();
        format!("/{}", below.trim_start_matches('/'))
    };
    let is_own_folder = |path: &Path| {
        let folder = format!("{}/", place(path));
        OWN_FOLDERS.iter().any(|own| folder.ends_with(own))
    };

    let mut photos = Vec::new();
    let mut others = Vec::new();
    let mut stays = StaysOnCard::default();
    let mut unreadable = Vec::new();
    let mut last = (root.to_path_buf(), 0);
    let entries = walkdir::WalkDir::new(root).into_iter().filter_entry(|e| {
        e.depth() == 0
            || !(e.file_name().to_string_lossy().starts_with('.')
                || e.file_type().is_dir() && is_own_folder(e.path()))
    });
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                unreadable.push(error.path().map_or_else(
                    || folder_at(&last.0, last.1, error.depth()),
                    Path::to_path_buf,
                ));
                continue;
            }
        };
        last = (entry.path().to_path_buf(), entry.depth());
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.into_path();
        let kind = CardFileKind::of(&path);
        let at = place(&path);
        if PROXY_FOLDERS.iter().any(|folder| at.contains(folder)) {
            stays.proxies += usize::from(kind == Some(CardFileKind::Video));
            continue;
        }
        let offered = !has_camera_folders || path.strip_prefix(root).is_ok_and(in_camera_folder);
        match kind.filter(|_| offered) {
            Some(kind) => match std::fs::symlink_metadata(&path) {
                Ok(meta) => photos.push(CardPhoto {
                    path: path.to_string_lossy().into_owned(),
                    size: meta.len(),
                    kind,
                }),
                Err(_) => unreadable.push(path),
            },
            // Outside the camera's folders only photos and clips are worth a word.
            None if kind.is_some()
                || !has_camera_folders
                || recorded.iter().any(|folder| path.starts_with(folder)) =>
            {
                others.push(path)
            }
            None => {}
        }
    }
    photos.sort_by(|a, b| a.path.cmp(&b.path));

    let taken: HashSet<(PathBuf, String)> = photos
        .iter()
        .map(|photo| {
            let path = Path::new(&photo.path);
            let stem = path.file_stem().unwrap_or_default().to_string_lossy();
            (
                path.parent().unwrap_or(root).to_path_buf(),
                stem.to_lowercase(),
            )
        })
        .collect();
    let belongs = |path: &Path| {
        let folder = path.parent().unwrap_or(root);
        owner_stems(path)
            .into_iter()
            .any(|stem| taken.contains(&(folder.to_path_buf(), stem)))
    };
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for path in others {
        let extension = lower_extension(&path);
        let is_companion = path.file_name().is_some_and(|name| {
            crate::library::file_ops::video_companion_stem(&name.to_string_lossy()).is_some()
        });
        if OWN_TYPES.contains(&extension.as_str())
            || (SIDECARS.contains(&extension.as_str()) || is_companion) && belongs(&path)
        {
            continue;
        }
        let name = if extension.is_empty() {
            path.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        } else {
            format!(".{}", extension.to_uppercase())
        };
        *counts.entry(name).or_default() += 1;
    }
    stays.others = counts
        .into_iter()
        .map(|(name, count)| OtherFiles { name, count })
        .collect();
    stays
        .others
        .sort_by_key(|other| std::cmp::Reverse(other.count));
    stays.unreadable = unreadable
        .iter()
        .map(|path| match path.strip_prefix(root) {
            Ok(below) if !below.as_os_str().is_empty() => below.to_string_lossy().into_owned(),
            _ => path.to_string_lossy().into_owned(),
        })
        .collect();
    CardContents { photos, stays }
}

#[tauri::command]
pub async fn list_card_photos(root: String) -> Result<CardContents, String> {
    tauri::async_runtime::spawn_blocking(move || read_card(Path::new(&root)))
        .await
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(root: &Path, files: &[&str]) {
        for file in files {
            let path = root.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, file).unwrap();
        }
    }

    fn taken(card: &CardContents, root: &Path) -> Vec<String> {
        card.photos
            .iter()
            .map(|photo| {
                let below = Path::new(&photo.path).strip_prefix(root).unwrap();
                below.to_string_lossy().into_owned()
            })
            .collect()
    }

    fn others(card: &CardContents) -> Vec<(&str, usize)> {
        card.stays
            .others
            .iter()
            .map(|other| (other.name.as_str(), other.count))
            .collect()
    }

    #[test]
    fn a_card_says_which_files_an_import_leaves_there() {
        let root = tempfile::tempdir().unwrap();
        put(
            root.path(),
            &[
                "DCIM/100/A.ARW",
                "DCIM/100/A.WAV",
                "DCIM/100/A.xmp",
                "DCIM/100/A.ARW.rrdata",
                "DCIM/100/GX010001.MP4",
                "DCIM/100/GL010001.LRV",
                "DCIM/100/GX010001.THM",
                "DCIM/100/DJI_0001.MP4",
                "DCIM/100/DJI_0001.LRF",
                "DCIM/100/DJI_0001.SRT",
                "DCIM/100/DJI_0002.MP4",
                "DCIM/100/DJI_0002.srt",
                "DCIM/100/GONE.xmp",
                "DCIM/100/GS010001.360",
                "DCIM/100/.hidden.360",
                "DCIM/CANONMSC/M0100.CTG",
                "XDROOT/Clip/D.MXF",
                "XDROOT/Clip/DM01.XML",
                "PRIVATE/SONY/SONYCARD.IND",
                "PRIVATE/M4ROOT/MEDIAPRO.XML",
                "PRIVATE/M4ROOT/STATUS.BIN",
                "PRIVATE/M4ROOT/CLIP/C0001.MP4",
                "PRIVATE/M4ROOT/CLIP/C0001M01.XML",
                "PRIVATE/M4ROOT/SUB/C0001S03.MP4",
                "PRIVATE/M4ROOT/THMBNL/C0001T01.JPG",
            ],
        );
        let card = read_card(root.path());
        assert_eq!(
            taken(&card, root.path()),
            [
                "DCIM/100/A.ARW",
                "DCIM/100/DJI_0001.MP4",
                "DCIM/100/DJI_0002.MP4",
                "DCIM/100/GX010001.MP4",
                "PRIVATE/M4ROOT/CLIP/C0001.MP4"
            ]
        );
        assert_eq!(
            others(&card),
            [
                (".SRT", 2),
                (".360", 1),
                (".MXF", 1),
                (".WAV", 1),
                (".XMP", 1)
            ]
        );
        assert_eq!(card.stays.proxies, 1);
        assert!(card.stays.unreadable.is_empty());

        // The clip folder's parent, chosen by hand, has the same clips and proxies.
        let inner = root.path().join("PRIVATE/M4ROOT");
        let card = read_card(&inner);
        assert_eq!(taken(&card, &inner), ["CLIP/C0001.MP4"]);
        assert_eq!(card.stays.proxies, 1);
        // The proxies themselves, chosen by hand, are wanted.
        let proxies = inner.join("SUB");
        assert_eq!(taken(&read_card(&proxies), &proxies), ["C0001S03.MP4"]);
    }

    #[test]
    fn photos_in_own_folders_next_to_dcim_are_named() {
        let root = tempfile::tempdir().unwrap();
        let own = ["Backup/B.ARW", "D.JPG", "Backup/C0001.MTS"];
        put(root.path(), &["DCIM/100/A.ARW", "Android/data/cache"]);
        put(root.path(), &own);
        let card = read_card(root.path());
        assert_eq!(taken(&card, root.path()), ["DCIM/100/A.ARW"]);
        assert_eq!(others(&card), [(".ARW", 1), (".JPG", 1), (".MTS", 1)]);
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_that_cannot_be_read_is_named() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        put(root.path(), &["DCIM/100MSDCF/A.ARW", "DCIM/101MSDCF/B.ARW"]);
        let bad = root.path().join("DCIM/101MSDCF");
        let allow = |mode| {
            std::fs::set_permissions(&bad, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        allow(0o000);
        // Root may read everything.
        let is_root = std::fs::read_dir(&bad).is_ok();
        let card = read_card(root.path());
        allow(0o755);
        if !is_root {
            assert_eq!(taken(&card, root.path()), ["DCIM/100MSDCF/A.ARW"]);
            assert_eq!(card.stays.unreadable, ["DCIM/101MSDCF"]);
        }
    }

    #[test]
    fn a_read_error_without_a_path_belongs_to_the_folder_being_listed() {
        let photo = Path::new("/card/DCIM/100/A.ARW");
        // Depths count from `DCIM`.
        assert_eq!(folder_at(photo, 2, 2), Path::new("/card/DCIM/100"));
        assert_eq!(folder_at(photo, 2, 1), Path::new("/card/DCIM"));
        assert_eq!(
            folder_at(Path::new("/card/DCIM"), 0, 1),
            Path::new("/card/DCIM")
        );
    }
}
