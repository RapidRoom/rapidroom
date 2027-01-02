use super::*;
use crate::decode::image_loader::load_base_image_from_bytes;

/// A photo that is opened again after three others comes from the half-precision cache. What is
/// saved from it must be the same as if it had just been opened (#1220).
#[test]
fn a_file_is_made_from_the_full_decode_also_when_the_photo_is_opened_again() {
    let dir = tempfile::tempdir().unwrap();
    let photo = dir.path().join("photo.exr");
    DynamicImage::ImageRgb32F(image::ImageBuffer::from_fn(64, 48, |x, y| {
        image::Rgb([0, 1, 2].map(|c| (x * 97 + y * 13 + c * 7) as f32 / 9973.0))
    }))
    .save(&photo)
    .unwrap();
    let path = photo.to_string_lossy().into_owned();
    let settings = AppSettings::default();
    let fingerprint = DecodeFingerprint::for_file(&photo, &settings).unwrap();
    let decoded = Arc::new(
        load_base_image_from_bytes(
            &std::fs::read(&photo).unwrap(),
            &path,
            false,
            &settings,
            None,
        )
        .unwrap(),
    );

    let (cache, flights) = (
        Mutex::new(DecodedImageCache::new(5)),
        DecodeFlights::default(),
    );
    let shown = {
        let mut cache = cache.lock().unwrap();
        // Only a picture that nothing else holds is made smaller.
        cache.insert(
            path.clone(),
            fingerprint.clone(),
            Arc::new(DynamicImage::clone(&decoded)),
            HashMap::new(),
        );
        cache.compact_except("another photo");
        for other in ["a", "b", "c"] {
            cache.insert(
                other.into(),
                fingerprint.clone(),
                decoded.clone(),
                HashMap::new(),
            );
            cache.compact_except(other);
        }
        cache.get(&path, &fingerprint).unwrap()
    };
    let (image, _, is_exact) = shown;
    assert!(
        !is_exact && *image != *decoded,
        "the cache rounds the photo"
    );

    let loaded = LoadedImage {
        generation: 1,
        path: path.clone(),
        image,
        is_exact,
        is_raw: false,
        as_shot: crate::decode::as_shot::AsShot::reference(),
        source_epoch: 0,
        has_gain_map: false,
        source_time: None,
        footage: false,
        lens_source: None,
        lateral_ca: None,
        file: None,
    };
    let for_file = exact_for_file(&cache, &flights, loaded, &settings).unwrap();
    assert!(for_file.is_exact);
    assert!(
        *for_file.image == *decoded,
        "the file differs from the first export"
    );
    // The editor's picture is not decoded again.
    let again = exact_for_file(&cache, &flights, for_file.clone(), &settings).unwrap();
    assert!(Arc::ptr_eq(&again.image, &for_file.image));
}

/// Opening the next photo ends the editor's decode. An export that waited for it makes its own.
#[test]
fn a_file_gets_its_picture_also_when_the_editor_gives_up_the_decode() {
    use crate::render::cache_utils::FlightRole;
    let dir = tempfile::tempdir().unwrap();
    let photo = dir.path().join("photo.png");
    DynamicImage::new_rgb16(64, 48).save(&photo).unwrap();
    let path = photo.to_string_lossy().into_owned();
    let (cache, flights) = (
        Mutex::new(DecodedImageCache::new(5)),
        DecodeFlights::default(),
    );
    let loaded = LoadedImage {
        generation: 1,
        path: path.clone(),
        image: Arc::new(DynamicImage::new_rgb32f(1, 1)),
        is_exact: false,
        is_raw: false,
        as_shot: crate::decode::as_shot::AsShot::reference(),
        source_epoch: 0,
        has_gain_map: false,
        source_time: None,
        footage: false,
        lens_source: None,
        lateral_ca: None,
        file: None,
    };
    let FlightRole::Leader(editor) = flights.begin(&path) else {
        panic!("nothing else decodes this photo");
    };
    let for_file = std::thread::scope(|scope| {
        let export = scope
            .spawn(|| exact_for_file(&cache, &flights, loaded, &AppSettings::default()).unwrap());
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(
            !export.is_finished(),
            "the export shares the editor's decode"
        );
        drop(editor);
        export.join().unwrap()
    });
    assert!(for_file.is_exact);
    assert_eq!(for_file.image.dimensions(), (64, 48));
}

// #1431: the Editor went on with the picture of the old file.
#[test]
fn an_open_photo_whose_file_was_replaced_is_outdated() {
    let dir = tempfile::tempdir().unwrap();
    let photo = dir.path().join("photo.jpg");
    std::fs::write(&photo, b"old").unwrap();
    let mut open = LoadedImage {
        generation: 1,
        path: format!("{}?vc=a1b2c3", photo.display()),
        image: Arc::new(DynamicImage::new_rgb8(1, 1)),
        is_exact: true,
        is_raw: false,
        as_shot: crate::decode::as_shot::AsShot::reference(),
        source_epoch: 0,
        has_gain_map: false,
        source_time: None,
        footage: false,
        lens_source: None,
        lateral_ca: None,
        file: crate::render::cache_utils::ThumbnailSourceFingerprint::read(&photo),
    };
    assert!(!open.is_outdated());
    std::fs::write(&photo, b"replaced").unwrap();
    assert!(open.is_outdated());
    // Its drive is away: the picture stays.
    std::fs::remove_file(&photo).unwrap();
    assert!(!open.is_outdated());
    std::fs::write(&photo, b"replaced").unwrap();
    open.file = None;
    assert!(!open.is_outdated());
}
