use super::*;
use crate::library::linux_mounts::MountEntry;
use crate::library::tagging::embeddings::{self, FolderEmbeddings};

fn mount(path: &Path, fs_type: &str) -> MountEntry {
    MountEntry {
        root: "/".into(),
        mount_point: path.to_path_buf(),
        fs_type: fs_type.to_string(),
        source: "test".to_string(),
    }
}

#[test]
fn pruning_requires_a_missing_folder_with_an_accessible_local_parent() {
    let temp = tempfile::tempdir().unwrap();
    let cache = temp.path().join("cache");
    let library = temp.path().join("library");
    let present = library.join("present");
    let deleted = library.join("deleted");
    let missing_parent = temp.path().join("missing-parent").join("deleted");
    let remote = temp.path().join("remote");
    let remote_deleted = remote.join("deleted");
    fs::create_dir_all(&present).unwrap();
    fs::create_dir_all(&remote).unwrap();

    let store = FolderEmbeddings::default();
    for folder in [&present, &deleted, &missing_parent, &remote_deleted] {
        embeddings::save(&cache, folder, &store).unwrap();
    }
    let mounts = vec![mount(temp.path(), "ext4"), mount(&remote, "cifs")];

    prune_search_index_stores_with_mounts(&cache, None);
    assert!(embeddings::store_path(&cache, &deleted).exists());

    prune_search_index_stores_with_mounts(&cache, Some(&mounts));
    assert!(embeddings::store_path(&cache, &present).exists());
    assert!(!embeddings::store_path(&cache, &deleted).exists());
    assert!(embeddings::store_path(&cache, &missing_parent).exists());
    assert!(embeddings::store_path(&cache, &remote_deleted).exists());
}

#[cfg(unix)]
#[test]
fn pruning_keeps_stores_when_the_folder_may_only_be_unreachable() {
    let temp = tempfile::tempdir().unwrap();
    let cache = temp.path().join("cache");
    // A link to a drive that is unplugged: the link is there, its target is not.
    let library = temp.path().join("library");
    fs::create_dir_all(&library).unwrap();
    fs::create_dir_all(library.join("sibling")).unwrap();
    let dangling = library.join("external");
    std::os::unix::fs::symlink(temp.path().join("unplugged"), &dangling).unwrap();
    // A folder directly under a mount point that is not mounted: the parent is empty.
    let share = temp.path().join("share");
    let on_share = share.join("photos");
    fs::create_dir_all(&share).unwrap();

    let store = FolderEmbeddings::default();
    for folder in [&dangling, &on_share] {
        embeddings::save(&cache, folder, &store).unwrap();
    }
    let mounts = vec![mount(temp.path(), "ext4")];
    prune_search_index_stores_with_mounts(&cache, Some(&mounts));
    assert!(embeddings::store_path(&cache, &dangling).exists());
    assert!(embeddings::store_path(&cache, &on_share).exists());
}

#[test]
fn absent_removable_and_unknown_mounts_are_not_prunable() {
    let root = vec![mount(Path::new("/"), "ext4")];
    assert!(!mount_allows_pruning(
        Path::new("/mnt/drive/photos"),
        Path::new("/mnt/drive"),
        &root,
    ));
    assert!(!mount_allows_pruning(
        Path::new("/home/user/photos"),
        Path::new("/home/user"),
        &[],
    ));

    let mounted = vec![
        mount(Path::new("/"), "ext4"),
        mount(Path::new("/mnt/drive"), "ext4"),
    ];
    assert!(mount_allows_pruning(
        Path::new("/mnt/drive/photos"),
        Path::new("/mnt/drive"),
        &mounted,
    ));

    let remote = vec![
        mount(Path::new("/"), "ext4"),
        mount(Path::new("/mnt/drive"), "nfs"),
    ];
    assert!(!mount_allows_pruning(
        Path::new("/mnt/drive/photos"),
        Path::new("/mnt/drive"),
        &remote,
    ));
}
