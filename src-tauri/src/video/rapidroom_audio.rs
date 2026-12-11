use super::*;

pub(super) const FRAME_BYTES: usize = CHANNELS * BYTES_PER_SAMPLE;
pub(super) const MAX_WAV_PCM_BYTES: usize = (u32::MAX as usize - 36) / FRAME_BYTES * FRAME_BYTES;
pub(super) const REVERSE_BUFFER_BYTES: usize = 256 * 1024;
pub(super) fn open_s16(
    path: &Path,
    sample_rate: u32,
    channels: usize,
    span: Option<(f64, f64)>,
) -> Result<AudioMix, String> {
    let (seek, trim) = span.map_or((0.0, String::new()), |(start, duration)| {
        (
            start,
            format!(
                "atrim=start={:.6}:duration={:.6},asetpts=PTS-STARTPTS,",
                start, duration
            ),
        )
    });
    crate::video::libav::audio::AudioMix::open(
        &[crate::video::libav::audio::AudioInput { path, seek }],
        &format!(
            "[in0]{}aresample={},aformat=sample_fmts=s16:channel_layouts={}[out]",
            trim,
            sample_rate,
            if channels == 1 { "mono" } else { "stereo" }
        ),
        &[],
        None,
    )
}
pub fn write_reversed_wav(source: &Path, target: &Path) -> Result<(), String> {
    let parent = target
        .parent()
        .ok_or("Missing reverse audio cache directory")?;
    crate::library::file_ops::ensure_card_writable(target)?;
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    // Decode once to preserve sequential decoder and resampler state.
    let mut pcm = tempfile::tempfile_in(parent).map_err(|e| e.to_string())?;
    let length = open_s16(source, SAMPLE_RATE, CHANNELS, None)?
        .write_samples(&mut pcm, MAX_WAV_PCM_BYTES + FRAME_BYTES)?;
    let header = wav_header(length)?;

    write_wav_cache(target, |out| {
        out.write_all(&header).map_err(|e| e.to_string())?;
        let mut block = vec![0; REVERSE_BUFFER_BYTES];
        let mut end = length;
        while end > 0 {
            let bytes = end.min(block.len());
            end -= bytes;
            let block = &mut block[..bytes];
            pcm.seek(SeekFrom::Start(end as u64))
                .map_err(|e| e.to_string())?;
            pcm.read_exact(block).map_err(|e| e.to_string())?;
            block.as_chunks_mut::<FRAME_BYTES>().0.reverse();
            out.write_all(block).map_err(|e| e.to_string())?;
        }
        Ok(())
    })
}
pub(super) fn pcm_bytes(duration: f64) -> usize {
    ((duration * SAMPLE_RATE as f64).round() as usize).saturating_mul(FRAME_BYTES)
}
pub(super) fn wav_header(length: usize) -> Result<[u8; 44], String> {
    if length > MAX_WAV_PCM_BYTES || !length.is_multiple_of(FRAME_BYTES) {
        return Err("PCM data does not fit a stereo RIFF WAV".into());
    }
    let length = length as u32;
    let mut header = [0; 44];
    header[..4].copy_from_slice(b"RIFF");
    header[4..8].copy_from_slice(&(36 + length).to_le_bytes());
    header[8..16].copy_from_slice(b"WAVEfmt ");
    header[16..20].copy_from_slice(&16u32.to_le_bytes());
    header[20..22].copy_from_slice(&1u16.to_le_bytes());
    header[22..24].copy_from_slice(&(CHANNELS as u16).to_le_bytes());
    header[24..28].copy_from_slice(&SAMPLE_RATE.to_le_bytes());
    header[28..32].copy_from_slice(&(SAMPLE_RATE * FRAME_BYTES as u32).to_le_bytes());
    header[32..34].copy_from_slice(&(FRAME_BYTES as u16).to_le_bytes());
    header[34..36].copy_from_slice(&((BYTES_PER_SAMPLE * 8) as u16).to_le_bytes());
    header[36..40].copy_from_slice(b"data");
    header[40..44].copy_from_slice(&length.to_le_bytes());
    Ok(header)
}
pub(super) fn write_wav_cache(
    path: &Path,
    write: impl FnOnce(&mut BufWriter<&mut std::fs::File>) -> Result<(), String>,
) -> Result<(), String> {
    crate::library::file_ops::ensure_card_writable(path)?;
    let parent = path.parent().ok_or("Missing audio cache directory")?;
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let mut temp = tempfile::Builder::new()
        .prefix("wav-")
        .suffix(".part")
        .tempfile_in(parent)
        .map_err(|e| e.to_string())?;
    {
        let mut out = BufWriter::new(temp.as_file_mut());
        write(&mut out)?;
        out.flush().map_err(|e| e.to_string())?;
    }
    temp.as_file().sync_all().map_err(|e| e.to_string())?;
    let file = temp.persist(path).map_err(|e| e.to_string())?;
    record_video_cache_write(file.metadata().map_or(0, |meta| meta.len()));
    Ok(())
}
pub(super) fn write_nested_wav(
    project: &VideoProject,
    duration: f64,
    output: &mut impl Write,
) -> Result<(), String> {
    let length = pcm_bytes(duration);
    let header = wav_header(length)?;
    output.write_all(&header).map_err(|e| e.to_string())?;
    let mix = MixGraph::new(
        project,
        Some(Window {
            start: 0.0,
            duration,
        }),
    );
    let written = if mix.is_empty() {
        0
    } else {
        mix.open_libav("s16", SAMPLE_RATE, "stereo", None)?
            .write_samples(output, length)?
    };
    io::copy(&mut io::repeat(0).take((length - written) as u64), output)
        .map_err(|e| e.to_string())?;
    Ok(())
}
