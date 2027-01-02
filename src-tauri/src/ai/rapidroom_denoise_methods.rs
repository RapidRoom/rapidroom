//! Which of Best, Fast and Okeinla can work on a photo, read from the file's header before
//! anything starts. NIND and BM3D work on every photo.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;

use rawler::{decoders::RawDecodeParams, rawsource::RawSource};

use crate::ai::{okeinla_denoise, tree_denoise};

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize)]
pub struct SensorMethods {
    /// Best and Fast.
    tree: bool,
    okeinla: bool,
}

#[tauri::command]
pub async fn denoise_sensor_methods(paths: Vec<String>) -> Result<Vec<SensorMethods>, String> {
    tokio::task::spawn_blocking(move || {
        paths
            .iter()
            .map(|path| for_photo(&crate::library::sidecars::parse_virtual_path(path).0))
            .collect()
    })
    .await
    .map_err(|e| e.to_string())
}

fn for_photo(path: &Path) -> SensorMethods {
    let all = |possible| SensorMethods {
        tree: possible,
        okeinla: possible,
    };
    if !crate::decode::formats::is_raw_file(path) {
        return all(false);
    }
    // A raw that can't be read is not refused here: Start says what is wrong with it.
    methods(path).unwrap_or(all(true))
}

fn methods(path: &Path) -> Option<SensorMethods> {
    use crate::decode::{rapidroom_image_loader::RawFile, raw_processing::read_raw_header_from};
    let file = RawFile::open(path).ok()?;
    if matches!(file, RawFile::Whole(_)) {
        // On a local disk only the parts rawler looks at are read, not the whole raw.
        return from_header(&RawSource::new_lazy(path).ok()?);
    }
    read_raw_header_from(&file, |bytes| {
        from_header(&RawSource::new_from_slice(bytes))
    })
}

pub(crate) fn from_header(source: &RawSource) -> Option<SensorMethods> {
    if crate::decode::formats::has_non_raw_image_signature(source.buf()) {
        return Some(SensorMethods {
            tree: false,
            okeinla: false,
        });
    }
    catch_unwind(AssertUnwindSafe(|| {
        let decoder = crate::decode::rapidroom_raw_size::get_decoder(source).ok()?;
        let params = RawDecodeParams::default();
        let raw = decoder.raw_image(source, &params, true).ok()?;
        let metadata = decoder.raw_metadata(source, &params).ok()?;
        let bayer = tree_denoise::bayer(&raw).is_ok();
        Some(SensorMethods {
            tree: bayer
                && tree_denoise::colour_matrix(&raw).is_ok()
                && tree_denoise::iso(&metadata).is_ok(),
            okeinla: bayer && okeinla_denoise::check_source(&raw).is_ok(),
        })
    }))
    .ok()
    .flatten()
}

#[cfg(test)]
#[path = "rapidroom_denoise_methods_tests.rs"]
mod tests;
