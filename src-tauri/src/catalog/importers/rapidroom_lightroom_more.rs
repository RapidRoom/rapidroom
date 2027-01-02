//! What a Lightroom catalog holds besides edits, keywords and collections: corrected capture
//! times (#1333), stacks and published collections (#1334).
//!
//! The names of the tables and columns come from public descriptions of the catalog, not from
//! Adobe. So each one is looked up first, and nothing here makes an import fail.

use super::{
    ImportSource, SourceStack, column_or_null, normalize_capture_time, query_rows, table_columns,
    value_f64, value_i64, value_text,
};
use crate::library::capture_dates::normalize_capture_override;
use rusqlite::Connection;
use std::cmp::Ordering;
use std::collections::HashMap;

const SERVICE: &str = "com.adobe.ag.export.service.connection";
const PUBLISHED_SET: &str = "com.adobe.ag.library.group.published";

/// The corrected clock time, when Lightroom has kept another one from before. Both are read as the
/// clock showed them: a zone that was only added or changed is no correction.
fn corrected(now: Option<&str>, before: Option<&str>) -> Option<Result<String, ()>> {
    let before = normalize_capture_time(before?)?;
    let now = normalize_capture_time(now?)?;
    (now != before).then(|| normalize_capture_override(&now).ok_or(()))
}

fn read_times(
    conn: &Connection,
    source: &mut ImportSource,
    index: &HashMap<i64, usize>,
) -> Result<(), String> {
    let columns = table_columns(conn, "Adobe_images");
    if !["originalcapturetime", "capturetime"]
        .iter()
        .all(|name| columns.contains(*name))
    {
        return Ok(());
    }
    let mut times = HashMap::new();
    query_rows(
        conn,
        "SELECT id_local, captureTime, originalCaptureTime FROM Adobe_images \
         WHERE originalCaptureTime IS NOT NULL",
        |row| {
            let now = value_text(row.get_ref(1)?);
            let before = value_text(row.get_ref(2)?);
            if let Some(&i) = value_i64(row.get_ref(0)?).and_then(|id| index.get(&id))
                && let Some(time) = corrected(now.as_deref(), before.as_deref())
            {
                times.insert(i, time);
            }
            Ok(())
        },
    )?;
    if times.is_empty() {
        return Ok(());
    }
    let keys: HashMap<String, usize> = source
        .images
        .iter()
        .enumerate()
        .map(|(i, image)| (image.key.clone(), i))
        .collect();
    let mut lost = 0;
    for i in 0..source.images.len() {
        let master = source.images[i]
            .master_key
            .as_ref()
            .and_then(|key| keys.get(key));
        match (master, times.get(&i)) {
            (None, Some(Ok(time))) => source.images[i].corrected_time = Some(time.clone()),
            (None, Some(Err(()))) => lost += 1,
            // Here a virtual copy always has the time of its original.
            (Some(&master), time)
                if (time.is_some() || times.contains_key(&master))
                    && source.images[i].capture_time != source.images[master].capture_time =>
            {
                lost += 1;
            }
            _ => {}
        }
    }
    source.count_left_out("captureTime", lost);
    Ok(())
}

/// Numbers come first, in their order, and then text: both are in use for positions.
fn by_position(a: &(Option<f64>, String), b: &(Option<f64>, String)) -> Ordering {
    match (a.0, b.0) {
        (Some(a), Some(b)) => a.total_cmp(&b),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => a.1.cmp(&b.1),
    }
}

fn read_stacks(
    conn: &Connection,
    source: &mut ImportSource,
    index: &HashMap<i64, usize>,
) -> Result<(), String> {
    let columns = table_columns(conn, "AgLibraryFolderStackImage");
    if !columns.contains("stack") || !columns.contains("image") {
        return Ok(());
    }
    let mut rows = Vec::new();
    query_rows(
        conn,
        &format!(
            "SELECT stack, image, {} FROM AgLibraryFolderStackImage ORDER BY stack, rowid",
            column_or_null(&columns, "position")
        ),
        |row| {
            if let (Some(stack), Some(&i)) = (
                value_i64(row.get_ref(0)?),
                value_i64(row.get_ref(1)?).and_then(|id| index.get(&id)),
            ) {
                let position = row.get_ref(2)?;
                let place = (
                    value_f64(position),
                    value_text(position).unwrap_or_default(),
                );
                rows.push((stack, place, i));
            }
            Ok(())
        },
    )?;
    rows.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| by_position(&a.1, &b.1)));
    for rows in rows.chunk_by(|a, b| a.0 == b.0) {
        let mut images: Vec<String> = Vec::new();
        for (_, _, i) in rows {
            let image = &source.images[*i];
            // Lightroom stacks a virtual copy with its original. Here the two are together anyway.
            let photo = image.master_key.as_ref().unwrap_or(&image.key);
            if !images.contains(photo) {
                images.push(photo.clone());
            }
        }
        if images.len() > 1 {
            source.stacks.push(SourceStack {
                key: rows[0].0.to_string(),
                images,
            });
        }
    }
    Ok(())
}

/// Published collections with photos. A publish service also has empty ones from the start.
fn count_published(conn: &Connection, source: &mut ImportSource) -> Result<(), String> {
    let columns = table_columns(conn, "AgLibraryPublishedCollection");
    let members = table_columns(conn, "AgLibraryPublishedCollectionImage");
    if !columns.contains("id_local") || !members.contains("collection") {
        return Ok(());
    }
    let mut count = 0;
    query_rows(
        conn,
        &format!(
            "SELECT {} FROM AgLibraryPublishedCollection WHERE id_local IN \
             (SELECT collection FROM AgLibraryPublishedCollectionImage)",
            column_or_null(&columns, "creationId")
        ),
        |row| {
            let kind = value_text(row.get_ref(0)?).unwrap_or_default();
            count += usize::from(kind != SERVICE && kind != PUBLISHED_SET);
            Ok(())
        },
    )?;
    source.count_left_out("publishedCollections", count);
    Ok(())
}

pub(super) fn read(conn: &Connection, source: &mut ImportSource, index: &HashMap<i64, usize>) {
    for (what, read) in [
        ("capture times", read_times(conn, source, index)),
        ("stacks", read_stacks(conn, source, index)),
        ("published collections", count_published(conn, source)),
    ] {
        if let Err(e) = read {
            log::warn!("Could not read the {what} of a Lightroom catalog: {e}");
        }
    }
}

#[cfg(test)]
#[path = "rapidroom_lightroom_more_tests.rs"]
mod tests;
