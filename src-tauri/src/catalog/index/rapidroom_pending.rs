use super::*;

/// Stores values that were read for rows still `pending`. A row that was changed or read by
/// somebody else in the meantime stays as it is.
pub fn fill_pending(conn: &Connection, images: &[LooseImage]) -> rusqlite::Result<()> {
    let mut dirs = HashSet::new();
    for image in images {
        let Some(file) = FileRef::of(&image.source) else {
            continue;
        };
        let Some((dir_id, file_id)) = find_file(conn, &file)? else {
            continue;
        };
        let waiting: bool = conn
            .prepare_cached(
                "SELECT EXISTS (SELECT 1 FROM files f JOIN images i ON i.file_id = f.file_id
                 WHERE f.file_id = ?1 AND f.size = ?2 AND f.mtime = ?3 AND i.copy_tag = ?4
                   AND i.pending = 1)",
            )?
            .query_row(
                params![
                    file_id,
                    image.stamp.size as i64,
                    image.stamp.mtime,
                    image.row.copy_tag
                ],
                |row| row.get(0),
            )?;
        if waiting {
            update_image(conn, file_id, &image.row)?;
            dirs.insert(dir_id);
        }
    }
    for dir_id in dirs {
        update_dir_counts(conn, dir_id)?;
    }
    Ok(())
}
