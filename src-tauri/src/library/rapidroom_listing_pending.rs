//! #632: a slow folder shows its photos first; ratings, labels, flags and keywords follow. A row
//! whose values were not read yet is `pending` in the catalog and `is_pending` in the grid, which
//! reads them with `read_pending_values`.
use super::*;
use std::time::{Duration, Instant};

/// The readers mostly wait for the share, so there are more of them than processor cores.
const READERS: usize = 16;
const CHUNK: usize = 64;

/// A folder on a fast disk is complete within this time and never shows a pending photo.
const READ_BEFORE_SHOWING: Duration = Duration::from_millis(400);

/// Which values a listing reads from the files. The others stay `pending`.
#[derive(Clone, Copy, Debug)]
pub enum Fill {
    All,
    /// What is new or changed. Rows that are already pending are left to the grid.
    Changed,
    Until(Instant),
}

impl Fill {
    pub(super) fn is_over(self) -> bool {
        matches!(self, Fill::Until(end) if Instant::now() >= end)
    }
}

impl ListingContext {
    pub fn for_changes() -> ListingContext {
        ListingContext {
            fill: Fill::Changed,
            ..ListingContext::current()
        }
    }

    /// Groups that leave out edited photos are made here, so they need every value.
    pub(super) fn allow_pending(&mut self, asked: bool) -> bool {
        let allowed = asked && self.settings.group_edited_files.unwrap_or(true);
        if allowed {
            self.fill = Fill::Until(Instant::now() + READ_BEFORE_SHOWING);
        }
        allowed
    }
}

/// Such a photo is read by the metadata workers, which wait for the download.
pub(super) fn waits_for_cloud(virtual_path: &str) -> bool {
    let (source, sidecar) = parse_virtual_path(virtual_path);
    let mut full = source.clone().into_os_string();
    full.push(".xmp");
    [sidecar, source.with_extension("xmp"), full.into()]
        .iter()
        .any(|path| is_cloud_placeholder(path))
}

/// The values of an unchanged `.xmp`, as it was last read. The stored row does not do: another
/// part of the app may have read a changed `.xmp` before the folder was listed.
pub(super) fn recorded_values(base: &Value) -> Meta {
    let mut metadata = crate::metadata::sidecar::ImageMetadata::default();
    if let Some(recorded) = crate::metadata::xmp::derived_meta([base]) {
        crate::metadata::xmp::seed(&mut metadata, &recorded);
    }
    metadata.meta
}

/// `None` when the edits can't be read now.
pub(super) fn shown_values(source: &Path) -> Option<Meta> {
    let sidecar = get_primary_sidecar_path(source);
    let mut metadata = match crate::metadata::xmp::try_load_shown(source, &sidecar, false) {
        Err(error) if error.kind() != std::io::ErrorKind::InvalidData => return None,
        read => read.unwrap_or_default(),
    };
    metadata.meta.rating = crate::metadata::exif_processing::resolve_rating(source, &metadata);
    Some(metadata.meta)
}

pub(super) fn camera_rating(source: &Path, fill: Fill) -> Option<u8> {
    if fill.is_over() {
        return None;
    }
    crate::metadata::exif_processing::try_embedded_rating(source)
        .ok()
        .map(|rating| rating.unwrap_or(0))
}

/// A row to read later. It keeps what the catalog last knew about this file.
pub(super) fn later(known: Option<&StoredFile>, tag: &str, sidecar: Option<Stamp>) -> ImageRow {
    let known = known.and_then(|file| file.images.iter().find(|image| image.copy_tag == tag));
    ImageRow {
        sidecar,
        pending: true,
        ..known.cloned().unwrap_or_else(|| default_row(tag))
    }
}

/// The photos that have neither an `.rrdata` nor an `.xmp`.
fn without_sidecars(paths: &[String]) -> HashSet<String> {
    let mut folders: HashMap<&Path, Vec<&Path>> = HashMap::new();
    for path in paths.iter().map(Path::new) {
        folders
            .entry(path.parent().unwrap_or(Path::new("")))
            .or_default()
            .push(path);
    }
    let mut found = HashSet::new();
    for (folder, photos) in folders {
        let Some(with) = crate::metadata::xmp::may_have_sidecars(folder, &photos) else {
            continue;
        };
        found.extend(
            photos
                .iter()
                .zip(with)
                .filter(|(_, with)| !with)
                .map(|(photo, _)| photo.to_string_lossy().into_owned()),
        );
    }
    found
}

/// `Member::row` for a photo without sidecars: a third of its file operations. `None` leaves the
/// photo to `Member`.
fn read_camera_values(path: &str) -> Option<(ImageFile, LooseImage)> {
    let (source, sidecar_path) = parse_virtual_path(path);
    if path.contains("?vc=")
        || is_video_file(&source)
        || is_video_project_file(&source)
        || is_cloud_placeholder(&source)
    {
        return None;
    }
    let rating = camera_rating(&source, Fill::All)?;
    // After the read: a file replaced meanwhile no longer has the stamp the catalog knows.
    let stamp = Stamp::read(&source)?;
    let mut row = ImageRow {
        thumb_key: index::unedited_thumbnail_key(&source, stamp),
        ..default_row("")
    };
    row.facts.rating = rating;
    let member = Member {
        virtual_path: path.to_string(),
        source,
        sidecar_path,
        copy_tag: String::new(),
        stamp,
        modified: stamp.modified_secs(),
        cloud: false,
        sidecar: None,
    };
    Some(member.listed(row))
}

pub(super) fn read_values(paths: Vec<String>) -> Vec<ImageFile> {
    static POOL: std::sync::OnceLock<Option<rayon::ThreadPool>> = std::sync::OnceLock::new();
    let pool = POOL.get_or_init(|| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(READERS)
            .thread_name(|i| format!("pending-values-{i}"))
            .build()
            .ok()
    });
    let plain = without_sidecars(&paths);
    let read = || -> (Vec<ImageFile>, Vec<LooseImage>) {
        paths
            .into_par_iter()
            .filter_map(|path| {
                if plain.contains(&path)
                    && let Some(listed) = read_camera_values(&path)
                {
                    return Some(listed);
                }
                let member = Member::read(path)?;
                let listed = member.listed(member.row().ok()?);
                // On a share that just went away every value reads as missing.
                (Stamp::read(&member.source) == Some(member.stamp)).then_some(listed)
            })
            .unzip()
    };
    let (files, mut images) = match pool {
        Some(pool) => pool.install(read),
        None => read(),
    };
    images.retain(|image| !image.row.pending);
    if !images.is_empty() && index::get().is_some() {
        index::submit_wait(images.len(), move |conn| {
            index::rows::fill_pending(conn, &images)
        });
    }
    files
}

/// Reads what is still pending in a folder that may have been left before the grid asked for
/// everything. Searches and counts of the whole library would take those photos for unrated.
pub(crate) fn read_rest(dir: &Path, is_stopped: impl Fn() -> bool) {
    index::barrier();
    let Some(stored) = roots::locate_dir(dir).and_then(|(root, rel)| stored_dir(&root.id, &rel))
    else {
        return;
    };
    let paths: Vec<String> = stored
        .files
        .iter()
        .filter(|(_, file)| !file.cloud)
        .flat_map(|(name, file)| {
            let source = dir.join(name).to_string_lossy().into_owned();
            file.images
                .iter()
                .filter(|image| image.pending)
                .map(move |image| virtual_path(&source, &image.copy_tag))
        })
        .filter(|path| !waits_for_cloud(path))
        .collect();
    for chunk in paths.chunks(CHUNK) {
        // Nothing read: the share may be gone, or only these photos can't be read.
        if is_stopped() || (read_values(chunk.to_vec()).is_empty() && !dir.is_dir()) {
            return;
        }
    }
    if !paths.is_empty() {
        crate::catalog::changed("counts");
    }
}

/// Completes a listing for callers that work with the values right away.
pub(super) fn read_pending(mut images: Vec<ImageFile>, settings: &AppSettings) -> Vec<ImageFile> {
    let paths: Vec<String> = images
        .iter()
        .filter(|image| image.is_pending)
        .map(|image| image.path.clone())
        .collect();
    if paths.is_empty() {
        return images;
    }
    let mut read: HashMap<String, ImageFile> = read_values(paths)
        .into_iter()
        .map(|image| (image.path.clone(), image))
        .collect();
    for image in &mut images {
        if let Some(values) = read.remove(&image.path) {
            *image = values;
        }
        image.group_id = None;
    }
    assign_group_ids(&mut images, settings);
    images
}

/// An offline snapshot keeps the values saved before instead of ones that were not read yet.
pub(crate) fn settle_for_snapshot(images: &mut [ImageFile], previous: &[ImageFile]) {
    if !images.iter().any(|image| image.is_pending) {
        return;
    }
    let previous: HashMap<&str, &ImageFile> = previous
        .iter()
        .map(|image| (image.path.as_str(), image))
        .collect();
    for image in images.iter_mut().filter(|image| image.is_pending) {
        if let Some(known) = previous.get(image.path.as_str()) {
            *image = ImageFile {
                modified: image.modified,
                size: image.size,
                group_id: image.group_id.take(),
                exif: image.exif.take(),
                ..(*known).clone()
            };
        }
        image.is_pending = false;
    }
}

/// Snapshots saved by 2.6.0 have the label and the keywords only in `tags`.
pub(crate) fn fill_from_tags(images: &mut [ImageFile]) {
    for image in images {
        if image.label.is_some() || !image.keywords.is_empty() {
            continue;
        }
        if let Some(tags) = &image.tags {
            let mut metadata = crate::metadata::sidecar::ImageMetadata::default();
            metadata.set_legacy_tags(tags.clone());
            image.label = metadata.meta.label;
            image.keywords = metadata.meta.keywords;
            image.from_ai = metadata.meta.from_ai;
        }
    }
}

#[derive(Deserialize)]
pub struct ListedFolder {
    path: String,
    recursive: bool,
}

/// Reads the values of photos that were listed without them. A photo missing from the answer
/// could not be read and is still pending. `complete` names the folder whose last photos these
/// are: its offline snapshot is saved again, now with all values.
#[tauri::command]
pub async fn read_pending_values(
    paths: Vec<String>,
    complete: Option<ListedFolder>,
    app_handle: AppHandle,
) -> Result<Vec<ImageFile>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let files = read_values(paths);
        if let Some(folder) = complete {
            crate::catalog::changed("counts");
            let ctx = ListingContext::current();
            if ctx.settings.enable_offline_browsing.unwrap_or(true)
                && let Some(images) = list_from_index(&folder.path, folder.recursive, &ctx)
            {
                crate::library::offline::record_snapshot(
                    &app_handle,
                    &folder.path,
                    folder.recursive,
                    &images,
                );
            }
        }
        files
    })
    .await
    .map_err(|e| format!("Task failed: {e}"))
}

#[cfg(test)]
#[path = "rapidroom_listing_pending_tests.rs"]
mod tests;
