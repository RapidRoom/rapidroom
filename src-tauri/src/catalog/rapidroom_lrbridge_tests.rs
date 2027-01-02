use super::*;

fn photo(path: &str) -> Photo {
    Photo {
        id: path.into(),
        path: path.into(),
        ..Photo::default()
    }
}

fn album(id: &str, members: &[&str]) -> Album {
    Album {
        id: id.into(),
        path: vec!["Trips".into(), "Coast".into()],
        members: members.iter().map(|m| m.to_string()).collect(),
    }
}

/// Lightroom knows these photos, all in the album `old`.
fn base(members: &[&str]) -> Base {
    let mut base = Base::default();
    for path in members {
        base.photos.insert(
            path.to_string(),
            PhotoBase {
                path: path.to_string(),
                ..PhotoBase::default()
            },
        );
    }
    let known = album("old", members);
    base.albums.insert(
        known.id,
        AlbumBase {
            path: known.path,
            members: known.members,
            ..AlbumBase::default()
        },
    );
    base
}

#[test]
fn a_renamed_photo_stays_in_its_lightroom_collection() {
    let base = base(&["/p/a.arw", "/p/b.arw", "/p/c.arw"]);
    // `a` is renamed, `b` taken out of the album, `c` stays.
    let photos = [photo("/p/new.arw"), photo("/p/b.arw"), photo("/p/c.arw")];
    let albums = [album("old", &["/p/new.arw", "/p/c.arw"])];
    let pending = changes_since(&photos, &albums, &base, &HashSet::new(), 0);
    assert_eq!(pending.albums.len(), 1);
    assert_eq!(pending.albums[0].add, ["/p/new.arw"]);
    assert_eq!(pending.albums[0].remove, ["/p/b.arw"]);
}

#[test]
fn an_album_made_again_keeps_its_photos_in_the_lightroom_collection() {
    let base = base(&["/p/a.arw", "/p/b.arw"]);
    let photos = [photo("/p/a.arw"), photo("/p/b.arw")];
    let albums = [album("same-name", &["/p/a.arw"])];
    let deleted = HashSet::from(["old".to_string()]);
    let pending = changes_since(&photos, &albums, &base, &deleted, 0);
    let [made, gone] = pending.albums.as_slice() else {
        panic!("{:?}", pending.albums);
    };
    assert_eq!((made.id.as_str(), gone.id.as_str()), ("same-name", "old"));
    assert_eq!(made.add, ["/p/a.arw"]);
    assert!(gone.deleted);
    assert_eq!(gone.remove, ["/p/b.arw"]);
}

#[test]
fn a_deleted_album_still_empties_its_lightroom_collection() {
    let base = base(&["/p/a.arw", "/p/b.arw"]);
    let deleted = HashSet::from(["old".to_string()]);
    let pending = changes_since(&[photo("/p/a.arw")], &[], &base, &deleted, 0);
    assert!(pending.albums[0].deleted);
    assert_eq!(pending.albums[0].remove, ["/p/a.arw", "/p/b.arw"]);
}

// #1433: the next answer of Lightroom replaced what waits to be sent.
#[test]
fn what_lightroom_knows_is_set_aside_or_left_alone_when_it_cannot_be_read() {
    let dir = tempfile::tempdir().unwrap();
    crate::catalog::TEST_DATA_DIR.set(Some(dir.path().into()));
    let path = base_file("key").unwrap();
    std::fs::create_dir_all(&path).unwrap();
    assert!(edit_base("key", |base| base.last_ack = Some(1)).is_err());
    assert!(path.is_dir());

    std::fs::remove_dir(&path).unwrap();
    edit_base("key", |known| *known = base(&["/p/1"])).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    std::fs::write(&path, &bytes[..bytes.len() - 5]).unwrap();
    edit_base("key", |base| base.last_ack = Some(1)).unwrap();
    assert_eq!(load_base("key").last_ack, Some(1));
    crate::catalog::TEST_DATA_DIR.set(None);
    let notices = crate::library::rapidroom_own_files::take_notices_in(dir.path());
    let copy = notices[0].copy.as_ref().unwrap();
    assert_eq!(std::fs::read(copy).unwrap(), bytes[..bytes.len() - 5]);
}
