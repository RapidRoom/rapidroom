use super::*;
use crate::render::geometry::Crop;
use rawler::imgop::{Dim2, Point, Rect};

#[test]
fn camera_crop_uses_default_frame_and_exif_orientation() {
    let base = Rect::new(Point::new(12, 8), Dim2::new(7008, 4672));
    let crop = Rect::new(Point::new(404, 8), Dim2::new(6224, 4672));
    let normal = oriented_camera_crop(crop, base, Orientation::Normal);
    assert_eq!(
        (normal.x, normal.y, normal.width, normal.height),
        (392.0, 0.0, 6224.0, 4672.0)
    );
    let rotated = oriented_camera_crop(crop, base, Orientation::Rotate90);
    assert_eq!(
        (rotated.x, rotated.y, rotated.width, rotated.height),
        (0.0, 392.0, 4672.0, 6224.0)
    );
    // Asymmetric rectangle makes all flips/transposes observable.
    let crop = Rect::new(Point::new(112, 208), Dim2::new(4000, 3000));
    for (orientation, expected) in [
        (Orientation::Normal, (100.0, 200.0, 4000.0, 3000.0)),
        (Orientation::HorizontalFlip, (2908.0, 200.0, 4000.0, 3000.0)),
        (Orientation::Rotate180, (2908.0, 1472.0, 4000.0, 3000.0)),
        (Orientation::VerticalFlip, (100.0, 1472.0, 4000.0, 3000.0)),
        (Orientation::Transpose, (200.0, 100.0, 3000.0, 4000.0)),
        (Orientation::Rotate90, (1472.0, 100.0, 3000.0, 4000.0)),
        (Orientation::Transverse, (1472.0, 2908.0, 3000.0, 4000.0)),
        (Orientation::Rotate270, (200.0, 2908.0, 3000.0, 4000.0)),
    ] {
        let result = oriented_camera_crop(crop, base, orientation);
        assert_eq!((result.x, result.y, result.width, result.height), expected);
    }
}

#[test]
fn explicit_saved_crop_and_full_frame_override_camera_default() {
    let crop = Some(Crop {
        x: 392.0,
        y: 0.0,
        width: 6224.0,
        height: 4672.0,
    });
    for mut saved in [
        serde_json::json!({"crop": null}),
        serde_json::json!({"crop": {"x": 50, "y": 60, "width": 100, "height": 200}}),
    ] {
        let original = saved.clone();
        apply_camera_crop_default(&mut saved, crop);
        assert_eq!(saved, original);
    }
    let mut fresh = serde_json::Value::Null;
    apply_camera_crop_default(&mut fresh, crop);
    assert_eq!(fresh["crop"]["x"], 392.0);
    assert_eq!(fresh["aspectRatio"], 6224.0 / 4672.0);
    let mut full_aspect = serde_json::json!({"exposure": 1});
    apply_camera_crop_default(&mut full_aspect, None);
    assert_eq!(full_aspect, serde_json::json!({"exposure": 1}));
}

/// Real ARWs from the regression corpus (CC0, raw.pixls.us), including the
/// 4:3 and small-size frames. exiftool shows every one of them storing the
/// full frame in SonyCropTopLeft/SonyCropSize (equal to DefaultCrop), so
/// none may grow a camera crop and the developed size stays the full
/// recommended frame.
#[test]
fn corpus_full_frame_sony_files_do_not_grow_a_camera_crop() {
    let Ok(dir) = std::env::var("RAPIDROOM_CROP_CORPUS") else {
        return;
    };
    let mut saw = 0usize;
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if !name.to_ascii_lowercase().ends_with(".arw") {
            continue;
        }
        let bytes = std::fs::read(&path).unwrap();
        let crop = camera_crop_from_bytes(&bytes).map(|c| (c.x, c.y, c.width, c.height));
        assert_eq!(crop, None, "{name}");
        saw += 1;
    }
    assert!(saw > 0, "corpus directory had no ARW files");

    // Full-frame retention: the developed size is the DefaultCrop frame
    // (exiftool), not the sensor size and not a shrunken crop.
    for (file, expected) in [
        ("sony-a7c2-37mp-4x3.ARW", (7008, 4672)),
        ("sony-a7cr-18mp-lossless-s.ARW", (4752, 3168)),
    ] {
        let path = std::path::Path::new(&dir).join(file);
        if !path.exists() {
            continue;
        }
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(
            developed_frame(&bytes).map(|(size, _)| size),
            Some(expected),
            "{file}"
        );
    }
}
