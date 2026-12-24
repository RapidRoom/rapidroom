use super::*;

/// Stores values that were read for rows still `pending`. A row that was changed or read by
/// somebody else in the meantime stays as it is.
pub fn fill_pending(conn: &Connection, images: &[LooseImage]) -> rusqlite::Result<()> {
    let mut dirs = HashSet::new();
    // Finding the drive of a folder may ask the share, so it is done once for each folder.
    let mut folders: HashMap<&Path, Option<(Arc<Root>, String)>> = HashMap::new();
    for image in images {
        let (Some(folder), Some(name)) = (image.source.parent(), image.source.file_name()) else {
            continue;
        };
        let Some((root, rel_dir)) = folders
            .entry(folder)
            .or_insert_with(|| roots::locate_dir(folder))
            .clone()
        else {
            continue;
        };
        let file = FileRef {
            root,
            rel_dir,
            name: name.to_string_lossy().into_owned(),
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
