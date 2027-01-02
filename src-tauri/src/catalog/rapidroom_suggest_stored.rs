//! What belongs to the photo at a path, and not to the path: the recognised picture and the keywords
//! that were dismissed (#1257).

use crate::catalog::index::rows::Stamp;
use rusqlite::{Connection, OptionalExtension, params};
use std::path::Path;

/// A row of an older version has no size and time, so its picture is looked at once more.
pub fn ensure_schema(conn: &Connection) -> rusqlite::Result<()> {
    let has_stamp: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM pragma_table_info('kw_embeds') WHERE name = 'mtime')",
        [],
        |row| row.get(0),
    )?;
    if has_stamp {
        return Ok(());
    }
    conn.execute_batch(
        "ALTER TABLE kw_embeds ADD COLUMN size INTEGER;
         ALTER TABLE kw_embeds ADD COLUMN mtime INTEGER;",
    )
}

/// Without a `stamp` the file can't be reached, and what is stored is the best there is.
pub fn embedding(
    conn: &Connection,
    key: &str,
    stamp: Option<Stamp>,
) -> rusqlite::Result<Option<Vec<u8>>> {
    conn.prepare_cached(
        "SELECT embed FROM kw_embeds WHERE key = ?1 AND (?2 IS NULL OR (size = ?2 AND mtime = ?3))",
    )?
    .query_row(
        params![key, stamp.map(|s| s.size as i64), stamp.map(|s| s.mtime)],
        |row| row.get(0),
    )
    .optional()
}

pub fn store_embedding(
    conn: &Connection,
    key: &str,
    stamp: Stamp,
    embed: &[u8],
) -> rusqlite::Result<()> {
    conn.prepare_cached(
        "INSERT OR REPLACE INTO kw_embeds (key, embed, size, mtime) VALUES (?1, ?2, ?3, ?4)",
    )?
    .execute(params![key, embed, stamp.size as i64, stamp.mtime])?;
    Ok(())
}

/// A renamed or moved photo, with its virtual copies. What the new name had was of another photo.
pub fn follow_move(conn: &Connection, old: &Path, new: &Path) -> rusqlite::Result<()> {
    if old == new {
        return Ok(());
    }
    let (old, new) = (old.to_string_lossy(), new.to_string_lossy());
    // '>' comes after '='.
    const OF_PHOTO: &str = "(key = ?1 OR (key >= ?1 || '?vc=' AND key < ?1 || '?vc>'))";
    for table in ["kw_embeds", "kw_dismissed"] {
        conn.prepare_cached(&format!("DELETE FROM {table} WHERE {OF_PHOTO}"))?
            .execute([&new])?;
        conn.prepare_cached(&format!(
            "UPDATE {table} SET key = ?2 || substr(key, length(?1) + 1) WHERE {OF_PHOTO}"
        ))?
        .execute([&old, &new])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::index::{self, roots, rows};
    use std::path::PathBuf;

    const FIRST: Stamp = Stamp {
        size: 100,
        mtime: 1,
    };
    const OTHER: Stamp = Stamp {
        size: 100,
        mtime: 2,
    };

    fn catalog() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        index::register_functions(&conn).unwrap();
        index::create_schema(&conn).unwrap();
        conn
    }

    #[test]
    fn a_picture_is_recognised_again_when_another_file_has_its_name() {
        let conn = catalog();
        store_embedding(&conn, "/p/A.jpg", FIRST, b"first").unwrap();
        let stored = |stamp| embedding(&conn, "/p/A.jpg", stamp).unwrap();
        assert_eq!(stored(Some(FIRST)).unwrap(), b"first");
        assert_eq!(stored(Some(OTHER)), None);
        // The drive is not connected.
        assert_eq!(stored(None).unwrap(), b"first");
        // What an older version writes into the same catalog.
        conn.execute(
            "INSERT OR REPLACE INTO kw_embeds (key, embed) VALUES ('/p/A.jpg', x'01')",
            [],
        )
        .unwrap();
        assert_eq!(stored(Some(FIRST)), None);
    }

    #[test]
    fn dismissed_keywords_stay_with_their_photo() {
        let conn = catalog();
        let dir = tempfile::tempdir().unwrap();
        let path = |name: &str| dir.path().join(name);
        let dismiss = |name: &str, keyword: &str| {
            let key = path(name).to_string_lossy().into_owned();
            conn.execute("INSERT INTO kw_dismissed VALUES (?1, ?2)", [&key, keyword])
                .unwrap();
            store_embedding(&conn, &key, FIRST, keyword.as_bytes()).unwrap();
        };
        let list = || -> Vec<(String, String)> {
            let mut statement = conn
                .prepare(
                    "SELECT d.key, d.keyword || ' ' || CAST(e.embed AS TEXT) FROM kw_dismissed d
                     JOIN kw_embeds e ON e.key = d.key ORDER BY d.key",
                )
                .unwrap();
            let rows = statement.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get(1)?)));
            rows.unwrap()
                .map(Result::unwrap)
                .map(|(key, keyword)| {
                    let name = Path::new(&key).strip_prefix(dir.path()).unwrap();
                    (name.to_string_lossy().replace('\\', "/"), keyword)
                })
                .collect()
        };
        let names = |list: &[(&str, &str)]| -> Vec<(String, String)> {
            let row =
                |(name, keyword): &(&str, &str)| (name.to_string(), format!("{keyword} {keyword}"));
            list.iter().map(row).collect()
        };
        let apply = |moves: &[(&str, &str)]| {
            let moves: Vec<(PathBuf, PathBuf)> = moves
                .iter()
                .map(|(from, to)| (path(from), path(to)))
                .collect();
            rows::apply_moves(&conn, 1, &moves).unwrap();
        };

        dismiss("in/A.jpg", "of A");
        dismiss("in/A.jpg?vc=1a2b3c", "of its copy");
        dismiss("in/A.jpg2", "of a longer name");
        dismiss("in/B.jpg", "of B");
        dismiss("in/C.jpg", "of a deleted photo");
        // A swap, and then a name that another photo had once.
        apply(&[("in/A.jpg", "in/B.jpg"), ("in/B.jpg", "in/A.jpg")]);
        apply(&[("in/A.jpg", "in/C.jpg")]);
        let photos = [
            ("A.jpg2", "of a longer name"),
            ("B.jpg", "of A"),
            ("B.jpg?vc=1a2b3c", "of its copy"),
            ("C.jpg", "of B"),
        ];
        let inside = |folder: &str| photos.map(|(name, of)| (format!("{folder}/{name}"), of));
        let expected = |folder: &str| {
            let photos = inside(folder);
            names(&photos.each_ref().map(|(name, of)| (name.as_str(), *of)))
        };
        assert_eq!(list(), expected("in"));

        // The folder itself, onto a name that another folder had.
        dismiss("out/A.jpg2", "of a deleted folder");
        let (root, rel) = roots::locate_dir(&path("in")).unwrap();
        rows::ensure_root(&conn, &root).unwrap();
        rows::ensure_dir(&conn, &root.id, &rel).unwrap();
        apply(&[("in", "out")]);
        assert_eq!(list(), expected("out"));
    }
}
