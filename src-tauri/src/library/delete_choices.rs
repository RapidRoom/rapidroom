//! What a delete removes for each choice in the delete dialog: the selected file only, the whole
//! shot, the RAW only, or the derivatives only.
//!
//! - The **shot** of a photo is every image file in its folder with the same stem (the camera's
//!   RAW+JPEG pair), as "Delete with associated files" has always used.
//! - A **derivative** is a file RapidRoom recorded as written from a shot member (export, AI
//!   denoise, edit-in; `export::derivatives`), and its derivatives in turn. Names alone never make
//!   a file a derivative.
//! - Sidecars follow the image that owns them (`find_files_owned_by_photo`): the raw owns
//!   `IMG.xmp`, the JPEG owns `IMG.JPG.xmp`.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::decode::formats::{is_raw_file, is_supported_image_file, is_video_project_file};
use crate::export::derivatives::DerivativeIndex;
use crate::library::rapidroom_file_ops::{
    DeletionPlan, ensure_card_writable_for_paths, plan_associated_deletions, plan_file_deletions,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DeleteChoice {
    Selected,
    WholeShot,
    RawOnly,
    DerivativesOnly,
}

pub const ALL_CHOICES: [DeleteChoice; 4] = [
    DeleteChoice::Selected,
    DeleteChoice::WholeShot,
    DeleteChoice::RawOnly,
    DeleteChoice::DerivativesOnly,
];

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChoicePlan {
    pub available: bool,
    /// Every file that goes to the trash, sorted.
    pub files: Vec<String>,
    /// The images of the selected shots that stay, sorted.
    pub kept: Vec<String>,
    #[serde(skip)]
    pub deletions: HashSet<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChoiceSummary {
    pub choice: DeleteChoice,
    #[serde(flatten)]
    pub plan: ChoicePlan,
}

/// The choices beyond "selected only" apply to existing local photos, not to virtual copies,
/// video projects or remote items (an Immich original is a local cached file, but deleting it
/// must also trash the remote asset, which only the plain delete does).
fn is_plain_photo(path: &str) -> bool {
    !path.contains("?vc=")
        && Path::new(path).is_absolute()
        && !crate::integrations::immich::is_remote(Path::new(path))
        && Path::new(path).is_file()
        && is_supported_image_file(path)
        && !is_video_project_file(path)
}

/// The camera files of the photo's shot. A file RapidRoom wrote (an export) is never part of a
/// shot by its name: selecting it never reaches same-stem camera files next to it, and it is
/// found as a derivative of its own source instead.
fn shot_members(photo: &Path, index: &DerivativeIndex) -> BTreeSet<PathBuf> {
    let mut members = BTreeSet::from([photo.to_path_buf()]);
    if index.is_recorded_output(photo) {
        return members;
    }
    let (Some(parent), Some(stem)) = (photo.parent(), photo.file_stem()) else {
        return members;
    };
    if let Ok(entries) = fs::read_dir(parent) {
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            if path.file_stem() == Some(stem)
                && path.is_file()
                && is_supported_image_file(&path)
                && !index.is_recorded_output(&path)
            {
                members.insert(path);
            }
        }
    }
    members
}

fn plan_for_images(images: &BTreeSet<PathBuf>) -> Result<DeletionPlan, String> {
    plan_file_deletions(
        images
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect(),
    )
}

fn sorted_strings<'a>(paths: impl IntoIterator<Item = &'a PathBuf>) -> Vec<String> {
    let set: BTreeSet<String> = paths
        .into_iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect();
    set.into_iter().collect()
}

pub fn plan_delete_choice(
    paths: &[String],
    choice: DeleteChoice,
    index: &DerivativeIndex,
) -> Result<ChoicePlan, String> {
    ensure_card_writable_for_paths(paths)?;
    if paths.is_empty() {
        return Ok(ChoicePlan::default());
    }
    if choice == DeleteChoice::Selected {
        let (files, deletions) = plan_file_deletions(paths.to_vec())?;
        return Ok(ChoicePlan {
            available: !files.is_empty(),
            files: sorted_strings(&files),
            kept: Vec::new(),
            deletions,
        });
    }
    if !paths.iter().all(|path| is_plain_photo(path)) {
        return Ok(ChoicePlan::default());
    }

    // One entry per shot, so two selected files of the same pair count once.
    let mut shots: BTreeMap<BTreeSet<PathBuf>, ()> = BTreeMap::new();
    for path in paths {
        shots.insert(shot_members(Path::new(path), index), ());
    }

    let mut images = BTreeSet::new();
    let mut kept = BTreeSet::new();
    for members in shots.keys() {
        let derivatives: BTreeSet<PathBuf> = index
            .derivatives_of(members.iter().map(PathBuf::as_path))
            .into_iter()
            .collect();
        let originals = members;
        let everything: BTreeSet<PathBuf> = members.union(&derivatives).cloned().collect();
        let going: BTreeSet<PathBuf> = match choice {
            DeleteChoice::Selected => unreachable!(),
            DeleteChoice::WholeShot => everything.clone(),
            DeleteChoice::RawOnly => originals
                .iter()
                .filter(|p| is_raw_file(p))
                .cloned()
                .collect(),
            // A derivative that other recorded files were made from (a denoised DNG, an
            // edit-in TIFF) is a working file, not a throwaway: it stays, its exports go.
            DeleteChoice::DerivativesOnly => derivatives
                .iter()
                .filter(|path| index.derivatives_of([path.as_path()]).is_empty())
                .cloned()
                .collect(),
        };
        let staying: BTreeSet<PathBuf> = everything.difference(&going).cloned().collect();
        // A "keep" choice never removes the last camera file of a shot; an export elsewhere
        // does not count as keeping the shot.
        if choice != DeleteChoice::WholeShot && originals.is_subset(&going) {
            continue;
        }
        images.extend(going);
        kept.extend(staying);
    }
    if images.is_empty() {
        return Ok(ChoicePlan {
            kept: sorted_strings(&kept),
            ..ChoicePlan::default()
        });
    }

    let (mut files, mut deletions) = plan_for_images(&images)?;
    if choice == DeleteChoice::WholeShot {
        // Also what "Delete with associated files" takes: every same-stem file of the folder,
        // for the selected camera files (an export's folder may hold another shot's stem).
        let camera_paths: Vec<String> = paths
            .iter()
            .filter(|path| !index.is_recorded_output(Path::new(path)))
            .cloned()
            .collect();
        if !camera_paths.is_empty() {
            let (shot_files, shot_deletions) = plan_associated_deletions(&camera_paths)?;
            files.extend(shot_files);
            deletions.extend(shot_deletions);
        }
    }
    // In a mixed selection one shot's derivative can be another selected item.
    let kept: BTreeSet<PathBuf> = kept.difference(&images).cloned().collect();
    Ok(ChoicePlan {
        available: true,
        files: sorted_strings(&files),
        kept: sorted_strings(&kept),
        deletions,
    })
}

pub fn plan_all_choices(
    paths: &[String],
    index: &DerivativeIndex,
) -> Result<Vec<ChoiceSummary>, String> {
    ALL_CHOICES
        .iter()
        .map(|&choice| {
            plan_delete_choice(paths, choice, index).map(|plan| ChoiceSummary { choice, plan })
        })
        .collect()
}

/// Re-plans the choice and returns it only when it trashes exactly the files the user saw.
pub fn confirm_delete_choice(
    paths: &[String],
    choice: DeleteChoice,
    expected_files: &[String],
    index: &DerivativeIndex,
) -> Result<ChoicePlan, String> {
    let plan = plan_delete_choice(paths, choice, index)?;
    if !plan.available {
        return Err(
            "This delete choice does not apply to the selection. Nothing was deleted.".into(),
        );
    }
    let expected: BTreeSet<&String> = expected_files.iter().collect();
    let planned: BTreeSet<&String> = plan.files.iter().collect();
    if expected != planned {
        return Err(
            "The files changed since the confirmation was shown. Nothing was deleted; please try again."
                .into(),
        );
    }
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export::derivatives::{DerivativeKind, record_into};

    struct Fixture {
        _dir: tempfile::TempDir,
        root: PathBuf,
        store: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().join("photos");
            fs::create_dir_all(&root).unwrap();
            let store = dir.path().join("data").join("derivative_sources.json");
            Self {
                _dir: dir,
                root,
                store,
            }
        }

        fn file(&self, name: &str) -> PathBuf {
            let path = self.root.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, name.as_bytes()).unwrap();
            path
        }

        fn derived(&self, output: &str, source: &str, kind: DerivativeKind) -> PathBuf {
            let output = self.file(output);
            record_into(
                &self.store,
                &[(output.clone(), self.root.join(source), kind)],
            )
            .unwrap();
            output
        }

        fn index(&self) -> DerivativeIndex {
            DerivativeIndex::from_file(&self.store)
        }

        fn path(&self, name: &str) -> String {
            self.root.join(name).to_string_lossy().into_owned()
        }

        fn plan(&self, selected: &[&str], choice: DeleteChoice) -> ChoicePlan {
            let paths: Vec<String> = selected.iter().map(|name| self.path(name)).collect();
            plan_delete_choice(&paths, choice, &self.index()).unwrap()
        }

        fn names(&self, files: &[String]) -> Vec<String> {
            let mut names: Vec<String> = files
                .iter()
                .map(|file| {
                    Path::new(file)
                        .strip_prefix(&self.root)
                        .unwrap()
                        .to_string_lossy()
                        .into_owned()
                })
                .collect();
            names.sort();
            names
        }

        /// The pair the maintainer shoots, with sidecars, exports and an unrelated look-alike.
        fn pair_with_derivatives() -> Self {
            let f = Self::new();
            for name in [
                "IMG_0001.ARW",
                "IMG_0001.ARW.rrdata",
                "IMG_0001.ARW.rrexif",
                "IMG_0001.ARW.a1b2c3.rrdata",
                "IMG_0001.xmp",
                "IMG_0001.JPG",
                "IMG_0001.JPG.rrdata",
                "IMG_0001.JPG.xmp",
                "IMG_0002.ARW",
                "Export/IMG_0001_old.jpg",
                "Other/IMG_0001.ARW",
                "Other/IMG_0001.JPG",
            ] {
                f.file(name);
            }
            // Recorded: an export in a sub-folder, a denoised DNG next to the raw with its own
            // sidecar, and an export of that DNG somewhere else. Unrecorded: Export/IMG_0001.jpg
            // has the right name but RapidRoom never wrote it.
            f.file("Export/IMG_0001.jpg");
            f.derived(
                "Export/IMG_0001-web.jpg",
                "IMG_0001.ARW",
                DerivativeKind::Export,
            );
            f.derived(
                "IMG_0001_Denoised.dng",
                "IMG_0001.ARW",
                DerivativeKind::Denoise,
            );
            f.file("IMG_0001_Denoised.dng.rrdata");
            f.derived(
                "Prints/IMG_0001_Denoised.tif",
                "IMG_0001_Denoised.dng",
                DerivativeKind::Export,
            );
            f.derived("JPEG/IMG_0001.jpg", "IMG_0001.JPG", DerivativeKind::Export);
            f
        }
    }

    const UNTOUCHED: [&str; 5] = [
        "IMG_0002.ARW",
        "Export/IMG_0001.jpg",
        "Export/IMG_0001_old.jpg",
        "Other/IMG_0001.ARW",
        "Other/IMG_0001.JPG",
    ];

    fn assert_untouched(f: &Fixture, plan: &ChoicePlan) {
        let names = f.names(&plan.files);
        for name in UNTOUCHED {
            assert!(
                !names.contains(&name.to_string()),
                "{name} planned: {names:?}"
            );
        }
    }

    #[test]
    fn selected_only_is_the_existing_single_delete() {
        let f = Fixture::pair_with_derivatives();
        let plan = f.plan(&["IMG_0001.JPG"], DeleteChoice::Selected);
        assert!(plan.available);
        assert_eq!(
            f.names(&plan.files),
            ["IMG_0001.JPG", "IMG_0001.JPG.rrdata", "IMG_0001.JPG.xmp"]
        );
        assert_untouched(&f, &plan);
    }

    #[test]
    fn whole_shot_takes_the_pair_sidecars_and_recorded_derivatives() {
        let f = Fixture::pair_with_derivatives();
        let plan = f.plan(&["IMG_0001.ARW"], DeleteChoice::WholeShot);
        assert!(plan.available);
        assert_eq!(
            f.names(&plan.files),
            [
                "Export/IMG_0001-web.jpg",
                "IMG_0001.ARW",
                "IMG_0001.ARW.a1b2c3.rrdata",
                "IMG_0001.ARW.rrdata",
                "IMG_0001.ARW.rrexif",
                "IMG_0001.JPG",
                "IMG_0001.JPG.rrdata",
                "IMG_0001.JPG.xmp",
                "IMG_0001.xmp",
                "IMG_0001_Denoised.dng",
                "IMG_0001_Denoised.dng.rrdata",
                "JPEG/IMG_0001.jpg",
                "Prints/IMG_0001_Denoised.tif",
            ]
        );
        assert!(plan.kept.is_empty());
        assert_untouched(&f, &plan);
        assert!(plan.deletions.contains(&f.path("IMG_0001.JPG")));
        assert!(
            plan.deletions
                .contains(&f.path("Prints/IMG_0001_Denoised.tif"))
        );
    }

    #[test]
    fn raw_only_keeps_the_jpeg_its_xmp_and_the_derivatives() {
        let f = Fixture::pair_with_derivatives();
        // Selecting the JPEG of the pair plans the same: the choice is about the shot.
        for selected in ["IMG_0001.ARW", "IMG_0001.JPG"] {
            let plan = f.plan(&[selected], DeleteChoice::RawOnly);
            assert!(plan.available);
            assert_eq!(
                f.names(&plan.files),
                [
                    "IMG_0001.ARW",
                    "IMG_0001.ARW.a1b2c3.rrdata",
                    "IMG_0001.ARW.rrdata",
                    "IMG_0001.ARW.rrexif",
                    "IMG_0001.xmp",
                ],
                "selected {selected}"
            );
            assert!(f.names(&plan.kept).contains(&"IMG_0001.JPG".to_string()));
            assert_untouched(&f, &plan);
        }
    }

    #[test]
    fn raw_only_leaves_the_stem_xmp_while_another_raw_owns_it() {
        let f = Fixture::new();
        for name in ["IMG.ARW", "IMG.DNG", "IMG.JPG", "IMG.xmp", "IMG.JPG.xmp"] {
            f.file(name);
        }
        // Both raws go, so the stem XMP goes with its last owner; the JPEG keeps its own XMP.
        let plan = f.plan(&["IMG.JPG"], DeleteChoice::RawOnly);
        assert_eq!(f.names(&plan.files), ["IMG.ARW", "IMG.DNG", "IMG.xmp"]);
        assert_eq!(f.names(&plan.kept), ["IMG.JPG"]);
        // Through "selected only", deleting one of the raws leaves IMG.xmp to the other.
        let plan = f.plan(&["IMG.ARW"], DeleteChoice::Selected);
        assert_eq!(f.names(&plan.files), ["IMG.ARW"]);
    }

    #[test]
    fn a_stem_shared_with_another_extension_is_never_taken_and_keeps_the_xmp() {
        let f = Fixture::new();
        for name in ["IMG.ARW", "IMG.JPG", "IMG.xmp", "IMG.txt"] {
            f.file(name);
        }
        for choice in ALL_CHOICES {
            let plan = f.plan(&["IMG.ARW"], choice);
            assert!(
                !f.names(&plan.files).contains(&"IMG.txt".to_string()),
                "{choice:?}"
            );
        }
        // A file this build can't read might own IMG.xmp, so RAW only leaves the XMP.
        let plan = f.plan(&["IMG.ARW"], DeleteChoice::RawOnly);
        assert_eq!(f.names(&plan.files), ["IMG.ARW"]);
    }

    #[test]
    fn derivatives_only_keeps_every_camera_original() {
        let f = Fixture::pair_with_derivatives();
        let plan = f.plan(&["IMG_0001.ARW"], DeleteChoice::DerivativesOnly);
        assert!(plan.available);
        // The denoised DNG is the source of the print: it stays with its edits.
        assert_eq!(
            f.names(&plan.files),
            [
                "Export/IMG_0001-web.jpg",
                "JPEG/IMG_0001.jpg",
                "Prints/IMG_0001_Denoised.tif",
            ]
        );
        assert_eq!(
            f.names(&plan.kept),
            ["IMG_0001.ARW", "IMG_0001.JPG", "IMG_0001_Denoised.dng"]
        );
        assert_untouched(&f, &plan);
    }

    #[test]
    fn an_export_next_to_its_raw_is_a_derivative_not_an_original() {
        let f = Fixture::new();
        f.file("IMG.ARW");
        f.derived("IMG.jpg", "IMG.ARW", DerivativeKind::Export);
        // The raw is the shot's last camera file: RAW only would leave just the export.
        let raw_only = f.plan(&["IMG.ARW"], DeleteChoice::RawOnly);
        assert!(!raw_only.available && raw_only.files.is_empty());
        // Selecting the export never reaches the raw through its name.
        for choice in [DeleteChoice::WholeShot, DeleteChoice::RawOnly] {
            let plan = f.plan(&["IMG.jpg"], choice);
            assert!(
                !f.names(&plan.files).contains(&"IMG.ARW".to_string()),
                "{choice:?}"
            );
        }
        let derivatives = f.plan(&["IMG.ARW"], DeleteChoice::DerivativesOnly);
        assert_eq!(f.names(&derivatives.files), ["IMG.jpg"]);
        assert_eq!(f.names(&derivatives.kept), ["IMG.ARW"]);
    }

    #[test]
    fn keep_choices_never_take_the_last_file_of_a_shot() {
        let f = Fixture::new();
        f.file("RAW.ARW");
        f.file("RAW.xmp");
        f.file("JPG.JPG");
        for (selected, choice) in [
            ("RAW.ARW", DeleteChoice::RawOnly),
            ("RAW.ARW", DeleteChoice::DerivativesOnly),
            ("JPG.JPG", DeleteChoice::RawOnly),
            ("JPG.JPG", DeleteChoice::DerivativesOnly),
        ] {
            let plan = f.plan(&[selected], choice);
            assert!(!plan.available, "{selected} {choice:?}");
            assert!(plan.files.is_empty(), "{selected} {choice:?}");
        }
        // In a mixed selection the raw-only shot is left alone and the pair's raw goes.
        f.file("PAIR.ARW");
        f.file("PAIR.JPG");
        let plan = f.plan(&["RAW.ARW", "PAIR.JPG"], DeleteChoice::RawOnly);
        assert_eq!(f.names(&plan.files), ["PAIR.ARW"]);
    }

    #[test]
    fn virtual_copies_video_projects_and_missing_files_get_only_selected() {
        let f = Fixture::pair_with_derivatives();
        let vc = format!("{}?vc=a1b2c3", f.path("IMG_0001.ARW"));
        let missing = f.path("GONE.ARW");
        for paths in [
            vec![vc],
            vec![missing],
            vec!["immich://asset/1".to_string()],
        ] {
            for choice in [
                DeleteChoice::WholeShot,
                DeleteChoice::RawOnly,
                DeleteChoice::DerivativesOnly,
            ] {
                let plan = plan_delete_choice(&paths, choice, &f.index()).unwrap();
                assert!(
                    !plan.available && plan.files.is_empty(),
                    "{paths:?} {choice:?}"
                );
            }
        }
    }

    #[test]
    fn confirm_refuses_when_the_files_changed_since_the_dialog() {
        let f = Fixture::pair_with_derivatives();
        let paths = vec![f.path("IMG_0001.ARW")];
        let shown = plan_delete_choice(&paths, DeleteChoice::DerivativesOnly, &f.index())
            .unwrap()
            .files;
        assert!(
            confirm_delete_choice(&paths, DeleteChoice::DerivativesOnly, &shown, &f.index())
                .is_ok()
        );
        f.derived(
            "Export/IMG_0001-new.jpg",
            "IMG_0001.ARW",
            DerivativeKind::Export,
        );
        assert!(
            confirm_delete_choice(&paths, DeleteChoice::DerivativesOnly, &shown, &f.index())
                .is_err()
        );
        assert!(
            confirm_delete_choice(&paths, DeleteChoice::RawOnly, &shown, &f.index()).is_err(),
            "a list shown for another choice never confirms"
        );
    }
}
