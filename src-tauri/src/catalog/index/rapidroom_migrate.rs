use super::{create_schema, schema};
use rusqlite::{Connection, TransactionBehavior};

const ADDED_IMAGE_COLUMNS: [&str; 2] = ["rapidroom_stack", "rapidroom_capture_time_override"];

/// Brings a new or older catalog to the current schema in place. Keyword dismissals, XMP merge
/// states, CLIP embeddings and the rows of offline folders exist only here, so an older catalog
/// must never be rebuilt. A catalog from a newer build keeps its version.
pub(super) fn migrate(conn: &mut Connection) -> rusqlite::Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let columns: Vec<String> = tx
        .prepare("SELECT name FROM pragma_table_info('images')")?
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    if !columns.is_empty() {
        for column in ADDED_IMAGE_COLUMNS {
            if !columns.iter().any(|name| name == column) {
                tx.execute_batch(&format!("ALTER TABLE images ADD COLUMN {column} TEXT"))?;
            }
        }
    }
    create_schema(&tx)?;
    let version: i64 = tx.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if version < schema::SCHEMA_VERSION {
        tx.execute_batch(&format!("PRAGMA user_version = {}", schema::SCHEMA_VERSION))?;
    }
    tx.commit()
}

#[cfg(test)]
mod tests {
    use crate::catalog::index::{Index, rows, sibling};
    use rusqlite::Connection;
    use std::path::Path;

    const V1: &str = include_str!("rapidroom_schema_v1.sql");
    const DATA: &str = r#"
INSERT INTO roots VALUES ('root_nas', 'library', 'photos', '/mnt/nas/photos', 1);
INSERT INTO dirs (dir_id, root_id, rel_path, photo_count, listed_key, touched, last_seen)
  VALUES (7, 'root_nas', 'japan', 1, 'old-key', 42, 1765000000000);
INSERT INTO files (file_id, dir_id, name, size, mtime, kind, fp, exif, exif_state)
  VALUES (11, 7, 'DSC1.ARW', 100, 200, 'photo', 'fp1', '{"Model":"ILCE-7CM2"}', 1);
INSERT INTO images (file_id, kind, rating, keywords, title, iso, added_at)
  VALUES (11, 'photo', 4, 'Places|Kyoto', 'Temple', 800, 1);
INSERT INTO xmp_state VALUES ('/mnt/nas/photos/japan/DSC1.xmp', 'abc', 5, 6, '{"rating":4}');
INSERT INTO kw_embeds VALUES ('fp1', x'0102');
INSERT INTO kw_text_embeds VALUES ('kyoto', x'0304');
INSERT INTO kw_dismissed VALUES ('fp1', 'Osaka');
"#;

    fn old_catalog(path: &Path, version: i64) {
        let conn = Connection::open(path).unwrap();
        crate::catalog::index::register_functions(&conn).unwrap();
        let schema = if version == 1 {
            V1.to_string()
        } else {
            V1.replace(
                "  from_ai TEXT,\n",
                "  from_ai TEXT,\n  rapidroom_stack TEXT,\n",
            )
        };
        conn.execute_batch("PRAGMA journal_mode = WAL").unwrap();
        conn.execute_batch(&schema).unwrap();
        conn.execute_batch(DATA).unwrap();
        if version == 2 {
            conn.execute_batch(r#"UPDATE images SET rapidroom_stack = '{"id":"s"}'"#)
                .unwrap();
        }
        conn.execute_batch(&format!("PRAGMA user_version = {version}"))
            .unwrap();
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
        assert_eq!(file.images[0].facts.capture_time_override, None);
    }

    #[test]
    fn older_catalogs_are_upgraded_in_place_and_keep_their_data() {
        for version in [1, 2] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("index.db");
            old_catalog(&path, version);
            // The second round opens the upgraded catalog again.
            for _ in 0..2 {
                let index = Index::open(&path).unwrap();
                assert_eq!(
                    text(
                        &index,
                        "SELECT CAST(user_version AS TEXT) FROM pragma_user_version"
                    ),
                    "3"
                );
                assert_data_kept(&index);
                let stack = text(&index, "SELECT coalesce(rapidroom_stack, '') FROM images");
                assert_eq!(stack, if version == 2 { r#"{"id":"s"}"# } else { "" });
            }
        }
    }

    #[test]
    fn interrupted_and_newer_catalogs_are_kept_and_only_damaged_ones_are_rebuilt() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("index.db");
        old_catalog(&path, 1);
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
        for (version, expected) in [(0, "3"), (9, "9")] {
            set_version(version);
            let index = Index::open(&path).unwrap();
            assert_eq!(
                text(
                    &index,
                    "SELECT CAST(user_version AS TEXT) FROM pragma_user_version"
                ),
                expected
            );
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
