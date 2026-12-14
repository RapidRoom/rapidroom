use super::*;
use crate::library::file_ops::card_mode_test_support::CardMode;

fn input_wav(path: &Path) {
    let samples: Vec<_> = (0..SAMPLE_RATE * 3)
        .flat_map(|i| {
            let left = (i % 997) as f32 / 1000.0;
            let right = -((i % 457) as f32) / 500.0;
            [left.to_le_bytes(), right.to_le_bytes()]
                .into_iter()
                .flatten()
        })
        .collect();
    std::fs::write(path, wav(CHANNELS, samples.clone())).unwrap();
}

#[test]
fn streamed_reverse_matches_full_decode_across_blocks() {
    let _card = CardMode::off();
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.wav");
    let target = dir.path().join("cache/reversed.wav");
    input_wav(&source);

    let mut samples = decode_bytes(&source, SAMPLE_RATE, "stereo", None, None).unwrap();
    assert!(samples.len() > REVERSE_BUFFER_BYTES * 2);
    samples.as_chunks_mut::<FRAME_BYTES>().0.reverse();
    let reference = wav(CHANNELS, samples.clone());

    write_reversed_wav(&source, &target).unwrap();
    assert_eq!(std::fs::read(target).unwrap(), reference);
    println!(
        "3 s reverse, complete PCM/WAV buffer capacity before: {} bytes; fixed reverse block after: {} bytes",
        samples.capacity() + reference.capacity(),
        REVERSE_BUFFER_BYTES
    );
}

#[test]
fn streamed_nested_mix_matches_the_preview_mix_and_its_silence_padding() {
    let _card = CardMode::off();
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.wav");
    let target = dir.path().join("cache/nested.wav");
    input_wav(&source);
    let project: VideoProject = serde_json::from_value(serde_json::json!({
        "settings": {"width": 640, "height": 360, "fps": {"num": 30, "den": 1}},
        "media": [{"id": "source", "kind": "audio", "path": source}],
        "audioTracks": [{"items": [{
            "type": "audio",
            "media": "source",
            "start": ticks(0.25),
            "duration": ticks(3.0),
            "fadeOut": ticks(0.25)
        }]}]
    }))
    .unwrap();
    let duration = 3.5;
    let samples = render_chunk(
        &project,
        Window {
            start: 0.0,
            duration,
        },
    )
    .unwrap();
    assert!(samples.iter().any(|byte| *byte != 0));
    assert!(
        samples
            .iter()
            .rev()
            .take(pcm_bytes(0.125))
            .all(|byte| *byte == 0)
    );
    let reference = wav(CHANNELS, samples.clone());

    write_wav_cache(&target, |output| {
        write_nested_wav(&project, duration, output)
    })
    .unwrap();
    assert_eq!(std::fs::read(target).unwrap(), reference);
    println!(
        "3.5 s nested mix, complete PCM/WAV buffer capacity before: {} bytes; complete buffers after: 0 bytes",
        samples.capacity() + reference.capacity()
    );
}

#[test]
fn video_cache_prunes_a_wav_stage_left_by_a_previous_process() {
    let _card = CardMode::off();
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join(NESTED_AUDIO_DIR).join("nested.wav");
    let session_start = std::time::SystemTime::now();
    let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1);
    write_wav_cache(&target, |output| {
        output.write_all(b"valid cache payload").unwrap();
        let stage = std::fs::read_dir(target.parent().unwrap())
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        // Copy the actual stage under another name with the same suffix,
        // as if a previous process had crashed while writing it.
        let orphan = stage.with_file_name(format!(
            "orphan-{}",
            stage.file_name().unwrap().to_string_lossy()
        ));
        std::fs::copy(&stage, &orphan).unwrap();
        std::fs::set_times(&orphan, std::fs::FileTimes::new().set_modified(old)).unwrap();
        std::fs::set_times(
            &stage,
            std::fs::FileTimes::new()
                .set_modified(session_start + std::time::Duration::from_secs(1)),
        )
        .unwrap();
        crate::video::proxy::prune_cache(dir.path(), u64::MAX, session_start);
        assert!(!orphan.exists());
        assert!(stage.exists());
        Ok(())
    })
    .unwrap();
    assert_eq!(std::fs::read(target).unwrap(), b"valid cache payload");
}

#[test]
fn failed_wav_cache_write_preserves_previous_file() {
    let _card = CardMode::off();
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("nested.wav");
    std::fs::write(&target, b"old cache").unwrap();
    assert_eq!(
        write_wav_cache(&target, |output| {
            output.write_all(b"incomplete new cache").unwrap();
            Err("disk full".into())
        })
        .unwrap_err(),
        "disk full"
    );
    assert_eq!(std::fs::read(&target).unwrap(), b"old cache");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    assert!(streamed_wav_header(MAX_WAV_PCM_BYTES + FRAME_BYTES).is_err());
}
