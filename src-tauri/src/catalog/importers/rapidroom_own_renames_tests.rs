use super::*;

fn row(path: &str) -> Row<PhotoBase> {
    Row {
        entity: path.into(),
        value: PhotoBase::default(),
    }
}

#[test]
fn the_note_of_an_import_follows_later_renames_once() {
    let dir = tempfile::tempdir().unwrap();
    crate::catalog::TEST_DATA_DIR.set(Some(dir.path().into()));
    let pairs = |pairs: &[(&str, &str)]| -> Vec<(PathBuf, PathBuf)> {
        pairs.iter().map(|(a, b)| (a.into(), b.into())).collect()
    };
    // No import yet: nothing to note.
    note(&pairs(&[("/p/1", "/p/9")]));
    assert!(!dir.path().join("imports").exists());

    let base = Base {
        images: HashMap::from([
            ("1".into(), row("/p/1")),
            ("2".into(), row("/p/2?vc=abc123")),
        ]),
        named_at: now(),
        ..Base::default()
    };
    save_base("src_a", &base).unwrap();
    note(&pairs(&[("/p/1", "/p/2"), ("/p/2", "/p/1")]));
    note(&pairs(&[("/p", "/q")]));
    let names = |base: &Base| ["1", "2"].map(|key| base.images[key].entity.clone());
    let renamed = load_base("src_a");
    assert_eq!(names(&renamed), ["/q/2", "/q/1?vc=abc123"]);

    save_base("src_a", &renamed).unwrap();
    assert_eq!(names(&load_base("src_a")), ["/q/2", "/q/1?vc=abc123"]);
    // Another catalog has not seen them yet.
    save_base("src_b", &base).unwrap();
    prune();
    assert_eq!(names(&load_base("src_b")), ["/q/2", "/q/1?vc=abc123"]);
    save_base("src_b", &load_base("src_b")).unwrap();
    prune();
    assert_eq!(read(&folder().unwrap()).len(), 0);
    crate::catalog::TEST_DATA_DIR.set(None);
}
