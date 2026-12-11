use super::*;
use serde_json::json;
use std::fs::File;
use std::time::{Duration, SystemTime};

fn test_request(path: String) -> SequenceRequest {
    SequenceRequest {
        path,
        kind: "ai-sky".to_string(),
        times: vec![0.0, 0.5, 1.0],
        reference: 0.0,
        parameters: json!({
            "rotation": 0.0,
            "flipHorizontal": false,
            "flipVertical": false,
            "orientationSteps": 0
        }),
    }
}

#[test]
fn sequence_id_tracks_source_file_fingerprint() {
    let dir = tempfile::tempdir().unwrap();
    let file_path = dir.path().join("clip.mp4");
    std::fs::write(&file_path, b"first version of clip").unwrap();
    File::options()
        .write(true)
        .open(&file_path)
        .unwrap()
        .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000))
        .unwrap();

    let path_str = file_path.to_string_lossy().into_owned();
    let id_initial = sequence_id(&test_request(path_str.clone())).unwrap();
    let id_virtual = sequence_id(&test_request(format!("{path_str}?vc=1"))).unwrap();
    assert_eq!(id_initial, id_virtual);

    // Mutating mtime alone must invalidate the cached sequence id.
    File::options()
        .write(true)
        .open(&file_path)
        .unwrap()
        .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_060))
        .unwrap();
    let id_new_mtime = sequence_id(&test_request(path_str.clone())).unwrap();
    assert_ne!(id_initial, id_new_mtime);

    // Replacing the file with different size/contents must also change the id.
    std::fs::write(&file_path, b"replaced clip with more bytes").unwrap();
    let id_replaced = sequence_id(&test_request(path_str)).unwrap();
    assert_ne!(id_new_mtime, id_replaced);
}

#[test]
fn failed_key_frame_returns_error_and_does_not_publish_sequence() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("failed.seq");
    let frame = DynamicImage::new_rgb8(4, 4);
    let ok_mask = encode_png(&GrayImage::from_pixel(4, 4, image::Luma([200]))).unwrap();
    let ok_json = json!({ "maskDataBase64": png_data_url(&ok_mask) });

    let mut call = 0usize;
    let mut analyzer = MaskFrames {
        mask_fn: |_: &str, _: &DynamicImage, _: Option<[f64; 4]>| {
            call += 1;
            if call == 2 {
                Err("GPU out of memory".to_string())
            } else {
                Ok(ok_json.clone())
            }
        },
        sequence_id: "test-sequence",
        subjects: None,
        previous: None,
        pending: Vec::new(),
        writer: SequenceWriter::create(&target).unwrap(),
        failed_keys: 0,
    };

    let map0 = analyzer.key(&frame, 0.0).unwrap();
    analyzer.emit(0.0, map0).unwrap();
    let map1 = analyzer.key(&frame, 1.0).unwrap();
    analyzer.emit(1.0, map1).unwrap();

    let err = analyzer.finish().unwrap_err();
    assert_eq!(err, "1 frame could not be analysed");
    assert!(!target.exists());
    assert!(!target.with_extension("part").exists());

    // Retry with all key frames succeeding publishes the sequence.
    let mut retry = MaskFrames {
        mask_fn: |_: &str, _: &DynamicImage, _: Option<[f64; 4]>| -> Result<Value, String> {
            Ok(ok_json.clone())
        },
        sequence_id: "test-sequence",
        subjects: None,
        previous: None,
        pending: Vec::new(),
        writer: SequenceWriter::create(&target).unwrap(),
        failed_keys: 0,
    };
    let map0 = retry.key(&frame, 0.0).unwrap();
    retry.emit(0.0, map0).unwrap();
    let map1 = retry.key(&frame, 1.0).unwrap();
    retry.emit(1.0, map1).unwrap();

    retry.finish().unwrap();
    assert!(target.is_file());
}
