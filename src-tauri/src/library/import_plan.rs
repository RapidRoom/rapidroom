//! Collision-safe destination planning for an import batch.
//!
//! Adapted from RapidReady's `importer.rs` `plan_targets` by Ole N
//! (from on370/rapidready@013c5bfcb19d210d413a531bd241aac64afdafbf, MIT).
//! RapidRoom changes: suffixes use RapidRoom's existing `-2`, `-3` style, a whole bundle (image and
//! sidecars) must fit by the same rules `file_transfer::transfer` uses, and `transfer` still refuses
//! to overwrite anything that appears after planning.
//!
//! Files that share a source folder and stem (a RAW+JPEG pair) form a group and always get the same
//! suffix, so a second body's `DSC00001.ARW`/`DSC00001.JPG` become `DSC00001-2.ARW`/`DSC00001-2.JPG`
//! and still pair up.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::library::file_transfer::{Bundle, BundleFit, FolderFiles, numbered_name};

pub(crate) const MAX_SUFFIX: usize = 9999;

/// Names handed out in this batch are compared case-insensitively, because archive volumes are
/// often case-insensitive (exFAT, SMB shares).
fn claim_key(path: &Path) -> String {
    path.to_string_lossy().to_lowercase()
}

/// Plans one import, all at once or photo by photo while it runs: it remembers the names it gave.
#[derive(Default)]
pub(crate) struct ImportPlanner {
    /// Destination name → the source file that will fill it.
    claimed: HashMap<String, PathBuf>,
    /// The source folders, each read once: with thousands of photos in one folder, reading it again
    /// for each of them takes minutes on a card.
    folders: HashMap<PathBuf, Option<FolderFiles>>,
}

/// Photos with the same key have to be planned together: they are in one folder and share the stem.
pub(crate) fn pair_key(source: &Path) -> (PathBuf, String) {
    let stem = source.file_stem().unwrap_or_default().to_string_lossy();
    (
        source.parent().unwrap_or(Path::new("")).to_path_buf(),
        stem.to_lowercase(),
    )
}

#[cfg(test)]
pub(crate) fn plan_destinations(items: &[(PathBuf, PathBuf)]) -> Result<Vec<PathBuf>, String> {
    ImportPlanner::default().plan(items)
}

impl ImportPlanner {
    /// Plans a destination for every `(source, wanted destination)` pair. A pair whose source can't
    /// be read keeps its wanted name, so the transfer reports the real error.
    pub(crate) fn plan(&mut self, items: &[(PathBuf, PathBuf)]) -> Result<Vec<PathBuf>, String> {
        let mut order: Vec<(String, PathBuf, String)> = Vec::new();
        let mut groups: HashMap<(String, PathBuf, String), Vec<usize>> = HashMap::new();
        for (i, (source, wanted)) in items.iter().enumerate() {
            let (folder, stem) = pair_key(source);
            let key = (
                claim_key(wanted.parent().unwrap_or(Path::new(""))),
                folder,
                stem,
            );
            groups
                .entry(key.clone())
                .or_insert_with(|| {
                    order.push(key);
                    Vec::new()
                })
                .push(i);
        }

        let bundles: Vec<Option<Bundle>> = items
            .iter()
            .map(|(source, _)| {
                let folder = source.parent()?;
                let files = self
                    .folders
                    .entry(folder.to_path_buf())
                    .or_insert_with(|| FolderFiles::read(folder).ok());
                Bundle::among(source, files.as_ref()?).ok()
            })
            .collect();
        let claimed = &mut self.claimed;
        let mut plan: Vec<PathBuf> = items.iter().map(|(_, wanted)| wanted.clone()).collect();

        for key in order {
            let members = &groups[&key];
            let mut placed = false;
            for n in std::iter::once(0).chain(2..=MAX_SUFFIX) {
                let mut pending: HashMap<String, PathBuf> = HashMap::new();
                let mut candidates = Vec::with_capacity(members.len());
                let fits = members.iter().all(|&i| {
                    let wanted = &items[i].1;
                    let candidate = if n == 0 {
                        wanted.clone()
                    } else {
                        numbered_name(wanted, n)
                    };
                    let Some(bundle) = &bundles[i] else {
                        candidates.push((i, candidate));
                        return true;
                    };
                    if bundle.fit(&candidate) == BundleFit::Taken {
                        return false;
                    }
                    for (source, dest) in bundle.targets(&candidate) {
                        let key = claim_key(&dest);
                        let holder = claimed.get(&key).or_else(|| pending.get(&key));
                        if holder.is_some_and(|holder| *holder != source) {
                            return false;
                        }
                        pending.insert(key, source);
                    }
                    candidates.push((i, candidate));
                    true
                });
                if fits {
                    claimed.extend(pending);
                    for (i, candidate) in candidates {
                        plan[i] = candidate;
                    }
                    placed = true;
                    break;
                }
            }
            if !placed {
                let first = &items[members[0]];
                return Err(format!(
                    "No free file name for {} in {}",
                    first.0.display(),
                    first.1.parent().unwrap_or(Path::new("")).display()
                ));
            }
        }
        Ok(plan)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::file_transfer::{TransferOutcome, transfer};
    use std::fs;

    struct Card {
        _root: tempfile::TempDir,
        card: PathBuf,
        archive: PathBuf,
    }

    fn card() -> Card {
        let root = tempfile::tempdir().unwrap();
        let card = root.path().join("card");
        let archive = root.path().join("archive");
        fs::create_dir_all(&card).unwrap();
        fs::create_dir_all(&archive).unwrap();
        Card {
            card,
            archive,
            _root: root,
        }
    }

    fn put(path: &Path, bytes: &[u8]) -> PathBuf {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
        path.to_path_buf()
    }

    /// Plans, then imports like `import_files`: returns the published or matched name per source.
    fn import(c: &Card, sources: &[PathBuf]) -> Vec<String> {
        let items: Vec<_> = sources
            .iter()
            .map(|s| (s.clone(), c.archive.join(s.file_name().unwrap())))
            .collect();
        let plan = plan_destinations(&items).unwrap();
        sources
            .iter()
            .zip(&plan)
            .map(|(source, dest)| {
                match transfer(source, dest, false).unwrap() {
                    TransferOutcome::Identical => {}
                    TransferOutcome::Copied { renamed, .. } => {
                        assert!(
                            !renamed,
                            "the plan must already be free: {}",
                            dest.display()
                        )
                    }
                }
                dest.file_name().unwrap().to_string_lossy().into_owned()
            })
            .collect()
    }

    fn names_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    // The four cases below are RapidReady's `importer.rs` tests, ported to RapidRoom's naming.

    #[test]
    fn same_name_from_two_card_folders_is_not_overwritten() {
        // Counter rollover (100MSDCF / 101MSDCF) or two bodies of the same brand.
        let c = card();
        let a = put(&c.card.join("100MSDCF/DSC00001.ARW"), &[b'A'; 4096]);
        let b = put(&c.card.join("101MSDCF/DSC00001.ARW"), &[b'B'; 4096]);

        assert_eq!(import(&c, &[a, b]), ["DSC00001.ARW", "DSC00001-2.ARW"]);
        assert_eq!(fs::read(c.archive.join("DSC00001.ARW")).unwrap()[0], b'A');
        assert_eq!(fs::read(c.archive.join("DSC00001-2.ARW")).unwrap()[0], b'B');
    }

    #[test]
    fn existing_archive_file_with_same_name_is_kept() {
        let c = card();
        put(&c.archive.join("DSC00001.ARW"), &[b'X'; 4096]);
        let a = put(&c.card.join("100MSDCF/DSC00001.ARW"), &[b'A'; 4096]);

        assert_eq!(import(&c, &[a]), ["DSC00001-2.ARW"]);
        assert_eq!(fs::read(c.archive.join("DSC00001.ARW")).unwrap()[0], b'X');
        assert_eq!(fs::read(c.archive.join("DSC00001-2.ARW")).unwrap()[0], b'A');
    }

    #[test]
    fn raw_jpeg_pair_keeps_matching_suffix() {
        // Body A left DSC00001.JPG in the archive; body B shot RAW+JPEG with the same counter.
        // Without planning, the RAW kept its name and only the JPEG was renamed, splitting the pair.
        let c = card();
        put(&c.archive.join("DSC00001.JPG"), &[b'J'; 2048]);
        let raw = put(&c.card.join("100MSDCF/DSC00001.ARW"), &[b'R'; 4096]);
        let jpg = put(&c.card.join("100MSDCF/DSC00001.JPG"), &[b'K'; 2048]);

        assert_eq!(
            import(&c, &[raw, jpg]),
            ["DSC00001-2.ARW", "DSC00001-2.JPG"]
        );
        assert_eq!(fs::read(c.archive.join("DSC00001.JPG")).unwrap()[0], b'J');
    }

    #[test]
    fn identical_file_is_not_copied_twice() {
        let c = card();
        let a = put(&c.card.join("100MSDCF/DSC00001.ARW"), &[b'A'; 4096]);

        let first = import(&c, std::slice::from_ref(&a));
        let second = import(&c, &[a]);

        assert_eq!(first, second);
        assert_eq!(names_in(&c.archive), ["DSC00001.ARW"]);
    }

    #[test]
    fn pair_with_shared_sidecar_from_a_second_body_moves_together() {
        // Both bodies wrote DSC00001.ARW + DSC00001.JPG + DSC00001.xmp. The second body's pair and
        // its own xmp must land together under -2, and the first body's files stay untouched.
        let c = card();
        let mut sources = Vec::new();
        for (folder, byte) in [("100MSDCF", b'A'), ("101MSDCF", b'B')] {
            for ext in ["ARW", "JPG"] {
                sources.push(put(
                    &c.card.join(format!("{folder}/DSC00001.{ext}")),
                    &[byte; 512],
                ));
            }
            put(&c.card.join(format!("{folder}/DSC00001.xmp")), &[byte; 16]);
        }

        assert_eq!(
            import(&c, &sources),
            [
                "DSC00001.ARW",
                "DSC00001.JPG",
                "DSC00001-2.ARW",
                "DSC00001-2.JPG"
            ]
        );
        assert_eq!(fs::read(c.archive.join("DSC00001.xmp")).unwrap()[0], b'A');
        assert_eq!(fs::read(c.archive.join("DSC00001-2.xmp")).unwrap()[0], b'B');
    }

    #[test]
    fn case_variants_in_one_batch_get_distinct_names() {
        // An exFAT or SMB archive would fold these two onto one file.
        let c = card();
        let upper = put(&c.card.join("a/IMG_0001.JPG"), b"upper");
        let lower = put(&c.card.join("b/img_0001.jpg"), b"lower");

        assert_eq!(
            import(&c, &[upper, lower]),
            ["IMG_0001.JPG", "img_0001-2.jpg"]
        );
    }
}
