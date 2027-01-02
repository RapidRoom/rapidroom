use super::*;
use crate::catalog::importers::lightroom::read_catalog;
use crate::integrations::lightroom::test_catalog::TestCatalog;

/// Four photos in one folder; 5 is a virtual copy of 1.
fn catalog(more: &str) -> ImportSource {
    let dir = tempfile::tempdir().unwrap();
    let catalog = TestCatalog::create(&dir.path().join("test.lrcat"));
    catalog.root(1, "/photos/", None);
    catalog.folder(1, 1, "");
    for id in 1..=4 {
        catalog.image(id, 1, &format!("photo{id}"), "ARW");
    }
    let db = &catalog.connection;
    db.execute_batch("INSERT INTO Adobe_images (id_local, rootFile, masterImage) VALUES (5, 1, 1)")
        .unwrap();
    db.execute_batch(more).unwrap();
    read_catalog(db, None).unwrap()
}

fn times(rows: &str) -> ImportSource {
    catalog(&format!(
        "ALTER TABLE Adobe_images ADD COLUMN captureTime;
        ALTER TABLE Adobe_images ADD COLUMN originalCaptureTime;
        {rows}"
    ))
}

fn time(id: i64, now: &str, before: &str) -> String {
    format!(
        "UPDATE Adobe_images SET captureTime = {now}, originalCaptureTime = {before} \
         WHERE id_local = {id};"
    )
}

fn corrected_times(source: &ImportSource) -> Vec<Option<&str>> {
    source
        .images
        .iter()
        .map(|i| i.corrected_time.as_deref())
        .collect()
}

#[test]
fn only_a_changed_time_is_a_correction() {
    let source = times(
        &[
            time(1, "'2024-07-01T18:00:00'", "'2024-07-01T09:00:00'"),
            time(2, "'2024-07-01T09:00:00'", "NULL"),
            time(3, "'2024-07-01T09:00:00.45'", "'2024-07-01T09:00:00'"),
            time(4, "'2024-07-01T09:00:00'", "''"),
            time(5, "'2024-07-01T18:00:00'", "'2024-07-01T09:00:00'"),
        ]
        .concat(),
    );
    let only = [Some("2024-07-01T18:00:00"), None, None, None, None];
    assert_eq!(corrected_times(&source), only);
    assert!(source.left_out.is_empty());
}

#[test]
fn a_zone_alone_is_no_correction() {
    let source = times(
        &[
            time(1, "'2024-07-01T09:00:00+09:00'", "'2024-07-01T09:00:00'"),
            time(2, "'2024-07-01T09:00:00-04:00'", "'2024-07-01T09:00:00Z'"),
            time(3, "'2024-07-01T18:00:00+09:00'", "'2024-07-01T09:00:00Z'"),
        ]
        .concat(),
    );
    let only = [None, None, Some("2024-07-01T18:00:00"), None, None];
    assert_eq!(corrected_times(&source), only);
}

#[test]
fn a_time_without_seconds_is_not_midnight() {
    let source = times(
        &[
            time(1, "'2024-07-01T14:00'", "'2024-07-01T14:00:00.000'"),
            time(2, "'2024-07-01T17:30'", "'2024-07-01T14:00-07:00'"),
            time(
                3,
                "'2024-07-01T14:00:00.0000000'",
                "'2024-07-01T14:00-07:00'",
            ),
        ]
        .concat(),
    );
    let only = [None, Some("2024-07-01T17:30:00"), None, None, None];
    assert_eq!(corrected_times(&source), only);
}

#[test]
fn times_that_have_no_place_here_are_counted() {
    let source = times(
        &[
            // The copy has kept the old time.
            time(1, "'2024-07-01T18:00:00'", "'2024-07-01T09:00:00'"),
            time(5, "'2024-07-01T09:00:00'", "NULL"),
            // No such day.
            time(2, "'1965-00-00T00:00:00'", "'2024-07-01T09:00:00'"),
        ]
        .concat(),
    );
    assert_eq!(source.left_out.get("captureTime"), Some(&2));
    assert_eq!(corrected_times(&source)[1], None);
}

#[test]
fn a_catalog_without_these_tables_is_read() {
    let source = catalog(
        "ALTER TABLE Adobe_images ADD COLUMN captureTime;
        UPDATE Adobe_images SET captureTime = '2024-07-01T18:00:00';",
    );
    assert_eq!(source.images.len(), 5);
    assert_eq!(corrected_times(&source), [None; 5]);
    assert!(source.stacks.is_empty() && source.left_out.is_empty());
}

#[test]
fn tables_with_other_columns_do_not_stop_the_import() {
    let source = catalog(
        "CREATE TABLE AgLibraryFolderStackImage (id_local, photo);
        INSERT INTO AgLibraryFolderStackImage VALUES (1, 1);
        CREATE TABLE AgLibraryPublishedCollection (id_local, title);
        CREATE TABLE AgLibraryPublishedCollectionImage (id_local, photo);",
    );
    assert_eq!(source.images.len(), 5);
    assert!(source.stacks.is_empty() && source.left_out.is_empty());
}

fn stacks(rows: &str) -> Vec<(String, Vec<String>)> {
    let source = catalog(&format!(
        "CREATE TABLE AgLibraryFolderStackImage (id_local INTEGER PRIMARY KEY, \
         collapsed INTEGER NOT NULL DEFAULT 0, image INTEGER NOT NULL DEFAULT 0, \
         position NOT NULL DEFAULT '', stack INTEGER NOT NULL DEFAULT 0);
        INSERT INTO AgLibraryFolderStackImage (image, position, stack) VALUES {rows};"
    ));
    source
        .stacks
        .into_iter()
        .map(|s| (s.key, s.images))
        .collect()
}

fn stack(key: &str, images: &[&str]) -> (String, Vec<String>) {
    (key.into(), images.iter().map(|i| i.to_string()).collect())
}

#[test]
fn stacks_keep_their_order() {
    assert_eq!(
        stacks("(3, 2.0, 7), (4, '10', 7), (2, 1.0, 7)"),
        [stack("7", &["2", "3", "4"])]
    );
    assert_eq!(
        stacks("(3, 'b', 7), (2, 'a', 7)"),
        [stack("7", &["2", "3"])]
    );
    // Without positions, in the order of the table.
    assert_eq!(stacks("(3, '', 7), (2, '', 7)"), [stack("7", &["3", "2"])]);
}

#[test]
fn a_photo_with_its_virtual_copy_is_no_stack() {
    assert!(stacks("(1, 1, 7), (5, 2, 7)").is_empty());
    // A copy on top stands for its photo.
    assert_eq!(
        stacks("(5, 1, 7), (2, 2, 7), (1, 3, 7)"),
        [stack("7", &["1", "2"])]
    );
    assert!(stacks("(2, 1, 7), (99, 2, 7)").is_empty());
}

#[test]
fn published_collections_with_photos_are_counted() {
    let source = catalog(
        "CREATE TABLE AgLibraryPublishedCollection (id_local, creationId, name);
        CREATE TABLE AgLibraryPublishedCollectionImage (id_local, collection, image);
        INSERT INTO AgLibraryPublishedCollection VALUES
            (1, 'com.adobe.ag.export.service.connection', 'Flickr'),
            (2, 'com.adobe.ag.library.collection.published', 'Japan'),
            (3, 'com.adobe.ag.library.collection.published.built-in', 'Photostream'),
            (4, 'com.adobe.ag.library.collection.published', 'Empty');
        INSERT INTO AgLibraryPublishedCollectionImage VALUES (1, 2, 1), (2, 2, 2), (3, 3, 1);",
    );
    assert_eq!(source.left_out.get("publishedCollections"), Some(&2));
}
