use super::*;
use crate::catalog::index::{create_schema, register_functions};

fn catalog(photos: &[(&str, &str, &str, &str)]) -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    register_functions(&conn).unwrap();
    create_schema(&conn).unwrap();
    conn.execute_batch(
        "INSERT INTO roots (root_id, kind, name, mount_path) VALUES ('r', 'library', 'p', '/p');
         INSERT INTO dirs (dir_id, root_id, rel_path) VALUES (1, 'r', '');",
    )
    .unwrap();
    for (name, make, model, lens) in photos {
        conn.execute(
            "INSERT INTO files (dir_id, name, size, mtime, kind) VALUES (1, ?1, 1, 1, 'raw')",
            [name],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO images (file_id, kind, make, model, lens, lens_text, added_at)
             VALUES (last_insert_rowid(), 'raw', ?1, ?2, ?3, ?3, 0)",
            [make, model, lens],
        )
        .unwrap();
    }
    conn
}

fn found(conn: &Connection, facet: &Facet) -> usize {
    query::search(conn, &facet.query, &library_scope())
        .unwrap()
        .len()
}

#[test]
fn two_spellings_of_a_camera_or_lens_are_one_entry_that_finds_both() {
    let conn = catalog(&[
        ("a.raf", "FUJIFILM", "X-T4", "XF35mmF1.4 R"),
        ("b.raf", "Fujifilm", "X-T4", "xf35mmf1.4 r"),
        ("c.raf", "FUJIFILM", "X-T4", "XF35mmF1.4 R"),
        ("d.raf", "FUJIFILM", "X-T40", "XF35mmF1.4 R WR"),
    ]);
    for (kind, first, second) in [
        ("cameras", "FUJIFILM X-T4", "FUJIFILM X-T40"),
        ("lenses", "XF35mmF1.4 R", "XF35mmF1.4 R WR"),
    ] {
        let list = facets(&conn, kind).unwrap();
        let shown: Vec<(&str, u64)> = list.iter().map(|f| (f.label.as_str(), f.count)).collect();
        assert_eq!(shown, [(first, 3), (second, 1)]);
        assert_eq!(found(&conn, &list[0]), 3, "{}", list[0].query);
        assert_eq!(found(&conn, &list[1]), 1, "{}", list[1].query);
    }
    for (field, expected) in [("camera", 2), ("lens", 2)] {
        let suggestions = complete(&conn, Vec::new(), field, "").unwrap();
        assert_eq!(suggestions.len(), expected, "{suggestions:?}");
    }
}
