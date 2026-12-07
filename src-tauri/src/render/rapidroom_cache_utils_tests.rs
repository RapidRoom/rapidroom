
use super::*;
use base64::{Engine as _, engine::general_purpose};
use serde_json::{Value, json};

const RED_PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAAD0lEQVR4AQEEAPv/AP8AAAMBAQCNHeWCAAAAAElFTkSuQmCC";
const BLUE_PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAAD0lEQVR4AQEEAPv/AAAA/wEDAQB8wnTbAAAAAElFTkSuQmCC";

fn equal_length_pngs() -> (&'static str, &'static str) {
    assert_eq!(RED_PNG.len(), BLUE_PNG.len());
    for (encoded, expected) in [(RED_PNG, [255, 0, 0]), (BLUE_PNG, [0, 0, 255])] {
        let bytes = general_purpose::STANDARD.decode(encoded).unwrap();
        let image = image::load_from_memory(&bytes).unwrap().to_rgb8();
        assert_eq!(image.dimensions(), (1, 1));
        assert_eq!(image.get_pixel(0, 0).0, expected);
    }
    (RED_PNG, BLUE_PNG)
}

#[test]
fn replacing_thumbnail_source_invalidates_the_virtual_copy_decode() {
    use std::fs::{FileTimes, OpenOptions};
    use std::time::{Duration, UNIX_EPOCH};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("edited.png");
    let virtual_path = format!("{}?vc=abc123", path.display());
    let adjustments = json!({"exposure": 1.0});
    let (red, blue) = equal_length_pngs();
    let write_at = |bytes: &[u8], seconds| {
        std::fs::write(&path, bytes).unwrap();
        OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_times(FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_secs(seconds)))
            .unwrap();
    };
    let red = general_purpose::STANDARD.decode(red).unwrap();
    let mut blue = general_purpose::STANDARD.decode(blue).unwrap();
    write_at(&red, 1_700_000_000);
    let hash = || {
        calculate_thumbnail_source_hash(
            &virtual_path,
            &adjustments,
            ThumbnailSourceFingerprint::read(&path),
        )
    };
    let original = hash();

    write_at(&blue, 1_700_000_010);
    let changed = hash();
    assert_ne!(original, changed);

    blue.push(0);
    write_at(&blue, 1_700_000_010);
    assert_ne!(changed, hash());
}

/// Patches are live GPU ops: the live retouch key is what must change, while the base and
/// geometry stages below the retouch stay valid.
fn assert_patch_stages_invalidated(before: &Value, after: &Value) {
    use crate::masks::generation::MaskSpace;
    use crate::retouch::live::{LiveSpace, live_key, patches_of};
    let key = |adj: &Value| {
        let space = LiveSpace::mask(MaskSpace {
            size: (64, 64),
            scale: 1.0,
            crop_offset: (0.0, 0.0),
        });
        live_key(patches_of(adj), &space)
    };
    assert_ne!(key(before), key(after), "stale live retouch");
    assert_eq!(calculate_base_hash(before), calculate_base_hash(after));
}

#[test]
fn equal_length_effect_maps_invalidate_transformed_and_downstream_caches() {
    let (red, blue) = equal_length_pngs();
    for (enabled, map) in [
        ("lensBlurEnabled", "lensBlurDepthMap"),
        ("fogEnabled", "fogDepthMap"),
        ("relightEnabled", "relightNormalMap"),
    ] {
        let mut before = json!({});
        before[enabled] = json!(true);
        before[map] = json!(format!("data:image/png;base64,{red}"));
        let mut after = before.clone();
        after[map] = json!(format!("data:image/png;base64,{blue}"));
        assert_eq!(before.to_string().len(), after.to_string().len());

        for hash in [
            calculate_effects_hash as fn(&Value) -> u64,
            calculate_transform_hash,
            |adj| {
                crate::render::source::RenderSource::edited(&DynamicImage::default(), 0, "", adj)
                    .key()
            },
        ] {
            assert_ne!(hash(&before), hash(&after), "stale {map} cache");
        }
        assert_eq!(calculate_base_hash(&before), calculate_base_hash(&after));
        assert_eq!(
            calculate_geometry_hash(&before),
            calculate_geometry_hash(&after)
        );
    }
}

#[test]
fn regenerated_same_id_equal_length_patch_invalidates_every_dependent_stage() {
    let (red, blue) = equal_length_pngs();
    for field in ["color", "mask"] {
        let mut before = json!({"aiPatches": [{
            "id": "same-patch", "visible": true,
            "patchData": {"color": red, "mask": red},
        }]});
        let mut after = before.clone();
        after["aiPatches"][0]["patchData"][field] = json!(blue);
        assert_eq!(before.to_string().len(), after.to_string().len());
        assert_patch_stages_invalidated(&before, &after);

        // Another spatial edit invalidates the outer cache, but must also
        // rebuild the patched and warped images from the replacement data.
        before["rotation"] = json!(15);
        after["rotation"] = json!(15);
        assert_patch_stages_invalidated(&before, &after);
    }
}

#[test]
fn long_equal_length_patch_payloads_differing_off_sample_invalidate_live_retouch() {
    // Long payloads used to be hashed by length plus every (len / 256)-th byte.
    let long = "A".repeat(256 * 64);
    let mut changed = long.clone().into_bytes();
    changed[1] = b'B';
    let changed = String::from_utf8(changed).unwrap();
    for field in ["color", "mask"] {
        let before = json!({"aiPatches": [{
            "id": "same-patch", "visible": true,
            "patchData": {"color": long, "mask": long},
        }]});
        let mut after = before.clone();
        after["aiPatches"][0]["patchData"][field] = json!(changed);
        assert_patch_stages_invalidated(&before, &after);
    }
}

#[test]
fn patch_placement_and_encoding_changes_invalidate_dependent_stages() {
    let before = json!({"aiPatches": [{
        "id": "same-patch", "patchData": {
            "color": RED_PNG, "mask": RED_PNG,
            "offsetX": 0, "offsetY": 0, "width": 1, "height": 1,
            "isSrgbEncoded": false,
        },
    }]});
    for field in ["offsetX", "offsetY", "width", "height", "isSrgbEncoded"] {
        let mut after = before.clone();
        after["aiPatches"][0]["patchData"][field] = if field == "isSrgbEncoded" {
            json!(true)
        } else {
            json!(2)
        };
        assert_patch_stages_invalidated(&before, &after);
    }
}

#[test]
fn disabled_or_hidden_effect_maps_do_not_invalidate_spatial_caches() {
    for (enabled, map) in [
        ("lensBlurEnabled", "lensBlurDepthMap"),
        ("fogEnabled", "fogDepthMap"),
        ("relightEnabled", "relightNormalMap"),
    ] {
        for hidden in [false, true] {
            let mut before = json!({"sectionVisibility": {"effects": !hidden}});
            before[enabled] = json!(hidden);
            before[map] = json!(RED_PNG);
            let mut after = before.clone();
            after[map] = json!(BLUE_PNG);
            assert_eq!(
                calculate_effects_hash(&before),
                calculate_effects_hash(&after)
            );
            assert_eq!(
                calculate_transform_hash(&before),
                calculate_transform_hash(&after)
            );
            assert_eq!(
                calculate_thumbnail_source_hash("", &before, None),
                calculate_thumbnail_source_hash("", &after, None)
            );
        }
    }
}
use image::DynamicImage;
use std::{collections::HashMap, sync::Arc};

#[test]
fn virtual_copies_have_distinct_renderer_cache_identity() {
    let transform_hash = 42;
    let first_copy =
        calculate_image_cache_hash("/synthetic/image.jpg?vc=123abc", transform_hash, 0);
    let second_copy =
        calculate_image_cache_hash("/synthetic/image.jpg?vc=abcdef", transform_hash, 0);

    assert_ne!(first_copy, second_copy);
}

fn solid(value: f32) -> Arc<DynamicImage> {
    Arc::new(DynamicImage::ImageRgb32F(image::Rgb32FImage::from_pixel(
        4,
        4,
        image::Rgb([value, value, value]),
    )))
}

fn fingerprint() -> DecodeFingerprint {
    DecodeFingerprint {
        len: 1,
        modified: None,
        settings_hash: 0,
    }
}

/// Fit-preview bytes from the CPU steps that sit on the editor path and
/// turn an f16 rounding error into a different 8-bit value.
fn editor_preview_bytes(image: &DynamicImage) -> Vec<u8> {
    let mut scaled = crate::render::image_processing::downscale_f32_image(image, 2, 2);
    crate::render::image_processing::apply_cpu_default_raw_processing(&mut scaled);
    let srgb = crate::render::image_processing::apply_linear_to_srgb(scaled);
    srgb.into_rgb8().into_raw()
}

#[test]
fn return_preview_matches_the_first_visit_and_a_half_hit_does_not() {
    let value = f32::from_bits(0x3ba9_9000);
    let original = solid(value);
    let first_visit = editor_preview_bytes(&original);
    let fp = fingerprint();
    let mut cache = DecodedImageCache::new(5);

    let open = |cache: &mut DecodedImageCache, path: &str, image: Arc<DynamicImage>| {
        cache.compact_except(path);
        cache.insert(path.to_string(), fp.clone(), image, HashMap::new());
    };

    open(&mut cache, "A", Arc::clone(&original));
    open(&mut cache, "B", solid(0.2));
    open(&mut cache, "C", solid(0.4));
    cache.compact_except("A");
    let (returned, _, exact) = cache.get("A", &fp).unwrap();
    assert!(exact);
    assert!(Arc::ptr_eq(&returned, &original));
    assert_eq!(editor_preview_bytes(&returned), first_visit);
    drop(returned);

    // Opening D keeps three full images (C, A, and D), not four.
    // The kept Arc would block compaction. A real visit drops it on the way out.
    drop(original);
    open(&mut cache, "D", solid(0.6));
    let (still_open, _, exact) = cache.get("A", &fp).unwrap();
    assert!(exact);
    assert_eq!(editor_preview_bytes(&still_open), first_visit);
    drop(still_open);
    let (oldest, _, exact) = cache.get("B", &fp).unwrap();
    assert!(!exact, "the photo before the window of three is f16");
    drop(oldest);

    // E then F push A out of the window. G is not required.
    open(&mut cache, "E", solid(0.8));
    open(&mut cache, "F", solid(0.15));
    cache.compact_except("A");
    assert!(cache.get_exact("A", &fp).is_none());
    let (provisional, _, exact) = cache.get("A", &fp).unwrap();
    assert!(!exact);
    assert_ne!(
        editor_preview_bytes(&provisional),
        first_visit,
        "f16 expansion must not be treated as the first-visit preview"
    );
    drop(provisional);

    // Reading the half entry must not launder the lossy buffer into a full one.
    assert!(cache.get_exact("A", &fp).is_none());
    let (still_half, _, exact) = cache.get("A", &fp).unwrap();
    assert!(!exact);
    drop(still_half);

    // A finished exact decode is stored by the caller. This insert stands in
    // for that store. It does not run load_image or the background re-decode.
    cache.insert("A".to_string(), fp.clone(), solid(value), HashMap::new());
    let (restored, _, exact) = cache.get("A", &fp).unwrap();
    assert!(exact);
    assert_eq!(editor_preview_bytes(&restored), first_visit);
    assert_ne!(
        calculate_image_cache_hash("A", 1, 0),
        calculate_image_cache_hash("A", 1, 1)
    );
}

#[test]
fn over_budget_halves_the_oldest_full_image_instead_of_dropping_it() {
    let mut cache = DecodedImageCache::new(5);
    let fp = fingerprint();
    // 4×4 RGB f32 is 192 bytes. 300 bytes holds one full image plus one half.
    cache.insert("old".to_string(), fp.clone(), solid(0.2), HashMap::new());
    cache.insert("new".to_string(), fp.clone(), solid(0.4), HashMap::new());
    cache.evict_with_budget(300);
    assert!(cache.get_exact("old", &fp).is_none());
    let (old, _, exact) = cache.get("old", &fp).unwrap();
    assert!(!exact);
    drop(old);
    let (_, _, exact) = cache.get("new", &fp).unwrap();
    assert!(exact);
}

#[test]
fn peek_exact_does_not_make_a_background_hit_the_newest_photo() {
    let mut cache = DecodedImageCache::new(5);
    let fp = fingerprint();
    cache.insert("A".to_string(), fp.clone(), solid(0.2), HashMap::new());
    cache.insert("B".to_string(), fp.clone(), solid(0.4), HashMap::new());
    cache.insert("C".to_string(), fp.clone(), solid(0.6), HashMap::new());
    let (hit, _, exact) = cache.peek_exact("A", &fp).unwrap();
    assert!(exact);
    drop(hit);
    // A is still the oldest. Reserving a slot for a photo that is not
    // cached halves A and leaves C full.
    cache.compact_except("incoming");
    assert!(cache.peek_exact("A", &fp).is_none());
    let (halved, _, exact) = cache.get("A", &fp).unwrap();
    assert!(!exact);
    drop(halved);
    let (_, _, exact) = cache.get("C", &fp).unwrap();
    assert!(exact);
}

#[test]
fn eviction_keeps_a_pinned_open_photo_that_is_not_last() {
    let fp = fingerprint();
    let mut counted = DecodedImageCache::new(2);
    let open = solid(0.2);
    counted.insert(
        "open".to_string(),
        fp.clone(),
        Arc::clone(&open),
        HashMap::new(),
    );
    counted.set_pinned_path(Some("open".to_string()));
    counted.insert("middle".to_string(), fp.clone(), solid(0.4), HashMap::new());
    counted.insert("newest".to_string(), fp.clone(), solid(0.6), HashMap::new());
    // Capacity 2 drops the oldest unpinned entry. The open photo stays
    // even though it is first.
    assert!(counted.peek_exact("middle", &fp).is_none());
    assert!(Arc::ptr_eq(
        &counted.peek_exact("open", &fp).unwrap().0,
        &open
    ));
    assert!(counted.peek_exact("newest", &fp).is_some());

    // Capacity stays above the entry count, so only the byte budget runs.
    // A shared Arc cannot be halved, and the budget then removes that
    // unpinned full image. The pinned photo and the newest entry stay.
    let mut budgeted = DecodedImageCache::new(5);
    let pinned = solid(0.2);
    let removable = solid(0.4);
    budgeted.insert(
        "open".to_string(),
        fp.clone(),
        Arc::clone(&pinned),
        HashMap::new(),
    );
    budgeted.set_pinned_path(Some("open".to_string()));
    budgeted.insert(
        "removable".to_string(),
        fp.clone(),
        Arc::clone(&removable),
        HashMap::new(),
    );
    budgeted.insert("newest".to_string(), fp.clone(), solid(0.6), HashMap::new());
    assert!(budgeted.peek_exact("removable", &fp).is_some());
    budgeted.evict_with_budget(100);
    assert!(budgeted.peek_exact("removable", &fp).is_none());
    assert!(Arc::ptr_eq(
        &budgeted.peek_exact("open", &fp).unwrap().0,
        &pinned
    ));
    let (_, _, exact) = budgeted.peek_exact("newest", &fp).unwrap();
    assert!(exact);
    drop(open);
    drop(pinned);
    drop(removable);
}

#[test]
fn culling_retains_only_selection_and_preserves_editor_entries() {
    let fp = DecodeFingerprint {
        len: 1,
        modified: None,
        settings_hash: 1,
    };
    let image = Arc::new(DynamicImage::new_rgb8(2, 2));
    let mut cache = DecodedImageCache::new(5);
    cache.insert("editor".into(), fp.clone(), image.clone(), HashMap::new());

    let insert_culled = |cache: &mut DecodedImageCache, path: &str| {
        cache.insert_culling_if_retained(path.into(), fp.clone(), image.clone(), HashMap::new())
    };
    cache.set_culling_retain_path(Some("p0".into()));
    assert!(insert_culled(&mut cache, "p0"));
    assert!(!insert_culled(&mut cache, "p1"));
    assert!(cache.peek_exact("p0", &fp).is_some());
    assert!(!cache.contains("p1", &fp));

    cache.set_culling_retain_path(Some("p1".into()));
    assert!(!cache.contains("p0", &fp));
    assert!(!insert_culled(&mut cache, "p0"));
    assert!(insert_culled(&mut cache, "p1"));

    cache.promote("p1");
    cache.set_culling_retain_path(Some("p2".into()));
    assert!(insert_culled(&mut cache, "p2"));
    cache.set_culling_retain_path(None);
    assert!(!cache.contains("p2", &fp));
    assert!(cache.peek_exact("p1", &fp).is_some());
    assert!(cache.contains("editor", &fp));
}
