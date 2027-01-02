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

#[test]
fn a_photo_date_set_here_counts_in_the_dates_and_in_taken() {
    let conn = catalog(&[("a.raf", "", "", ""), ("b.raf", "", "", "")]);
    conn.execute_batch(
        "UPDATE images SET capture_time = '2025-01-01 10:00:00';
         UPDATE images SET rapidroom_capture_time_override = '2026-03-03T12:00:00' WHERE rowid = 1;
         INSERT INTO images (file_id, copy_tag, kind, capture_time, added_at)
         SELECT file_id, 'abc123', kind, capture_time, 0 FROM images WHERE rowid = 1;",
    )
    .unwrap();
    let years = facets(&conn, "dates").unwrap();
    let shown: Vec<(&str, u64)> = years.iter().map(|f| (f.label.as_str(), f.count)).collect();
    assert_eq!(shown, [("2026", 2), ("2025", 1)]);
    for (query, expected) in [
        ("taken:2026-03-03", 2),
        ("taken:>=2026-02", 2),
        ("taken:2025", 1),
    ] {
        let found = query::search(&conn, query, &library_scope()).unwrap();
        assert_eq!(found.len(), expected, "{query}");
    }
}

#[test]
fn both_spellings_of_an_accent_are_found() {
    let conn = catalog(&[
        ("Cafe\u{301} O\u{304}.raf", "", "", ""),
        ("Caf\u{e9} \u{14c}.raf", "", "", ""),
    ]);
    conn.execute_batch(
        "UPDATE images SET keywords = 'Ko\u{304}ya' WHERE rowid = 1;
         UPDATE images SET keywords = 'K\u{14d}ya' WHERE rowid = 2;",
    )
    .unwrap();
    for query in [
        "caf\u{e9}",
        "cafe\u{301}",
        "\u{14d}",
        "o\u{304}",
        "keyword:k\u{14d}ya",
        "keyword:ko\u{304}ya",
    ] {
        let found = query::search(&conn, query, &library_scope()).unwrap();
        assert_eq!(found.len(), 2, "{query}");
    }
}

#[test]
fn a_search_for_a_date_reads_the_index_and_not_every_photo() {
    let conn = catalog(&[("a.raf", "", "", "")]);
    let scope = QueryScope {
        query: Some("taken:2026-03".into()),
        ..QueryScope::default()
    };
    let (condition, params) = query::scope_filter(&conn, &scope).unwrap().unwrap();
    let plan: Vec<String> = conn
        .prepare(&format!(
            "EXPLAIN QUERY PLAN SELECT i.rowid FROM images i WHERE {condition}"
        ))
        .unwrap()
        .query_map(rusqlite::params_from_iter(params), |row| row.get(3))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    let plan = plan.join("\n");
    assert!(
        plan.contains("images_capture (capture_time>? AND capture_time<?)"),
        "{plan}"
    );
}

/// #1358: the search ignores capitals, so the numbers must too.
#[test]
fn two_spellings_of_a_country_or_city_are_one_place_that_finds_both() {
    let names: Vec<String> = (0..8).map(|at| format!("{at}.raf")).collect();
    let photos: Vec<_> = names.iter().map(|n| (n.as_str(), "", "", "")).collect();
    let conn = catalog(&photos);
    for (rowid, country, city) in [
        (1, "japan", "Kyoto"),
        (2, "Japan", "KYOTO"),
        (3, "Japan", "Kyoto"),
        (4, "JAPAN", "Nara"),
        (5, "", "Oslo"),
        (6, "", "oslo"),
        (7, "Österreich", ""),
        (8, "ÖSTERREICH", ""),
    ] {
        conn.execute(
            "UPDATE images SET country = nullif(?2, ''), city = nullif(?3, '') WHERE rowid = ?1",
            rusqlite::params![rowid, country, city],
        )
        .unwrap();
    }
    let list = facets(&conn, "places").unwrap();
    let shown = |list: &[Facet]| -> Vec<(String, u64)> {
        list.iter().map(|f| (f.label.clone(), f.count)).collect()
    };
    let expected = |list: &[(&str, u64)]| -> Vec<(String, u64)> {
        list.iter().map(|(l, n)| (l.to_string(), *n)).collect()
    };
    assert_eq!(
        shown(&list),
        expected(&[("Japan", 4), ("Oslo", 2), ("ÖSTERREICH", 2)])
    );
    let cities = list[0].children.as_ref().unwrap();
    assert_eq!(shown(cities), expected(&[("Kyoto", 3), ("Nara", 1)]));
    for facet in list.iter().chain(cities) {
        assert_eq!(found(&conn, facet) as u64, facet.count, "{}", facet.query);
    }
}
