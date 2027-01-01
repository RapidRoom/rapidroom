use super::{create_schema, schema};
use rusqlite::{Connection, TransactionBehavior};

const ADDED_IMAGE_COLUMNS: [&str; 3] = [
    "thumb_key",
    "rapidroom_stack",
    "rapidroom_capture_time_override",
];

/// Brings a new or older catalog to the current schema in place. Keyword dismissals, XMP merge
/// states, CLIP embeddings and the rows of offline folders exist only here, so an older catalog
/// must never be rebuilt. The columns decide what is missing, not `user_version`: upstream's
/// version 2 has `images.thumb_key`, while version 2 of an earlier RapidRoom build has
/// `rapidroom_stack`, version 3 also has `rapidroom_capture_time_override`, and version 4 has all
/// of them. A catalog from a newer build keeps its version.
pub(super) fn migrate(conn: &mut Connection) -> rusqlite::Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    add_missing_columns(&tx)?;
    add_location_columns(&tx)?;
    create_schema(&tx)?;
    let version: i64 = tx.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if version < schema::SCHEMA_VERSION {
        // Audio files are no longer listed, and an offline folder is not listed again to drop them.
        tx.execute_batch(
            "DELETE FROM images WHERE file_id IN (SELECT file_id FROM files WHERE kind = 'audio');
             DELETE FROM files WHERE kind = 'audio';",
        )?;
        tx.execute_batch(&format!("PRAGMA user_version = {}", schema::SCHEMA_VERSION))?;
    }
    tx.commit()
}

fn add_missing_columns(conn: &Connection) -> rusqlite::Result<()> {
    let columns: Vec<String> = conn
        .prepare("SELECT name FROM pragma_table_info('images')")?
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let missing: Vec<&str> = ADDED_IMAGE_COLUMNS
        .into_iter()
        .filter(|column| !columns.iter().any(|name| name == column))
        .collect();
    if columns.is_empty() || missing.is_empty() {
        return Ok(());
    }
    for column in missing {
        conn.execute_batch(&format!("ALTER TABLE images ADD COLUMN {column} TEXT"))?;
    }
    // A folder listed under another key has its sidecars read again even when they are
    // unchanged, which fills the new columns. NULL would mean the folder was never listed.
    conn.execute_batch("UPDATE dirs SET listed_key = '' WHERE listed_key IS NOT NULL")
}

/// `images.gps_own` and `files.has_gps` for the location filter (#1131). The file's own GPS is
/// taken from the EXIF already stored, also for files that an older build read after the upgrade.
/// What the sidecars say is read again with them.
fn add_location_columns(conn: &Connection) -> rusqlite::Result<()> {
    let has_column = |name: &str| {
        conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM pragma_table_info('files') WHERE name = ?1)",
            [name],
            |row| row.get::<_, bool>(0),
        )
    };
    if !has_column("exif")? {
        return Ok(());
    }
    if !has_column("has_gps")? {
        conn.execute_batch(
            "ALTER TABLE files ADD COLUMN has_gps INTEGER;
             ALTER TABLE images ADD COLUMN gps_own INTEGER;
             UPDATE dirs SET listed_key = '' WHERE listed_key IS NOT NULL;",
        )?;
    }
    conn.execute_batch(
        "UPDATE files SET has_gps = 0
         WHERE has_gps IS NULL AND exif IS NOT NULL AND instr(exif, 'GPSLatitude') = 0",
    )?;
    let unknown: Vec<(i64, String)> = conn
        .prepare("SELECT file_id, exif FROM files WHERE has_gps IS NULL AND exif IS NOT NULL")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut mark = conn.prepare("UPDATE files SET has_gps = ?2 WHERE file_id = ?1")?;
    for (file_id, exif) in unknown {
        let has_gps = serde_json::from_str(&exif)
            .is_ok_and(|exif| crate::metadata::rapidroom_location::exif_gps(&exif).is_some());
        mark.execute((file_id, has_gps))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::add_missing_columns;
    use crate::catalog::index::{self, Index, rows, sibling};
    use rusqlite::Connection;
    use std::path::Path;

    const VERSION: &str = "SELECT CAST(user_version AS TEXT) FROM pragma_user_version";
    const V1: &str = include_str!("rapidroom_schema_v1.sql");
    const DATA: &str = r#"
INSERT INTO roots VALUES ('root_nas', 'library', 'photos', '/mnt/nas/photos', 1);
INSERT INTO dirs (dir_id, root_id, rel_path, photo_count, listed_key, touched, last_seen)
  VALUES (7, 'root_nas', 'japan', 1, 'old-key', 42, 1765000000000);
INSERT INTO files (file_id, dir_id, name, size, mtime, kind, fp, exif, exif_state)
  VALUES (11, 7, 'DSC1.ARW', 100, 200, 'photo', 'fp1', '{"Model":"ILCE-7CM2"}', 1);
INSERT INTO images (file_id, kind, rating, keywords, title, iso, added_at)
  VALUES (11, 'photo', 4, 'Places|Kyoto', 'Temple', 800, 1);
INSERT INTO files (file_id, dir_id, name, size, mtime, kind) VALUES (12, 7, 'memo.wav', 1, 2, 'audio');
INSERT INTO images (file_id, kind, title, added_at) VALUES (12, 'audio', 'Temple', 1);
INSERT INTO xmp_state VALUES ('/mnt/nas/photos/japan/DSC1.xmp', 'abc', 5, 6, '{"rating":4}');
INSERT INTO kw_embeds VALUES ('fp1', x'0102');
INSERT INTO kw_text_embeds VALUES ('kyoto', x'0304');
INSERT INTO kw_dismissed VALUES ('fp1', 'Osaka');
"#;

    #[derive(Clone, Copy, PartialEq)]
    enum Old {
        Upstream1,
        Upstream2,
        RapidRoom2,
        RapidRoom3,
    }

    fn old_catalog(path: &Path, old: Old) {
        let conn = Connection::open(path).unwrap();
        index::register_functions(&conn).unwrap();
        let (schema, extra) = match old {
            Old::Upstream1 => (V1.to_string(), "PRAGMA user_version = 1"),
            Old::Upstream2 => (
                V1.replace(
                    "  sidecar_mtime INTEGER,\n",
                    "  sidecar_mtime INTEGER,\n  thumb_key TEXT,\n",
                ),
                "UPDATE images SET thumb_key = 'thumb'; PRAGMA user_version = 2",
            ),
            Old::RapidRoom2 => (
                V1.replace(
                    "  from_ai TEXT,\n",
                    "  from_ai TEXT,\n  rapidroom_stack TEXT,\n",
                ),
                r#"UPDATE images SET rapidroom_stack = '{"id":"s"}'; PRAGMA user_version = 2"#,
            ),
            Old::RapidRoom3 => (
                V1.replace(
                    "  from_ai TEXT,\n",
                    "  from_ai TEXT,\n  rapidroom_stack TEXT,\n  rapidroom_capture_time_override TEXT,\n",
                ),
                r#"UPDATE images SET rapidroom_stack = '{"id":"s"}',
                     rapidroom_capture_time_override = '2026-03-03T12:00:00';
                   PRAGMA user_version = 3"#,
            ),
        };
        for batch in ["PRAGMA journal_mode = WAL", &schema, DATA, extra] {
            conn.execute_batch(batch).unwrap();
        }
    }

    fn text(index: &Index, sql: &str) -> String {
        index
            .read(|conn| conn.query_row(sql, [], |row| row.get(0)))
            .unwrap()
    }

    fn assert_data_kept(index: &Index) {
        for (sql, expected) in [
            (
                "SELECT key || ':' || keyword FROM kw_dismissed",
                "fp1:Osaka",
            ),
            ("SELECT hash || base FROM xmp_state", r#"abc{"rating":4}"#),
            ("SELECT hex(embed) FROM kw_embeds", "0102"),
            ("SELECT hex(embed) FROM kw_text_embeds", "0304"),
            (
                "SELECT kind || mount_path FROM roots",
                "library/mnt/nas/photos",
            ),
            ("SELECT exif FROM files", r#"{"Model":"ILCE-7CM2"}"#),
            (
                "SELECT CAST(count(*) AS TEXT) FROM images_fts WHERE images_fts MATCH 'Temple'",
                "1",
            ),
        ] {
            assert_eq!(text(index, sql), expected, "{sql}");
        }
        let dirs = index
            .read(|conn| rows::read_tree(conn, "root_nas", "", true))
            .unwrap();
        let (name, file) = &dirs[0].files[0];
        assert_eq!(
            (name.as_str(), file.images[0].facts.rating),
            ("DSC1.ARW", 4)
        );
        assert_eq!(dirs[0].files.len(), 1);
    }

    #[test]
    fn older_catalogs_are_upgraded_in_place_and_keep_their_data() {
        for old in [
            Old::Upstream1,
            Old::Upstream2,
            Old::RapidRoom2,
            Old::RapidRoom3,
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("index.db");
            old_catalog(&path, old);
            // The second round opens the upgraded catalog again.
            for _ in 0..2 {
                let index = Index::open(&path).unwrap();
                assert_eq!(text(&index, VERSION), "4");
                assert_data_kept(&index);
                let stack = text(&index, "SELECT coalesce(rapidroom_stack, '') FROM images");
                let expected = match old {
                    Old::RapidRoom2 | Old::RapidRoom3 => r#"{"id":"s"}"#,
                    Old::Upstream1 | Old::Upstream2 => "",
                };
                assert_eq!(stack, expected);
                let time = "SELECT coalesce(rapidroom_capture_time_override, '') FROM images";
                let expected = match old {
                    Old::RapidRoom3 => "2026-03-03T12:00:00",
                    _ => "",
                };
                assert_eq!(text(&index, time), expected);
                assert_eq!(text(&index, "SELECT listed_key FROM dirs"), "");
                if old == Old::Upstream2 {
                    assert_eq!(text(&index, "SELECT thumb_key FROM images"), "thumb");
                }
            }
        }
    }

    #[test]
    fn an_older_catalog_learns_which_files_carry_gps() {
        let conn = Connection::open_in_memory().unwrap();
        crate::catalog::index::register_functions(&conn).unwrap();
        crate::catalog::index::create_schema(&conn).unwrap();
        conn.execute_batch(
            "ALTER TABLE files DROP COLUMN has_gps;
             ALTER TABLE images DROP COLUMN gps_own;
             INSERT INTO files (file_id, dir_id, name, size, mtime, kind, exif) VALUES
               (1, 1, 'a.jpg', 1, 1, 'photo', '{\"GPSLatitude\":\"48 deg 8 min 13.8 sec\",\"GPSLatitudeRef\":\"N\",\"GPSLongitude\":\"11 deg 34 min 34 sec\",\"GPSLongitudeRef\":\"E\"}'),
               (2, 1, 'b.jpg', 1, 1, 'photo', '{\"GPSLatitude\":\"0 deg 0 min 0 sec\",\"GPSLatitudeRef\":\"N\",\"GPSLongitude\":\"0 deg 0 min 0 sec\",\"GPSLongitudeRef\":\"E\"}'),
               (3, 1, 'c.jpg', 1, 1, 'photo', '{\"Model\":\"X\"}');",
        )
        .unwrap();
        for _ in 0..2 {
            super::add_location_columns(&conn).unwrap();
        }
        let marked: Vec<i64> = conn
            .prepare("SELECT file_id FROM files WHERE has_gps = 1")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(marked, [1]);

        // An older build knows neither column: it stores the EXIF of a new photo without `has_gps`.
        conn.execute_batch(
            "INSERT INTO files (file_id, dir_id, name, size, mtime, kind, exif, exif_state)
             SELECT 4, 1, 'd.jpg', 1, 1, 'photo', exif, 1 FROM files WHERE file_id = 1",
        )
        .unwrap();
        super::add_location_columns(&conn).unwrap();
        let has_gps: Option<bool> = conn
            .query_row("SELECT has_gps FROM files WHERE file_id = 4", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(has_gps, Some(true));
    }

    #[test]
    fn added_columns_are_filled_from_unchanged_sidecars() {
        let _catalog = index::rapidroom_tests::catalog_guard();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.ARW"), "raw").unwrap();
        std::fs::write(
            dir.path().join("a.ARW.rrdata"),
            r#"{"version":1,"rating":2,"adjustments":null,"capture_time_override":"2026-03-03T12:00:00"}"#,
        )
        .unwrap();
        let ctx = crate::library::listing::ListingContext::current();
        let stored = || {
            crate::library::listing::refresh_dir(dir.path(), &ctx).unwrap();
            index::barrier();
            let (root, rel) = index::roots::locate_dir(dir.path()).unwrap();
            let dirs = index::get()
                .unwrap()
                .read(|conn| rows::read_tree(conn, &root.id, &rel, false))
                .unwrap();
            let facts = &dirs[0].files[0].1.images[0].facts;
            (facts.rating, facts.capture_time_override.clone())
        };
        let read = (2, Some("2026-03-03T12:00:00".to_string()));
        assert_eq!(stored(), read);
        // Without the forced read, an unchanged sidecar leaves the new column empty.
        index::submit_wait(1, |conn| {
            conn.execute_batch(
                "ALTER TABLE images DROP COLUMN rapidroom_capture_time_override;
                 ALTER TABLE images ADD COLUMN rapidroom_capture_time_override TEXT",
            )
        })
        .unwrap();
        assert_eq!(stored(), (2, None));
        index::submit_wait(1, |conn| {
            conn.execute_batch("ALTER TABLE images DROP COLUMN rapidroom_capture_time_override")?;
            add_missing_columns(conn)
        })
        .unwrap();
        assert_eq!(stored(), read);
    }

    /// The thumbnail of an offline photo is found through `thumb_key`, so a catalog that lacked
    /// the column has to fill it on the next listing, with or without a sidecar.
    #[test]
    fn thumbnail_keys_are_filled_for_edited_and_unedited_files() {
        let _catalog = index::rapidroom_tests::catalog_guard();
        let dir = tempfile::tempdir().unwrap();
        for name in ["edited.ARW", "unedited.ARW"] {
            std::fs::write(dir.path().join(name), "raw").unwrap();
        }
        std::fs::write(
            dir.path().join("edited.ARW.rrdata"),
            r#"{"version":1,"rating":2,"adjustments":{"exposure":0.5}}"#,
        )
        .unwrap();
        let ctx = crate::library::listing::ListingContext::current();
        let stored = || -> Vec<(String, Option<String>)> {
            crate::library::listing::refresh_dir(dir.path(), &ctx).unwrap();
            index::barrier();
            let (root, rel) = index::roots::locate_dir(dir.path()).unwrap();
            let dirs = index::get()
                .unwrap()
                .read(|conn| rows::read_tree(conn, &root.id, &rel, false))
                .unwrap();
            let mut keys: Vec<_> = dirs[0]
                .files
                .iter()
                .map(|(name, file)| (name.clone(), file.images[0].thumb_key.clone()))
                .collect();
            keys.sort();
            keys
        };
        let first = stored();
        assert_eq!(first.len(), 2);
        assert!(first.iter().all(|(_, key)| key.is_some()));
        assert_ne!(first[0].1, first[1].1);
        index::submit_wait(1, |conn| {
            conn.execute_batch("ALTER TABLE images DROP COLUMN thumb_key")?;
            add_missing_columns(conn)
        })
        .unwrap();
        assert_eq!(stored(), first);
    }

    #[test]
    fn interrupted_and_newer_catalogs_are_kept_and_only_damaged_ones_are_rebuilt() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("index.db");
        old_catalog(&path, Old::Upstream1);
        let set_version = |version: i64| {
            Connection::open(&path)
                .unwrap()
                .execute_batch(&format!("PRAGMA user_version = {version}"))
                .unwrap();
        };
        // One column already added, version never written.
        Connection::open(&path)
            .unwrap()
            .execute_batch("ALTER TABLE images ADD COLUMN rapidroom_stack TEXT")
            .unwrap();
        for (version, expected) in [(0, "4"), (9, "9")] {
            set_version(version);
            let index = Index::open(&path).unwrap();
            assert_eq!(text(&index, VERSION), expected);
            assert_data_kept(&index);
        }

        for suffix in ["-wal", "-shm"] {
            let _ = std::fs::remove_file(sibling(&path, suffix));
        }
        std::fs::write(&path, vec![b'x'; 8192]).unwrap();
        let index = Index::open(&path).unwrap();
        assert_eq!(text(&index, "SELECT CAST(count(*) AS TEXT) FROM dirs"), "0");
    }
}
