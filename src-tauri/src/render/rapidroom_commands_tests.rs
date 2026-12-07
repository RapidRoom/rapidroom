
use super::*;
use crate::render::cache_utils::DecodeFingerprint;
use std::collections::HashMap;

#[test]
fn culling_preview_decode_reuses_cache_without_storing_new_entries() {
    let dir = tempfile::tempdir().unwrap();
    let first_path = dir.path().join("first.png");
    let second_path = dir.path().join("second.png");
    image::RgbImage::from_pixel(4, 3, image::Rgb([12, 34, 56]))
        .save(&first_path)
        .unwrap();
    image::RgbImage::from_pixel(5, 4, image::Rgb([90, 120, 150]))
        .save(&second_path)
        .unwrap();

    let settings = AppSettings::default();
    let first_fp = DecodeFingerprint::for_file(&first_path, &settings).unwrap();
    let second_fp = DecodeFingerprint::for_file(&second_path, &settings).unwrap();
    let first_str = first_path.to_string_lossy().to_string();
    let second_str = second_path.to_string_lossy().to_string();

    let cache = Mutex::new(DecodedImageCache::new(5));
    let flights = DecodeFlights::default();

    // A culling preview miss decodes the file without inserting it into the editor cache.
    let decoded = decode_reusable_pristine(&cache, &flights, &first_path, &settings, None).unwrap();
    assert_eq!(decoded.dimensions(), (4, 3));
    assert!(
        !cache.lock().unwrap().contains(&first_str, &first_fp),
        "culling preview decode must not populate the editor decoded-image cache"
    );

    // When the editor already cached a photo at full precision, culling reuses that exact Arc
    // without changing cache order or inserting another photo's decode.
    let cached_arc = Arc::new(DynamicImage::ImageRgb32F(image::Rgb32FImage::from_pixel(
        4,
        3,
        image::Rgb([0.2, 0.3, 0.4]),
    )));
    cache.lock().unwrap().insert(
        first_str.clone(),
        first_fp.clone(),
        Arc::clone(&cached_arc),
        HashMap::new(),
    );
    let reused = decode_reusable_pristine(&cache, &flights, &first_path, &settings, None).unwrap();
    assert!(Arc::ptr_eq(&reused, &cached_arc));
    drop(reused);

    let second_decoded =
        decode_reusable_pristine(&cache, &flights, &second_path, &settings, None).unwrap();
    assert_eq!(second_decoded.dimensions(), (5, 4));
    assert!(!cache.lock().unwrap().contains(&second_str, &second_fp));
    assert!(cache.lock().unwrap().contains(&first_str, &first_fp));

    // The selected decode is available to the editor until the selection changes.
    cache
        .lock()
        .unwrap()
        .set_culling_retain_path(Some(second_str.clone()));
    let retained_decoded =
        decode_reusable_pristine(&cache, &flights, &second_path, &settings, None).unwrap();
    assert_eq!(retained_decoded.dimensions(), (5, 4));
    assert!(cache.lock().unwrap().contains(&second_str, &second_fp));

    cache
        .lock()
        .unwrap()
        .set_culling_retain_path(Some("/other/photo.ARW".into()));
    assert!(!cache.lock().unwrap().contains(&second_str, &second_fp));
    // Editor-owned first_path remains untouched.
    assert!(cache.lock().unwrap().contains(&first_str, &first_fp));
}
