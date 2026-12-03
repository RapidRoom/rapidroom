//! RapidRoom-only thumbnail helpers: cache-hash inputs, the embedded raw
//! preview path with the culling size floor, AI-patch detection, the rename
//! cache migration, cache usage reporting, raw-header prefetching, and the
//! single-thumbnail generation entry points.
//!
//! Extracted from `library/thumbnails.rs` (glue plan #512, item 9); upstream's
//! module keeps the orchestration and calls these at the decision points.
//! Thumbnail bytes are unchanged.
use crate::app::settings::{AppSettings, load_settings};
use crate::decode::formats::{is_raw_file, is_video_project_file, may_have_alpha};
use crate::decode::image_loader;
use crate::library::file_ops::is_cloud_placeholder;
use crate::library::listing::enqueue_metadata;
use crate::library::sidecars::parse_virtual_path;
use crate::library::thumbnails::{
    CHECKERBOARD_KEY, encode_thumbnail, generate_project_thumbnail,
    generate_thumbnail_data_with_metadata, metadata_adjustments_bytes, regenerate_thumbnails,
    resolve_unedited_metadata, thumbnail_render_key,
};
use crate::metadata::sidecar::{ImageMetadata, is_image_edited};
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
    let mut temp = tempfile::NamedTempFile::new_in(directory)?;
    temp.write_all(data)?;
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

#[cfg(test)]
mod thumbnail_disk_cache_tests {
    use super::*;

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
    let render_key =
        crate::library::thumbnails::thumbnail_render_key(settings, is_raw_file(&source_path));
    let img_mod_time = thumbnail_mtime(&source_path)?;
    Some(thumbnail_cache_hash(
        path_str,
        img_mod_time,
        adjustments_bytes,
        &render_key,
    ))
}

fn thumbnail_mtime(source_path: &Path) -> Option<u64> {
    Some(
        fs::metadata(source_path)
            .ok()?
            .modified()
            .ok()?
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_secs(),
    )
}

fn thumbnail_cache_hash(
    path_str: &str,
    img_mod_time: u64,
    adjustments_bytes: &[u8],
    render_key: &str,
) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(path_str.as_bytes());
    hasher.update(&img_mod_time.to_le_bytes());
    hasher.update(adjustments_bytes);
    hasher.update(render_key.as_bytes());
    if may_have_alpha(parse_virtual_path(path_str).0) {
        hasher.update(CHECKERBOARD_KEY);
    }
    hasher.finalize().to_hex().to_string()
}

pub(crate) fn thumbnail_adjustment_bytes(path_str: &str) -> Vec<u8> {
    let (_, sidecar_path) = parse_virtual_path(path_str);
    let mut metadata = fs::read_to_string(&sidecar_path)
        .ok()
        .and_then(|content| crate::metadata::sidecar::parse_sidecar(&content));
    let mut adjustments_bytes = metadata_adjustments_bytes(&metadata);
    if resolve_unedited_metadata(&mut metadata, path_str) {
        adjustments_bytes = metadata_adjustments_bytes(&metadata);
    }
    adjustments_bytes
}

/// Invalidate keys affected by a rename, including virtual copies and swaps.
pub(crate) fn invalidate_renamed_thumbnails(
    thumb_cache_dir: &Path,
    images: &[crate::library::batch_rename::PathChange],
    settings: &AppSettings,
) {
    for change in images {
        let (source_path, _) = parse_virtual_path(&change.to);
        let Some(mtime) = thumbnail_mtime(&source_path) else {
            continue;
        };
        let adjustments = thumbnail_adjustment_bytes(&change.to);
        let render_key = thumbnail_render_key(settings, is_raw_file(&source_path));
        for path in [&change.from, &change.to] {
            let hash = thumbnail_cache_hash(path, mtime, &adjustments, &render_key);
            for size in ["small", "medium"] {
                let _ = fs::remove_file(thumb_cache_dir.join(format!("{hash}_{size}.jpg")));
            }
        }
    }
}

fn can_use_embedded_preview(
    adjustments: &serde_json::Value,
    settings: &AppSettings,
    file_bytes: &[u8],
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
    let Some((w, h, _)) = crate::decode::raw_processing::get_raw_dimensions(file_bytes) else {
        return false;
    };
    full_size_crop(&crop, w, h)
}

pub(crate) fn thumbnail_embedded_preview(
    adjustments: &serde_json::Value,
    settings: &AppSettings,
    file_bytes: &[u8],
    path: &str,
) -> Option<DynamicImage> {
    if settings.always_decode_raw_thumbnails.unwrap_or(false)
        || !can_use_embedded_preview(adjustments, settings, file_bytes, Path::new(path))
    {
        return None;
    }
    let resolution = settings.medium_thumbnail_resolution.unwrap_or(1280);
    let preview = image_loader::safe_embedded_preview(file_bytes, path, Some(resolution))?;
    (preview.width().max(preview.height()) >= (resolution as f32 * 0.95) as u32).then_some(preview)
}

fn full_size_crop(crop: &Crop, width: u32, height: u32) -> bool {
    let near = |a: f64, b: u32| a.is_finite() && a > 0.0 && (a - b as f64).abs() <= 1.0;
    crop.x.abs() <= 0.1
        && crop.y.abs() <= 0.1
        && ((near(crop.width, width) && near(crop.height, height))
            || (near(crop.width, height) && near(crop.height, width)))
}

pub(crate) fn has_ai_patches(adjustments: &serde_json::Value) -> bool {
    adjustments["aiPatches"]
        .as_array()
        .is_some_and(|patches| !patches.is_empty())
}

/// Saved repair offsets and bitmaps are in native pixels: composite before the
/// thumbnail resize, without fast RAW shrinking (mainline rawler has no
/// LinearRaw proxy, so this is a full decode).
pub(crate) fn composite_repair_patches(
    file_slice: &[u8],
    source_path_str: &str,
    adjustments: &serde_json::Value,
    settings: &AppSettings,
) -> Result<(DynamicImage, f32)> {
    let base = image_loader::load_base_image_from_bytes(
        file_slice,
        source_path_str,
        !has_ai_patches(adjustments),
        settings,
        None,
    )?;
    let prepared = image_loader::prepare_base_image(&base, source_path_str, adjustments)?;
    let upscale = crate::ai::upscale::scale_between(&base, &prepared);
    let img = prepared.into_owned();
    Ok((img, upscale))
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

pub fn generate_single_thumbnail_and_cache(
    path_str: &str,
    thumb_cache_dir: &Path,
    gpu_context: Option<&GpuContext>,
    preloaded_image: Option<&DynamicImage>,
    force_regenerate: bool,
    app_handle: &AppHandle,
    settings: &AppSettings,
) -> Option<(String, String, u8, bool)> {
    generate_single_thumbnail_and_cache_with(
        path_str,
        thumb_cache_dir,
        gpu_context,
        preloaded_image,
        force_regenerate,
        app_handle,
        settings,
        |_| {},
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn generate_single_thumbnail_and_cache_with(
    path_str: &str,
    thumb_cache_dir: &Path,
    gpu_context: Option<&GpuContext>,
    preloaded_image: Option<&DynamicImage>,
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
    let sidecar_is_placeholder = is_cloud_placeholder(&sidecar_path);

    let mut metadata: Option<ImageMetadata> = None;
    let (rating, is_edited, mut adjustments_bytes) = if sidecar_is_placeholder {
        enqueue_metadata(
            app_handle,
            path_str.to_string(),
            source_path.clone(),
            sidecar_path.clone(),
        );
        (0, false, Vec::new())
    } else if let Some(meta) = fs::read_to_string(&sidecar_path)
        .ok()
        .and_then(|content| crate::metadata::sidecar::parse_sidecar(&content))
    {
        let is_raw = crate::decode::formats::is_raw_file(path_str);
        let tm = resolve_tonemapper_override(settings, is_raw);
        let info = (
            crate::metadata::exif_processing::resolve_rating(&source_path, &meta),
            is_image_edited(&meta.adjustments, &source_path, is_raw, tm),
            serde_json::to_vec(&meta.adjustments).unwrap_or_default(),
        );
        metadata = Some(meta);
        info
    } else {
        (
            crate::metadata::exif_processing::resolve_rating(
                &source_path,
                &ImageMetadata::default(),
            ),
            false,
            Vec::new(),
        )
    };

    if !sidecar_is_placeholder && resolve_unedited_metadata(&mut metadata, path_str) {
        adjustments_bytes = metadata_adjustments_bytes(&metadata);
    }

    if let Some(remote) =
        crate::integrations::immich::placeholder_thumbnail(app_handle, path_str, thumb_cache_dir)
    {
        return remote.map(|(small, medium)| (small, medium, rating, is_edited));
    }

    let cache_hash = compute_thumbnail_cache_hash(path_str, &adjustments_bytes, settings)?;

    let small_path = thumb_cache_dir.join(format!("{}_small.jpg", cache_hash));
    let medium_path = thumb_cache_dir.join(format!("{}_medium.jpg", cache_hash));

    if !force_regenerate && cached_thumbnail(&small_path) && cached_thumbnail(&medium_path) {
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

    let current_settings = load_settings(app_handle.clone()).unwrap_or_default();
    let thumb_result = generate_thumbnail_data_with_metadata(
        path_str,
        gpu_context,
        preloaded_image,
        app_handle,
        metadata.as_ref(),
        &current_settings,
        before_decode,
    );

    if let Ok(thumb_image) = thumb_result
        && let (Ok(small_data), Ok(medium_data)) = (
            encode_thumbnail(&thumb_image, target_width_small),
            encode_thumbnail(&thumb_image, target_width_medium),
        )
    {
        write_thumbnail_pair(&small_path, &small_data, &medium_path, &medium_data).ok()?;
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
            let image =
                crate::decode::raw_processing::develop_raw_image(&mmap, true, 0.0, 0.0, true, None)
                    .unwrap()
                    .0;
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
                b"",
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
                !can_use_embedded_preview(&value, &settings, b"", Path::new("photo.ARW")),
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
