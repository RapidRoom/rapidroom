use super::*;

fn album(id: &str, name: &str, images: &[&str]) -> AlbumItem {
    AlbumItem::Album {
        count: 0,
        kind: Default::default(),
        rule: None,
        id: id.to_string(),
        name: name.to_string(),
        icon: None,
        images: images.iter().map(|s| (*s).to_string()).collect(),
    }
}

#[test]
fn save_albums_rejects_stale_revision_after_path_sync() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("albums.json");
    let mut rev = 0u64;

    let initial = save_albums_locked(
        &path,
        vec![album("a1", "Best", &["/p/IMG_1.ARW"])],
        0,
        &mut rev,
    )
    .unwrap();
    assert_eq!(initial.revision, 1);

    // A concurrent rename updates disk under the lock and advances the revision.
    let mut renames = HashMap::new();
    renames.insert("/p/IMG_1.ARW".to_string(), "/p/trip_1.ARW".to_string());
    let (_, changed) = update_albums_locked(&path, &mut rev, |tree| {
        let c = apply_path_changes_to_tree(tree, Some(&renames), None, None);
        ((), c)
    })
    .unwrap();
    assert!(changed);
    assert_eq!(rev, 2);

    // An in-flight client save carrying revision 1 is rejected and disk keeps the new path.
    let stale_err = save_albums_locked(
        &path,
        vec![album("a1", "Favorites", &["/p/IMG_1.ARW"])],
        1,
        &mut rev,
    )
    .unwrap_err();
    assert!(
        stale_err.starts_with(ALBUMS_CONFLICT_PREFIX),
        "unexpected error: {stale_err}"
    );
    assert_eq!(
        read_albums_at_path(&path).unwrap(),
        vec![album("a1", "Best", &["/p/trip_1.ARW"])]
    );

    // Retrying against revision 2 preserves the renamed path and applies the album rename.
    let retried = save_albums_locked(
        &path,
        vec![album("a1", "Favorites", &["/p/trip_1.ARW"])],
        2,
        &mut rev,
    )
    .unwrap();
    assert_eq!(retried.revision, 3);
    assert_eq!(
        read_albums_at_path(&path).unwrap(),
        vec![album("a1", "Favorites", &["/p/trip_1.ARW"])]
    );
}

#[test]
fn locked_update_merges_without_dropping_concurrent_path_changes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("albums.json");
    let mut rev = 0u64;

    save_albums_locked(
        &path,
        vec![album("a1", "Best", &["/p/IMG_1.ARW"])],
        0,
        &mut rev,
    )
    .unwrap();

    // While an import worker processes an external catalog, a move updates albums.json.
    let mut renames = HashMap::new();
    renames.insert("/p/IMG_1.ARW".to_string(), "/dst/IMG_1.ARW".to_string());
    update_albums_locked(&path, &mut rev, |tree| {
        let c = apply_path_changes_to_tree(tree, Some(&renames), None, None);
        ((), c)
    })
    .unwrap();

    // Merging the imported group under the lock preserves the moved path in unrelated albums.
    let imported_group = AlbumItem::Group {
        count: 0,
        id: "lightroom-import:cat".to_string(),
        name: "Lightroom".to_string(),
        icon: None,
        children: vec![album("lr1", "Imported", &["/lr/A.ARW"])],
    };
    update_albums_locked(&path, &mut rev, |tree| {
        tree.push(imported_group);
        ((), true)
    })
    .unwrap();

    let final_tree = read_albums_at_path(&path).unwrap();
    assert_eq!(final_tree.len(), 2);
    assert!(final_tree.contains(&album("a1", "Best", &["/dst/IMG_1.ARW"])));
}

#[test]
fn album_save_preserves_a_pending_rename_receipt() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("albums.json");
    let mut revision = 0;
    save_albums_locked(
        &path,
        vec![album("best", "Best", &["a.jpg"])],
        0,
        &mut revision,
    )
    .unwrap();
    let operation = uuid::Uuid::new_v4();
    let swap = HashMap::from([
        ("a.jpg".into(), "b.jpg".into()),
        ("b.jpg".into(), "a.jpg".into()),
    ]);
    finalize_rename_albums_locked(&path, &mut revision, operation, &swap).unwrap();
    // RapidRoom 2.5.0 deserializes the file directly as a plain array.
    let legacy: Vec<AlbumItem> = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(legacy, vec![album("best", "Best", &["b.jpg"])]);
    assert!(save_albums_locked(&path, vec![], 1, &mut revision).is_err());
    save_albums_locked(&path, vec![], 2, &mut revision).unwrap();
    assert!(
        serde_json::from_slice::<Vec<AlbumItem>>(&fs::read(&path).unwrap())
            .unwrap()
            .is_empty()
    );
    let updated = vec![album("best", "Favorites", &["b.jpg"])];
    save_albums_locked(&path, updated.clone(), 3, &mut revision).unwrap();
    finalize_rename_albums_locked(&path, &mut revision, operation, &swap).unwrap();
    assert_eq!(revision, 4);
    assert_eq!(read_albums_at_path(&path).unwrap(), updated);
}

#[test]
fn missing_smart_album_scope_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    assert!(validate_smart_album_scope(dir.path().to_str().unwrap()).is_ok());
    let missing = dir.path().join("offline");
    assert!(validate_smart_album_scope(missing.to_str().unwrap()).is_err());
}

#[test]
fn empty_smart_album_mountpoint_is_unavailable_only_when_its_volume_is_gone() {
    use crate::library::linux_mounts::MountEntry;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_str().unwrap();
    let mount = |fs_type: &str| MountEntry {
        root: "/".into(),
        mount_point: dir.path().to_path_buf(),
        fs_type: fs_type.to_string(),
        source: "test".to_string(),
    };

    assert!(validate_smart_album_scope_with_mounts(path, Some(&[mount("autofs")])).is_err());
    assert!(validate_smart_album_scope_with_mounts(path, Some(&[mount("cifs")])).is_ok());
    assert!(validate_smart_album_scope_with_mounts(path, None).is_ok());

    fs::write(dir.path().join("photo.raw"), b"not empty").unwrap();
    assert!(validate_smart_album_scope_with_mounts(path, Some(&[mount("autofs")])).is_ok());
}

#[cfg(unix)]
#[test]
fn smart_album_mountpoint_detection_resolves_scope_symlinks() {
    use crate::library::linux_mounts::MountEntry;

    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("target");
    let link = dir.path().join("link");
    fs::create_dir(&target).unwrap();
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let mounts = [MountEntry {
        root: "/".into(),
        mount_point: target,
        fs_type: "autofs".to_string(),
        source: "test".to_string(),
    }];

    assert!(validate_smart_album_scope_with_mounts(link.to_str().unwrap(), Some(&mounts)).is_err());
}

#[test]
fn smart_album_rules_survive_storage_formats_and_photo_path_sync() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("albums.json");
    let smart = AlbumItem::Smart {
        id: "smart-1".to_string(),
        name: "High ISO".to_string(),
        icon: None,
        rules: serde_json::json!({
            "version": 1,
            "scope": { "type": "folder", "path": "/photos/trip", "recursive": false },
            "filter": { "colors": [], "rating": 0, "rawStatus": "all" },
            "search": { "tags": ["iso>=1600"], "text": "", "mode": "AND" },
            "sort": { "key": "name", "order": "asc" },
            "grouping": "off",
            "futureRule": { "enabled": true }
        }),
    };
    let tree = vec![AlbumItem::Group {
        count: 0,
        id: "group-1".to_string(),
        name: "Automatic".to_string(),
        icon: None,
        children: vec![smart.clone()],
    }];

    fs::write(&path, serde_json::to_vec(&tree).unwrap()).unwrap();
    assert_eq!(read_albums_at_path(&path).unwrap(), tree);
    let legacy: Vec<AlbumItem> = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(legacy, tree);

    let envelope = AlbumFile {
        tree: tree.clone(),
        last_rename: None,
        draft_envelope: false,
    };
    fs::write(&path, serde_json::to_vec(&envelope).unwrap()).unwrap();
    assert_eq!(read_albums_at_path(&path).unwrap(), tree);

    let renames = HashMap::from([("/photos/trip".to_string(), "/elsewhere".to_string())]);
    let deletions = HashSet::from(["/photos/trip/a.raw".to_string()]);
    let changed =
        apply_path_changes_to_tree(&mut tree.clone(), Some(&renames), Some(&deletions), None);
    assert!(!changed);

    let mut rev = 0;
    save_albums_locked(&path, tree.clone(), 0, &mut rev).unwrap();
    let saved: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(
        saved[0]["children"][0]["rules"]["futureRule"]["enabled"],
        true
    );
    assert_eq!(
        saved[0]["children"][0]["rules"]["scope"]["path"],
        "/photos/trip"
    );
    assert_eq!(
        saved[0]["children"][0]["rules"]["scope"]["recursive"],
        false
    );
}

#[test]
fn opening_a_rapidroom_library_preserves_rules_offline_members_and_rename_receipts() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("albums.json");
    let original = serde_json::json!([{
        "type":"group","name":"Travel","id":"g","icon":null,
        "lastRename":"08ec26f2-9f84-4758-a789-b1897ecf0001",
        "children":[
            {"type":"album","id":"a","name":"Offline","icon":null,"images":["/mnt/offline/beach.ARW","/mnt/offline/beach.ARW?vc=1"]},
            {"type":"smart","id":"s","name":"Stars","icon":null,"rules":{"version":1,"scope":{"path":"/mnt/offline"},"filters":{"rating":4},"unknown":{"keep":true}}}
        ]
    }]);
    let bytes = serde_json::to_vec(&original).unwrap();
    fs::write(&path, &bytes).unwrap();
    let mut file = read_album_file(&path).unwrap();
    assert_eq!(fs::read(&path).unwrap(), bytes);
    write_album_file(&path, &mut file).unwrap();
    let saved: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(saved, original);
}

fn group(id: &str, children: Vec<AlbumItem>) -> AlbumItem {
    AlbumItem::Group {
        count: 0,
        id: id.to_string(),
        name: id.to_string(),
        icon: None,
        children,
    }
}

#[test]
fn restoring_a_group_leaves_out_albums_that_were_made_again() {
    let removed = || {
        vec![RemovedAlbum {
            parent: Some("trips".to_string()),
            item: group(
                "import",
                vec![
                    album("japan", "Japan", &["/p/old.ARW"]),
                    group(
                        "2019",
                        vec![
                            album("oregon", "Oregon", &["/p/old.ARW"]),
                            album("own", "Own", &["/p/own.ARW"]),
                        ],
                    ),
                ],
            ),
        }]
    };
    let japan = album("japan", "Japan again", &["/p/new.ARW"]);

    // An album inside the group is back, at the top level.
    let mut tree = vec![group("trips", vec![]), japan.clone()];
    restore_albums(&mut tree, removed()).unwrap();
    let AlbumItem::Group { mut children, .. } = removed().remove(0).item else {
        unreachable!()
    };
    children.remove(0);
    let restored = vec![
        group("trips", vec![group("import", children)]),
        japan.clone(),
    ];
    assert_eq!(tree, restored);
    restore_albums(&mut tree, removed()).unwrap();
    assert_eq!(tree, restored);

    // The group itself and a group in it are back, without the user's own album.
    let again = group(
        "import",
        vec![japan, group("2019", vec![album("oregon", "Oregon", &[])])],
    );
    let mut tree = vec![group("trips", vec![]), again.clone()];
    restore_albums(&mut tree, removed()).unwrap();
    assert_eq!(
        tree,
        vec![
            group("trips", vec![album("own", "Own", &["/p/own.ARW"])]),
            again
        ]
    );
}

/// #1356: a search saved from a folder follows a rename or move of it, or of one above it.
#[test]
fn a_smart_album_follows_its_folder() {
    let smart = |version: u32, path: &str| AlbumItem::Smart {
        id: "s".to_string(),
        name: "Stars".to_string(),
        icon: None,
        rules: serde_json::json!({
            "version": version,
            "scope": { "type": "folder", "path": path, "recursive": true },
            "search": { "tags": ["rating:>=3"] }
        }),
    };
    let moved = |album: AlbumItem, from: &str, to: &str| {
        let mut tree = vec![group("g", vec![album])];
        let changed = apply_path_changes_to_tree(&mut tree, None, None, Some((from, to)));
        (changed, tree)
    };
    let trip = || smart(1, "/photos/2024/trip");
    for (from, to, expected) in [
        (
            "/photos/2024/trip",
            "/photos/2024/Japan",
            "/photos/2024/Japan",
        ),
        ("/photos/2024", "/archive/2024", "/archive/2024/trip"),
    ] {
        let expected = vec![group("g", vec![smart(1, expected)])];
        assert_eq!(moved(trip(), from, to), (true, expected));
    }
    // A folder beside it, and rules of a newer app.
    let same = |album: AlbumItem| (false, vec![group("g", vec![album])]);
    assert_eq!(moved(trip(), "/photos/2024/tri", "/x"), same(trip()));
    let newer = || smart(2, "/photos/2024/trip");
    assert_eq!(moved(newer(), "/photos/2024", "/x"), same(newer()));
}
