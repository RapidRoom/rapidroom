//! RapidRoom-only thumbnail helpers: cache-hash inputs, the embedded raw
//! preview path with the culling size floor, AI-patch detection, the rename
//! cache migration, cache usage reporting, raw-header prefetching, and the
//! single-thumbnail generation entry points.
//!
//! Extracted from `library/thumbnails.rs` (glue plan #512, item 9); upstream's
//! module keeps the orchestration and calls these at the decision points.
//! Thumbnail bytes are unchanged.
use crate::app::settings::AppSettings;
use crate::decode::formats::{is_raw_file, is_video_project_file, may_have_alpha};
use crate::decode::image_loader;
use crate::library::file_ops::is_cloud_placeholder;
use crate::library::listing::enqueue_metadata;
use crate::library::sidecars::parse_virtual_path;
use crate::library::thumbnails::{
    ALWAYS_DECODED_KEY, CHECKERBOARD_KEY, emit_thumbnail_cache_setup_error, encode_thumbnail,
    generate_project_thumbnail, generate_thumbnail_data_with_metadata, regenerate_thumbnails,
    thumbnail_adjustments, thumbnail_render_key,
};
use crate::metadata::sidecar::{ImageMetadata, is_image_edited};
use crate::render::cache_utils::ThumbnailSourceFingerprint;
use crate::render::geometry::Crop;
use crate::render::gpu::context::GpuContext;
use crate::render::options::resolve_tonemapper_override;
use crate::render::source::Frame;
use anyhow::Result;
use image::DynamicImage;
use serde::Serialize;
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use tauri::{AppHandle, Manager};

pub(crate) fn cached_thumbnail(path: &Path) -> bool {
    let Ok(mut file) = fs::File::open(path) else {
        return false;
    };
    let mut marker = [0; 2];
    // Cache files left by older versions can end halfway through the JPEG.
    file.read_exact(&mut marker).is_ok()
        && marker == [0xff, 0xd8]
        && file.seek(SeekFrom::End(-2)).is_ok_and(|offset| offset > 2)
        && file.read_exact(&mut marker).is_ok()
        && marker == [0xff, 0xd9]
}

fn publish_thumbnail(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let directory = path.parent().unwrap_or_else(|| Path::new("."));
    // The error is shown to the user: without the temporary file's name.
    let mut temp = tempfile::NamedTempFile::new_in(directory)
        .map_err(|error| std::io::Error::from(error.kind()))?;
    temp.as_file_mut().write_all(data)?;
    temp.persist(path)?;
    Ok(())
}

pub(crate) fn write_thumbnail_pair(
    small: &Path,
    small_data: &[u8],
    medium: &Path,
    medium_data: &[u8],
) -> std::io::Result<()> {
    let result =
        publish_thumbnail(small, small_data).and_then(|()| publish_thumbnail(medium, medium_data));
    match &result {
        Ok(()) => crate::app::storage::record_thumbnail_write(
            (small_data.len() + medium_data.len()) as u64,
        ),
        Err(error) => log::warn!(
            "Could not write thumbnail cache pair {} / {}: {error}",
            small.display(),
            medium.display()
        ),
    }
    result
}

/// Tells the user that the cache can't be written. A folder that is gone was just cleared; it is
/// made again for the next thumbnail.
pub(crate) fn report_thumbnail_write_error(
    app_handle: &AppHandle,
    path: &str,
    error: &std::io::Error,
) {
    if error.kind() != std::io::ErrorKind::NotFound {
        emit_thumbnail_cache_setup_error(app_handle, path, &error.to_string());
    }
}

pub(crate) type ThumbnailPreload<'a> = (&'a DynamicImage, ThumbnailSourceFingerprint);

pub(crate) fn checked_thumbnail_preload(
    preloaded: Option<ThumbnailPreload<'_>>,
    source: ThumbnailSourceFingerprint,
) -> Option<&DynamicImage> {
    preloaded
        .filter(|(_, fingerprint)| *fingerprint == source)
        .map(|(image, _)| image)
}

#[cfg(test)]
mod thumbnail_disk_cache_tests {
    use super::*;

    fn write_source(path: &Path, pixels: &[u8], nanos: u32) {
        fs::write(path, pixels).unwrap();
        fs::OpenOptions::new()
            .write(true)
            .open(path)
            .unwrap()
            .set_times(fs::FileTimes::new().set_modified(
                std::time::UNIX_EPOCH + std::time::Duration::new(1_700_000_000, nanos),
            ))
            .unwrap();
    }

    #[test]
    fn thumbnail_identity_same_second_replacement_misses_disk_lookup() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("photo.bmp");
        let pixel = |red| {
            DynamicImage::ImageRgb8(image::RgbImage::from_pixel(16, 16, image::Rgb([red, 0, 0])))
        };
        let bmp = |image: &DynamicImage| {
            let mut bytes = std::io::Cursor::new(Vec::new());
            image.write_to(&mut bytes, image::ImageFormat::Bmp).unwrap();
            bytes.into_inner()
        };
        let first = bmp(&pixel(255));
        let second = bmp(&pixel(0));
        assert_eq!(first.len(), second.len());
        write_source(&source, &first, 100_000_000);
        let path = source.to_str().unwrap();
        let settings = AppSettings::default();
        let lookup = || {
            let hash = compute_thumbnail_cache_hash(path, &[], &settings).unwrap();
            dir.path().join(format!("{hash}_medium.jpg"))
        };
        let jpeg = encode_thumbnail(&pixel(255), 16).unwrap();
        fs::write(lookup(), &jpeg).unwrap();
        assert!(cached_thumbnail(&lookup()));
        write_source(&source, &second, 200_000_000);
        assert!(!cached_thumbnail(&lookup()));
        fs::write(lookup(), &jpeg).unwrap();
        let mut resized = second;
        resized.push(0);
        write_source(&source, &resized, 200_000_000);
        assert!(!cached_thumbnail(&lookup()));
    }

    #[test]
    fn thumbnail_identity_rejects_stale_preloaded_pixels() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("photo.png");
        let pixels = DynamicImage::new_rgb8(2, 2);
        let identity = || ThumbnailSourceFingerprint::read(&source).unwrap();
        write_source(&source, b"old", 100_000_000);
        let stale = identity();
        assert!(checked_thumbnail_preload(Some((&pixels, stale)), stale).is_some());
        write_source(&source, b"new", 200_000_000);
        assert!(checked_thumbnail_preload(Some((&pixels, stale)), identity()).is_none());
    }

    #[test]
    fn rejects_empty_and_truncated_cache_entries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preview.jpg");
        let jpeg = encode_thumbnail(&DynamicImage::new_rgb8(16, 16), 16).unwrap();

        for bytes in [&[][..], &jpeg[..jpeg.len() - 2]] {
            fs::write(&path, bytes).unwrap();
            assert!(!cached_thumbnail(&path));
        }
        fs::write(&path, jpeg).unwrap();
        assert!(cached_thumbnail(&path));
    }

    #[test]
    fn failed_second_publish_reports_failure_and_leaves_no_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let small = dir.path().join("small.jpg");
        let medium = dir.path().join("medium.jpg");
        fs::create_dir(&medium).unwrap();
        let jpeg = encode_thumbnail(&DynamicImage::new_rgb8(16, 16), 16).unwrap();

        assert!(write_thumbnail_pair(&small, &jpeg, &medium, &jpeg).is_err());
        assert!(!cached_thumbnail(&medium));
        assert_eq!(fs::read(&small).unwrap(), jpeg);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    }
}

pub(crate) fn compute_thumbnail_cache_hash(
    path_str: &str,
    adjustments_bytes: &[u8],
    settings: &AppSettings,
) -> Option<String> {
    let (source_path, _) = parse_virtual_path(path_str);
    let fingerprint = ThumbnailSourceFingerprint::read(&source_path)?;
    Some(thumbnail_cache_hash(
        path_str,
        fingerprint,
        adjustments_bytes,
        &thumbnail_render_key(settings, is_raw_file(&source_path)),
    ))
}

pub(crate) fn thumbnail_cache_hash(
    path_str: &str,
    fingerprint: ThumbnailSourceFingerprint,
    adjustments_bytes: &[u8],
    render_key: &str,
) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"rapidroom-thumbnail-v2\0");
    hasher.update(path_str.as_bytes());
    hasher.update(&fingerprint.len.to_le_bytes());
    let (before_epoch, elapsed) = match fingerprint.modified.duration_since(std::time::UNIX_EPOCH) {
        Ok(duration) => (false, duration),
        Err(error) => (true, error.duration()),
    };
    hasher.update(&[u8::from(before_epoch)]);
    hasher.update(&elapsed.as_secs().to_le_bytes());
    hasher.update(&elapsed.subsec_nanos().to_le_bytes());
    hasher.update(adjustments_bytes);
    hasher.update(render_key.as_bytes());
    if may_have_alpha(parse_virtual_path(path_str).0) {
        hasher.update(CHECKERBOARD_KEY);
    }
    // Thumbnails of a TIFF made before large colour profiles were read can have the wrong colours.
    if is_tiff_name(&parse_virtual_path(path_str).0) {
        hasher.update(TIFF_PROFILE_KEY);
    }
    if camera_match_with_agx(adjustments_bytes, render_key) {
        hasher.update(b"agx-camera-hue\0");
    }
    if two_vertical_guides(adjustments_bytes) {
        hasher.update(b"guided-signs\0");
    }
    if neutral_decoded_raw(adjustments_bytes, render_key) {
        hasher.update(b"editor-curve\0");
    }
    if let Some(installed) = camera_profile_key(adjustments_bytes) {
        hasher.update(b"camera-profile\0");
        hasher.update(installed.as_bytes());
    }
    hasher.finalize().to_hex().to_string()
}

/// The installed files for the camera profile of these edits: importing one changes the thumbnail.
fn camera_profile_key(adjustments_bytes: &[u8]) -> Option<String> {
    use crate::adjustments::dcp::library::{ProfileChoice, installed_key};
    // Every edit has the key; most hold null and need no parsing.
    let key = br#""cameraProfile":{"#;
    if !adjustments_bytes
        .windows(key.len())
        .any(|bytes| bytes == key)
    {
        return None;
    }
    let adjustments: serde_json::Value = serde_json::from_slice(adjustments_bytes).ok()?;
    ProfileChoice::of(&adjustments).map(|choice| installed_key(&choice))
}

/// Thumbnails with this look made before #1010 have the wrong dark oranges.
pub(crate) fn camera_match_with_agx(adjustments_bytes: &[u8], render_key: &str) -> bool {
    let adjustments = String::from_utf8_lossy(adjustments_bytes);
    let agx = render_key.contains("{ tonemapper_override: Some(1)")
        || (render_key.contains("{ tonemapper_override: None")
            && adjustments.contains(r#""toneMapper":"agx""#));
    agx && adjustments.contains(r#""cameraMatch":true"#)
}

/// Raws without edits, Match Camera or another default look, when they are always decoded: made
/// before #1148 with a curve that is only close to the editor's. Raws without a large preview and
/// those Match Camera finds nothing for had it too, but telling them apart would read every raw while
/// browsing.
pub(crate) fn neutral_decoded_raw(adjustments_bytes: &[u8], render_key: &str) -> bool {
    render_key.ends_with(ALWAYS_DECODED_KEY) && matches!(adjustments_bytes, b"" | b"null")
}

/// Thumbnails with two vertical guides made before #1049 can lean to the wrong side. The guides a
/// mask was drawn with count too, because it is placed with them.
pub(crate) fn two_vertical_guides(adjustments_bytes: &[u8]) -> bool {
    String::from_utf8_lossy(adjustments_bytes)
        .matches(r#""type":"vertical""#)
        .count()
        >= 2
}

/// In the cache keys of what is made from a TIFF, since #952 reads its large colour profile.
pub(crate) const TIFF_PROFILE_KEY: &[u8] = b"tiff-icc\0";

pub(crate) fn is_tiff_name(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("tif") || ext.eq_ignore_ascii_case("tiff"))
}

/// The edits a thumbnail shows. An error when they can't be read now: then there is no new
/// thumbnail, and the grid keeps the picture, the stars and the edited mark it has (#1193).
pub(crate) fn thumbnail_sidecar(sidecar: &Path) -> std::io::Result<Option<ImageMetadata>> {
    let bytes = crate::metadata::sidecar::read_stored_bytes(sidecar)
        .inspect_err(|error| log::warn!("No thumbnail for {}: {error}", sidecar.display()))?;
    Ok(bytes.and_then(|bytes| {
        crate::metadata::sidecar::parse_sidecar(std::str::from_utf8(&bytes).ok()?)
    }))
}

pub(crate) fn thumbnail_adjustment_bytes(path_str: &str) -> Vec<u8> {
    let (source_path, sidecar_path) = parse_virtual_path(path_str);
    // Reading a cloud placeholder would download it.
    if is_cloud_placeholder(&sidecar_path) {
        return Vec::new();
    }
    let metadata = fs::read_to_string(&sidecar_path)
        .ok()
        .and_then(|content| crate::metadata::sidecar::parse_sidecar(&content));
    thumbnail_adjustments(metadata.as_ref(), &source_path)
}

/// Invalidate keys affected by a rename, including virtual copies and swaps.
pub(crate) fn invalidate_renamed_thumbnails(
    thumb_cache_dir: &Path,
    images: &[crate::library::batch_rename::PathChange],
    settings: &AppSettings,
) {
    for change in images {
        let (source_path, _) = parse_virtual_path(&change.to);
        let Some(fingerprint) = ThumbnailSourceFingerprint::read(&source_path) else {
            continue;
        };
        let adjustments = thumbnail_adjustment_bytes(&change.to);
        let render_key = thumbnail_render_key(settings, is_raw_file(&source_path));
        for path in [&change.from, &change.to] {
            let hash = thumbnail_cache_hash(path, fingerprint, &adjustments, &render_key);
            for size in ["small", "medium"] {
                let _ = fs::remove_file(thumb_cache_dir.join(format!("{hash}_{size}.jpg")));
            }
        }
    }
}

fn can_use_embedded_preview(
    adjustments: &serde_json::Value,
    settings: &AppSettings,
    raw_dimensions: impl FnOnce() -> Option<(u32, u32, bool)>,
    source_path: &Path,
) -> bool {
    if adjustments.is_null() {
        return true;
    }
    if !adjustments.is_object() {
        return false;
    }
    let tm = resolve_tonemapper_override(settings, true);
    if is_image_edited(adjustments, source_path, true, tm)
        || adjustments["lensBlurEnabled"].as_bool().unwrap_or(false)
    {
        return false;
    }
    if adjustments["crop"].is_null() {
        return true;
    }
    let Ok(crop) = serde_json::from_value::<Crop>(adjustments["crop"].clone()) else {
        return false;
    };
    let Some((w, h, _)) = raw_dimensions() else {
        return false;
    };
    full_size_crop(&crop, w, h)
}

fn embedded_thumbnail_with(
    adjustments: &serde_json::Value,
    settings: &AppSettings,
    path: &Path,
    raw_dimensions: impl FnOnce() -> Option<(u32, u32, bool)>,
    preview: impl FnOnce(u32) -> Option<DynamicImage>,
) -> Option<DynamicImage> {
    if settings.always_decode_raw_thumbnails.unwrap_or(false)
        || !can_use_embedded_preview(adjustments, settings, raw_dimensions, path)
    {
        return None;
    }
    let resolution = settings.medium_thumbnail_resolution.unwrap_or(1280);
    let preview = preview(resolution)?;
    (preview.width().max(preview.height()) >= (resolution as f32 * 0.95) as u32).then_some(preview)
}

pub(crate) fn thumbnail_embedded_preview(
    adjustments: &serde_json::Value,
    settings: &AppSettings,
    file_bytes: &[u8],
    path: &str,
) -> Option<DynamicImage> {
    embedded_thumbnail_with(
        adjustments,
        settings,
        Path::new(path),
        || crate::decode::raw_processing::get_raw_dimensions(file_bytes),
        |resolution| image_loader::safe_embedded_preview(file_bytes, path, Some(resolution)),
    )
}

/// The develop defaults an unedited photo is shown with, without its in-camera crop. `None` when
/// it has edits, or when the defaults are the factory ones.
pub(crate) fn unedited_look(
    adjustments: Option<&serde_json::Value>,
    source_path: &Path,
) -> Option<serde_json::Value> {
    (adjustments.is_none_or(crate::render::adjustment_utils::is_unedited)
        && crate::adjustments::develop_defaults::is_customized(source_path))
    .then(|| crate::render::adjustment_utils::uncropped_default_adjustments(source_path))
}

/// `unedited_look` as part of a thumbnail's name. Version 3 of the Auto lens correction only finds
/// some more lenses, so it does not give every raw of the library a new thumbnail. The other
/// photos look as with version 2.
pub(crate) fn look_key(mut look: serde_json::Value, source_path: &Path) -> Vec<u8> {
    use crate::adjustments::rapidroom_lens::EMBEDDED_LENS_POLICY_VERSION;
    if crate::adjustments::rapidroom_lens::lens_policy_version(&look) > EMBEDDED_LENS_POLICY_VERSION
    {
        look["cameraLensCorrectionVersion"] = serde_json::json!(EMBEDDED_LENS_POLICY_VERSION);
    }
    // Such a raw shows the camera's own preview, which the way colours are made to fit never touches.
    if let Some(look) = look.as_object_mut()
        && crate::adjustments::develop_defaults::keeps_embedded_preview(source_path)
    {
        look.remove(crate::render::rapidroom_color_fit::COLOR_FIT_KEY);
    }
    serde_json::to_vec(&look).unwrap_or_default()
}

/// The camera's own preview for a raw whose recipe leaves the camera's look alone. It already
/// has the in-camera crop.
pub(crate) fn untouched_thumbnail(
    adjustments: &serde_json::Value,
    settings: &AppSettings,
    source_path: &Path,
) -> Option<DynamicImage> {
    let untouched = adjustments.is_null()
        || (crate::adjustments::develop_defaults::keeps_embedded_preview(source_path)
            && crate::render::rapidroom_color_fit::has_only_defaults(adjustments, source_path));
    untouched
        .then(|| embedded_thumbnail(adjustments, settings, source_path))
        .flatten()
}

/// The thumbnail-sized embedded preview of a raw file. On a network share
/// the file is read range by range instead of mapped.
pub(crate) fn embedded_thumbnail(
    adjustments: &serde_json::Value,
    settings: &AppSettings,
    path: &Path,
) -> Option<DynamicImage> {
    if !crate::library::file_ops::on_network_share(path) {
        let mmap = crate::library::file_ops::read_file_mapped(path).ok()?;
        return thumbnail_embedded_preview(adjustments, settings, &mmap, &path.to_string_lossy());
    }
    embedded_thumbnail_with(
        adjustments,
        settings,
        path,
        || {
            crate::decode::raw_processing::read_raw_header(path, |bytes| {
                crate::decode::raw_processing::get_raw_dimensions(bytes)
            })
        },
        |resolution| {
            crate::decode::rapidroom_image_loader::safe_embedded_preview_from_file(
                path,
                Some(resolution),
            )
        },
    )
}

fn full_size_crop(crop: &Crop, width: u32, height: u32) -> bool {
    let near = |a: f64, b: u32| a.is_finite() && a > 0.0 && (a - b as f64).abs() <= 1.0;
    crop.x.abs() <= 0.1
        && crop.y.abs() <= 0.1
        && ((near(crop.width, width) && near(crop.height, height))
            || (near(crop.width, height) && near(crop.height, width)))
}

/// Percent crops are stored against the full frame; convert them to pixels
/// against the oriented working size.
pub(crate) fn apply_percent_crop(
    frame: &mut Frame,
    adjustments: &serde_json::Value,
    working_w: u32,
    working_h: u32,
) {
    if adjustments["crop"]["unit"].as_str() != Some("%") {
        return;
    }
    let (oriented_w, oriented_h) = if frame.orientation % 2 == 1 {
        (working_h, working_w)
    } else {
        (working_w, working_h)
    };
    frame.crop = crate::render::geometry::crop_in_pixels(
        &adjustments["crop"],
        f64::from(oriented_w),
        f64::from(oriented_h),
    );
}

pub(crate) fn generate_single_thumbnail_and_cache(
    path_str: &str,
    thumb_cache_dir: &Path,
    gpu_context: Option<&GpuContext>,
    preloaded_image: Option<ThumbnailPreload<'_>>,
    force_regenerate: bool,
    app_handle: &AppHandle,
    settings: &AppSettings,
) -> Option<(String, String, u8, bool)> {
    let mut preloaded_image = preloaded_image;
    with_current_edits(path_str, || {
        generate_single_thumbnail_and_cache_with(
            path_str,
            thumb_cache_dir,
            gpu_context,
            preloaded_image.take(),
            force_regenerate,
            app_handle,
            settings,
            |_| {},
            None,
        )
    })
}

/// Runs `generate` again if the photo's edits changed meanwhile. An undo makes its own thumbnail,
/// but one that was started for the undone edits can be ready last, and the grid keeps the last.
fn with_current_edits<T>(path_str: &str, mut generate: impl FnMut() -> T) -> T {
    const ATTEMPTS: usize = 3;
    let mut edits = thumbnail_adjustment_bytes(path_str);
    for _ in 1..ATTEMPTS {
        let result = generate();
        let edits_now = thumbnail_adjustment_bytes(path_str);
        if edits_now == edits {
            return result;
        }
        edits = edits_now;
    }
    generate()
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn generate_single_thumbnail_and_cache_with(
    path_str: &str,
    thumb_cache_dir: &Path,
    gpu_context: Option<&GpuContext>,
    preloaded_image: Option<ThumbnailPreload<'_>>,
    force_regenerate: bool,
    app_handle: &AppHandle,
    settings: &AppSettings,
    before_generate: impl FnOnce(bool),
    before_decode: Option<&dyn Fn()>,
) -> Option<(String, String, u8, bool)> {
    if is_video_project_file(path_str) {
        return generate_project_thumbnail(
            path_str,
            thumb_cache_dir,
            gpu_context,
            force_regenerate,
            app_handle,
            settings,
        );
    }

    let (source_path, sidecar_path) = parse_virtual_path(path_str);
    let fingerprint = ThumbnailSourceFingerprint::read(&source_path);
    let sidecar_is_placeholder = is_cloud_placeholder(&sidecar_path);

    let mut metadata: Option<ImageMetadata> = None;
    let (rating, is_edited, adjustments_bytes) = if sidecar_is_placeholder {
        enqueue_metadata(
            app_handle,
            path_str.to_string(),
            source_path.clone(),
            sidecar_path.clone(),
        );
        (0, false, Vec::new())
    } else if let Some(meta) = thumbnail_sidecar(&sidecar_path).ok()? {
        let is_raw = crate::decode::formats::is_raw_file(path_str);
        let tm = resolve_tonemapper_override(settings, is_raw);
        let info = (
            crate::metadata::exif_processing::resolve_rating(&source_path, &meta),
            is_image_edited(&meta.adjustments, &source_path, is_raw, tm),
            thumbnail_adjustments(Some(&meta), &source_path),
        );
        metadata = Some(meta);
        info
    } else {
        // The grid takes over this rating, so an .xmp counts here as it does in the listing.
        let shown = crate::metadata::xmp::load_shown(&source_path, &sidecar_path, false);
        (
            crate::metadata::exif_processing::resolve_rating(&source_path, &shown),
            false,
            thumbnail_adjustments(None, &source_path),
        )
    };

    if let Some(remote) =
        crate::integrations::immich::placeholder_thumbnail(app_handle, path_str, thumb_cache_dir)
    {
        return remote.map(|(small, medium)| (small, medium, rating, is_edited));
    }

    let fingerprint = fingerprint?;
    let cache_hash = thumbnail_cache_hash(
        path_str,
        fingerprint,
        &adjustments_bytes,
        &thumbnail_render_key(settings, is_raw_file(&source_path)),
    );

    let small_path = thumb_cache_dir.join(format!("{}_small.jpg", cache_hash));
    let medium_path = thumb_cache_dir.join(format!("{}_medium.jpg", cache_hash));

    if !force_regenerate
        && cached_thumbnail(&small_path)
        && cached_thumbnail(&medium_path)
        && fingerprint.matches(&source_path)
    {
        crate::app::storage::mark_used(&small_path);
        return Some((
            small_path.to_string_lossy().into_owned(),
            medium_path.to_string_lossy().into_owned(),
            rating,
            is_edited,
        ));
    }

    if is_cloud_placeholder(&source_path) {
        return None;
    }

    before_generate(is_edited);

    let target_width_small = settings.small_thumbnail_resolution.unwrap_or(480);
    let target_width_medium = settings.medium_thumbnail_resolution.unwrap_or(1280);

    let thumb_result = generate_thumbnail_data_with_metadata(
        path_str,
        gpu_context,
        preloaded_image,
        app_handle,
        metadata.as_ref(),
        settings,
        before_decode,
        fingerprint,
    );

    if let Ok(thumb_image) = thumb_result
        && let (Ok(small_data), Ok(medium_data)) = (
            encode_thumbnail(&thumb_image, target_width_small),
            encode_thumbnail(&thumb_image, target_width_medium),
        )
        && fingerprint.matches(&source_path)
    {
        write_thumbnail_pair(&small_path, &small_data, &medium_path, &medium_data)
            .inspect_err(|error| report_thumbnail_write_error(app_handle, path_str, error))
            .ok()?;
        return Some((
            small_path.to_string_lossy().into_owned(),
            medium_path.to_string_lossy().into_owned(),
            rating,
            is_edited,
        ));
    }
    None
}

const RAW_HEADER_PREFETCH_BYTES: u64 = 8 * 1024 * 1024;

pub(crate) fn prefetch_source_file(path_str: &str, is_edited: bool, always_decode_raw: bool) {
    let (source_path, _) = parse_virtual_path(path_str);
    let Ok(mut file) = std::fs::File::open(&source_path) else {
        return;
    };
    let source_path_str = source_path.to_string_lossy().into_owned();
    if is_raw_file(&source_path_str) {
        let mut head = Vec::new();
        if (&mut file)
            .take(RAW_HEADER_PREFETCH_BYTES)
            .read_to_end(&mut head)
            .is_err()
        {
            return;
        }
        if !is_edited && !always_decode_raw {
            return;
        }
        let is_dng = source_path_str.to_lowercase().ends_with(".dng");
        let is_linear_dng = is_dng
            && crate::decode::raw_processing::get_raw_dimensions(&head)
                .is_some_and(|(_, _, is_linear)| is_linear);
        if is_linear_dng && !always_decode_raw {
            return;
        }
    }
    let _ = std::io::copy(&mut file, &mut std::io::sink());
}

#[derive(Serialize)]
pub struct ThumbnailCacheUsage {
    bytes: u64,
    files: u64,
}

pub async fn get_thumbnail_cache_usage(
    app_handle: AppHandle,
) -> Result<ThumbnailCacheUsage, String> {
    let directory = app_handle
        .path()
        .app_cache_dir()
        .map_err(|error| error.to_string())?
        .join("thumbnails");
    tauri::async_runtime::spawn_blocking(move || {
        let mut usage = ThumbnailCacheUsage { bytes: 0, files: 0 };
        let entries = match fs::read_dir(directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(usage),
            Err(error) => return Err(error.to_string()),
        };
        for entry in entries {
            let entry = entry.map_err(|error| error.to_string())?;
            let metadata = match fs::symlink_metadata(entry.path()) {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error.to_string()),
            };
            if metadata.is_file() {
                usage.bytes = usage.bytes.saturating_add(metadata.len());
                usage.files += 1;
            }
        }
        Ok(usage)
    })
    .await
    .map_err(|error| error.to_string())?
}

pub(crate) fn stream_thumbnail_regeneration(
    app_handle: &AppHandle,
    settings: &AppSettings,
) -> std::sync::mpsc::Sender<String> {
    let (sender, receiver) = std::sync::mpsc::channel();
    let app_handle = app_handle.clone();
    let settings = settings.clone();
    tauri::async_runtime::spawn_blocking(move || {
        regenerate_thumbnails(receiver.into_iter(), &app_handle, &settings, true);
    });
    sender
}

#[cfg(test)]
fn thumbnail_proxy_min_dim(
    file_bytes: &[u8],
    target_res: u32,
    crop: Option<&Crop>,
) -> Option<usize> {
    let (full_w, full_h, is_linear) =
        crate::decode::raw_processing::get_raw_dimensions(file_bytes)?;
    if !is_linear {
        return None;
    }
    let full_max_dim = full_w.max(full_h) as f64;
    let needed = match crop {
        Some(c) if c.width > 0.0 && c.height > 0.0 => {
            target_res as f64 * full_max_dim / c.width.max(c.height)
        }
        _ => target_res as f64,
    };
    Some(needed.min(full_max_dim).ceil() as usize)
}

#[cfg(test)]
#[path = "rapidroom_thumbnails_raw_read_tests.rs"]
mod raw_read_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::file_ops::read_file_mapped;

    #[test]
    #[ignore = "requires RAPIDROOM_THUMBNAIL_QA_INPUT pointing to a local sample"]
    fn real_raw_thumbnail_probe() {
        let path = std::env::var("RAPIDROOM_THUMBNAIL_QA_INPUT").unwrap();
        let io_read_bytes = || {
            fs::read_to_string("/proc/self/io").ok().and_then(|s| {
                s.lines().find_map(|line| {
                    line.strip_prefix("read_bytes: ")
                        .and_then(|v| v.parse::<u64>().ok())
                })
            })
        };
        let io_before = io_read_bytes();
        let _file = fs::File::open(&path).unwrap();
        #[cfg(target_os = "linux")]
        if std::env::var("RAPIDROOM_THUMBNAIL_QA_COLD").as_deref() == Ok("1") {
            use std::os::fd::AsRawFd;
            // Only evict this read-only sample's clean pages, never the system cache.
            assert_eq!(
                unsafe { libc::posix_fadvise(_file.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED) },
                0
            );
        }
        let mmap = read_file_mapped(Path::new(&path)).unwrap();
        let settings = AppSettings::default();
        let input_dimensions = crate::decode::raw_processing::get_raw_dimensions(&mmap).unwrap();
        let start = std::time::Instant::now();
        let preview = thumbnail_embedded_preview(&serde_json::Value::Null, &settings, &mmap, &path);
        let seconds = start.elapsed().as_secs_f64();
        let dimensions = preview.as_ref().map(|p| (p.width(), p.height()));
        let defaults = thumbnail_embedded_preview(&serde_json::json!({}), &settings, &mmap, &path);
        assert_eq!(
            dimensions,
            defaults.as_ref().map(|p| (p.width(), p.height()))
        );
        assert!(
            thumbnail_embedded_preview(
                &serde_json::json!({"exposure": 0.5}),
                &settings,
                &mmap,
                &path
            )
            .is_none()
        );
        assert!(
            thumbnail_embedded_preview(
                &serde_json::json!({"aiPatches": [{}]}),
                &settings,
                &mmap,
                &path
            )
            .is_none()
        );
        let mut force_raw = settings.clone();
        force_raw.always_decode_raw_thumbnails = Some(true);
        assert!(
            thumbnail_embedded_preview(&serde_json::Value::Null, &force_raw, &mmap, &path)
                .is_none()
        );
        let fraction = std::env::var("RAPIDROOM_THUMBNAIL_QA_CROP_FRACTION")
            .ok()
            .map(|v| v.parse::<f64>().unwrap())
            .unwrap_or(1.0);
        assert!(fraction > 0.0 && fraction <= 1.0);
        let crop = Crop {
            x: 0.0,
            y: 0.0,
            width: f64::from(input_dimensions.0) * fraction,
            height: f64::from(input_dimensions.1) * fraction,
        };
        let proxy_min = thumbnail_proxy_min_dim(&mmap, 1280, Some(&crop));
        let proxy = if input_dimensions.2 && proxy_min.is_some() {
            let image = crate::decode::raw_processing::develop_raw_image(
                &mmap, true, 0.0, 0.0, true, None, false, None,
            )
            .unwrap()
            .image;
            assert!(image.to_rgb32f().as_raw().iter().all(|v| v.is_finite()));
            let scale = crate::decode::raw_processing::get_fast_demosaic_scale_factor(
                &mmap,
                image.width(),
                image.height(),
            );
            let ratio = image.width().max(image.height()) as f32
                / input_dimensions.0.max(input_dimensions.1) as f32;
            assert!((scale - if ratio > 0.97 { 1.0 } else { ratio }).abs() < 1e-5);
            Some((image.width(), image.height()))
        } else {
            None
        };
        println!(
            "THUMBNAIL_QA {}",
            serde_json::json!({"input": input_dimensions, "preview": dimensions, "preview_seconds": seconds, "physical_read_bytes": io_read_bytes().zip(io_before).map(|(a,b)| a.saturating_sub(b)), "proxy_min_dim": proxy_min, "crop_fraction": fraction, "proxy": proxy})
        );
    }

    /// Paste makes a thumbnail, undo another one: whichever is ready last must show the edits the
    /// photo has then.
    #[test]
    fn a_thumbnail_is_made_again_when_its_edits_changed_meanwhile() {
        let dir = tempfile::tempdir().unwrap();
        let photo = dir.path().join("a.jpg");
        fs::write(&photo, b"photo").unwrap();
        let sidecar = crate::metadata::sidecar::get_primary_sidecar_path(&photo);
        let write = |exposure: f32| {
            let metadata = serde_json::json!({
                "version": 1, "rating": 0, "adjustments": { "exposure": exposure },
            });
            fs::write(&sidecar, metadata.to_string()).unwrap();
        };
        let path = photo.to_str().unwrap();
        let shown = || thumbnail_adjustment_bytes(path);
        write(2.0);
        let pasted = shown();
        let mut runs = 0;
        let made_for = with_current_edits(path, || {
            let edits = shown();
            runs += 1;
            if runs == 1 {
                write(0.5);
            }
            edits
        });
        assert_ne!(made_for, pasted);
        assert_eq!((made_for, runs), (shown(), 2));

        // Edited again and again: it ends, and the edit that comes last makes its own.
        let mut runs = 0;
        with_current_edits(path, || {
            runs += 1;
            write(runs as f32);
        });
        assert_eq!(runs, 3);
    }

    #[test]
    fn embedded_preview_keeps_defaults_and_rejects_user_edits() {
        let settings = AppSettings::default();
        for value in [
            serde_json::Value::Null,
            serde_json::json!({}),
            serde_json::json!({"exposure": 0.0}),
        ] {
            assert!(can_use_embedded_preview(
                &value,
                &settings,
                || None,
                Path::new("photo.ARW")
            ));
        }
        for value in [
            serde_json::json!({"exposure": 0.5}),
            serde_json::json!({"lensBlurEnabled": true}),
            serde_json::json!({"aiPatches": [{}]}),
            serde_json::json!({"masks": [{}]}),
            serde_json::json!({"orientationSteps": 1}),
            serde_json::json!({"rotation": 0.5}),
            serde_json::json!({"crop": {}}),
            serde_json::json!(7),
        ] {
            assert!(
                !can_use_embedded_preview(&value, &settings, || None, Path::new("photo.ARW")),
                "{value}"
            );
        }
    }

    #[test]
    fn a_small_real_crop_is_not_discarded_as_a_full_size_crop() {
        let full = Crop {
            x: 0.0,
            y: 0.0,
            width: 7008.0,
            height: 4672.0,
        };
        assert!(full_size_crop(&full, 7008, 4672));
        assert!(full_size_crop(&full, 4672, 7008));
        assert!(full_size_crop(
            &Crop {
                width: 7007.5,
                ..full
            },
            7008,
            4672
        ));
        for crop in [
            Crop {
                width: 7006.0,
                ..full
            },
            Crop { x: 1.0, ..full },
            Crop {
                height: 4640.0,
                ..full
            },
            Crop {
                width: f64::NAN,
                ..full
            },
            Crop {
                width: -7008.0,
                ..full
            },
        ] {
            assert!(!full_size_crop(&crop, 7008, 4672));
        }
    }
}

#[cfg(test)]
mod rename_cache_tests {
    use super::*;
    use crate::library::batch_rename::PathChange;
    use crate::library::thumbnails::get_cache_key_hash;

    #[test]
    fn invalidating_renamed_thumbnails_removes_cached_keys_idempotently() {
        let settings = AppSettings::default();
        let dir = tempfile::tempdir().unwrap();
        let photos = dir.path().join("photos");
        let cache = dir.path().join("thumbs");
        fs::create_dir_all(&photos).unwrap();
        fs::create_dir_all(&cache).unwrap();
        let old = photos.join("IMG_1.jpg");
        fs::write(&old, "jpg").unwrap();
        fs::write(
            photos.join("IMG_1.jpg.abc123.rrdata"),
            r#"{"version":1,"rating":0,"adjustments":{"exposure":1.0}}"#,
        )
        .unwrap();
        let old_paths = [
            old.to_string_lossy().into_owned(),
            format!("{}?vc=abc123", old.to_string_lossy()),
        ];
        for path in &old_paths {
            let hash = get_cache_key_hash(path, &settings).unwrap();
            fs::write(cache.join(format!("{}_small.jpg", hash)), path).unwrap();
            fs::write(cache.join(format!("{}_medium.jpg", hash)), path).unwrap();
        }

        let new = photos.join("trip_1.jpg");
        fs::rename(&old, &new).unwrap();
        fs::rename(
            photos.join("IMG_1.jpg.abc123.rrdata"),
            photos.join("trip_1.jpg.abc123.rrdata"),
        )
        .unwrap();
        let new_paths = [
            new.to_string_lossy().into_owned(),
            format!("{}?vc=abc123", new.to_string_lossy()),
        ];
        let changes: Vec<PathChange> = old_paths
            .iter()
            .zip(&new_paths)
            .map(|(from, to)| PathChange {
                from: from.clone(),
                to: to.clone(),
            })
            .collect();
        invalidate_renamed_thumbnails(&cache, &changes, &settings);
        invalidate_renamed_thumbnails(&cache, &changes, &settings);
        assert_eq!(fs::read_dir(&cache).unwrap().count(), 0);
    }
}

// Items moved out of the upstream file (shrink B2b, #512).
use crate::app::state::ThumbnailSource;
use std::sync::Arc;

/// Settings that change a thumbnail's size or the decode it comes from. Only values that differ from the
/// defaults are named, so the key (and every thumbnail already cached) stays as it is until one is changed.
pub(super) fn thumbnail_setting_overrides(settings: &AppSettings) -> String {
    static DEFAULTS: std::sync::LazyLock<AppSettings> =
        std::sync::LazyLock::new(AppSettings::default);
    let defaults = &*DEFAULTS;
    let mut overrides = String::new();
    macro_rules! differs {
        ($field:ident) => {
            // A setting that was never written (`None`) behaves as the default, so it must not change the key.
            if settings.$field.or(defaults.$field) != defaults.$field {
                overrides.push_str(&format!("{}:{:?};", stringify!($field), settings.$field));
            }
        };
    }
    differs!(small_thumbnail_resolution);
    differs!(medium_thumbnail_resolution);
    differs!(raw_highlight_compression);
    differs!(raw_preprocessing_color_nr);
    differs!(capture_sharpening);
    differs!(apply_preprocessing_to_non_raws);
    differs!(use_apple_raw9);
    differs!(remove_hot_pixels);
    overrides
}
/// Keeps `base` for the next thumbnail of the same photo, within the entry and byte bounds. An entry that
/// is larger than the byte bound on its own is not kept (the caller still holds its own `Arc`).
pub(super) fn remember_thumbnail_source(
    cache: &mut std::collections::HashMap<String, Arc<ThumbnailSource>>,
    path: &str,
    base: &Arc<ThumbnailSource>,
    max_entries: usize,
    max_bytes: usize,
) {
    cache.remove(path);
    let bytes = |entry: &ThumbnailSource| entry.image.as_bytes().len();
    if bytes(base) > max_bytes {
        return;
    }
    let mut total: usize = cache.values().map(|entry| bytes(entry)).sum();
    while !cache.is_empty() && (cache.len() >= max_entries || total + bytes(base) > max_bytes) {
        let key = cache.keys().next().cloned().unwrap();
        total -= cache.remove(&key).map_or(0, |entry| bytes(&entry));
    }
    cache.insert(path.to_string(), Arc::clone(base));
}
/// Run one file's thumbnail work so that a panic in it (a decoder or an allocation failing on a hostile file)
/// fails only that file. Without this the worker thread ends, the path stays in `processing_now` and the pool
/// is one worker short for the rest of the session.
pub(super) fn run_isolated<T>(path: &str, work: impl FnOnce() -> T) -> Option<T> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)) {
        Ok(value) => Some(value),
        Err(_) => {
            log::error!("Thumbnail generation panicked for '{path}'; skipping this file");
            None
        }
    }
}
#[derive(Debug, PartialEq, Eq)]
pub(super) enum ThumbnailVerdict {
    Emit,
    Requeue,
}
/// A worker's result is only current if the sidecar and source still hash the way they did when the work
/// began. If an edit landed meanwhile the newer render may already be on screen, so the old one is dropped
/// and the photo goes round again (once: a second stale result is kept rather than looping).
pub(super) fn thumbnail_result_verdict(
    hash_before: Option<&str>,
    hash_after: Option<&str>,
    already_retried: bool,
) -> ThumbnailVerdict {
    if already_retried || hash_before == hash_after {
        ThumbnailVerdict::Emit
    } else {
        ThumbnailVerdict::Requeue
    }
}
