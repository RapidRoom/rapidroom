//! Optional, pre-staged OpenVINO plugin for the bundled ONNX Runtime on Linux x86_64. No downloads
//! or model changes. One process can hold only one ONNX Runtime, so OpenVINO is a plugin of the
//! same runtime that WebGPU uses, not a runtime of its own (#858).
use anyhow::{Context, Result, ensure};
use ort::{
    device::Device, environment::Environment, memory::DeviceType, session::builder::SessionBuilder,
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::OnceLock,
};

const MANIFEST: &str = include_str!("../../../rapidroom/openvino/runtime-manifest.json");

#[derive(Deserialize)]
struct Manifest {
    binary_fingerprint: String,
    files: Vec<RuntimeFile>,
    aliases: BTreeMap<String, String>,
    notices: Vec<RuntimeFile>,
}
#[derive(Deserialize)]
struct RuntimeFile {
    file: String,
    bytes: u64,
    sha256: String,
}

const EP: &str = "OpenVINOExecutionProvider";
const PLUGIN: &str = "libonnxruntime_providers_openvino_plugin.so";

static RESOURCES: OnceLock<PathBuf> = OnceLock::new();
/// `None` when there are no OpenVINO files, or not exactly the pinned ones.
static RUNTIME: OnceLock<Option<Runtime>> = OnceLock::new();

struct Runtime {
    folder: PathBuf,
    fingerprint: String,
    /// The plugin is registered and offers a device.
    plugin: bool,
}

fn filename(name: &str) -> bool {
    !name.is_empty()
        && Path::new(name).file_name().is_some_and(|part| part == name)
        && name != "."
        && name != ".."
}

fn verify_at(root: &Path, manifest: &Manifest) -> Result<()> {
    let mut files = std::collections::HashSet::new();
    for file in &manifest.files {
        ensure!(
            filename(&file.file) && files.insert(&file.file),
            "Invalid runtime filename"
        );
        let path = root.join(&file.file);
        let metadata = fs::symlink_metadata(&path)
            .with_context(|| format!("Missing runtime file: {}", file.file))?;
        ensure!(
            metadata.is_file() && metadata.len() == file.bytes,
            "Invalid runtime file: {}",
            file.file
        );
        let mut reader = fs::File::open(path)?;
        let mut digest = Sha256::new();
        let mut buffer = [0u8; 65536];
        loop {
            let count = reader.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            digest.update(&buffer[..count]);
        }
        ensure!(
            hex::encode(digest.finalize()) == file.sha256,
            "Runtime checksum mismatch: {}",
            file.file
        );
    }
    for notice in &manifest.notices {
        ensure!(filename(&notice.file), "Invalid runtime notice filename");
        let path = root.join("notices").join(&notice.file);
        let metadata = fs::symlink_metadata(&path)?;
        ensure!(
            metadata.is_file() && metadata.len() == notice.bytes,
            "Missing or invalid runtime notice"
        );
        let digest = Sha256::digest(fs::read(path)?);
        ensure!(
            hex::encode(digest) == notice.sha256,
            "Runtime notice checksum mismatch"
        );
    }
    for (alias, target) in &manifest.aliases {
        ensure!(
            filename(alias) && files.contains(target) && !files.contains(alias),
            "Invalid runtime alias"
        );
        ensure!(
            fs::read_link(root.join(alias))? == Path::new(target),
            "Runtime alias leaves its bundle"
        );
    }
    Ok(())
}

fn register_at(root: &Path) -> Result<()> {
    // The plugin looks for OpenVINO in LD_LIBRARY_PATH before its own folder. It takes the verified
    // copy when that one is already loaded, so load it first and keep it.
    // SAFETY: a checksum-pinned library, never unloaded.
    std::mem::forget(unsafe { libloading::Library::new(root.join("libopenvino.so.2651"))? });
    let environment = crate::ai::models::environment()?;
    environment.register_ep_library(EP, root.join(PLUGIN))?;
    ensure!(
        [DeviceType::CPU, DeviceType::GPU]
            .into_iter()
            .any(|kind| find(environment, kind).is_some()),
        "it only runs on Intel hardware and offers no device here"
    );
    Ok(())
}

/// Called once by app setup: where the plugin is. It loads when a denoise model first asks for it.
pub(crate) fn configure(resources: &Path) {
    let _ = RESOURCES.set(resources.to_path_buf());
}

fn runtime() -> Option<&'static Runtime> {
    RUNTIME
        .get_or_init(|| {
            let folder = RESOURCES.get()?.join("openvino-cpu/runtime");
            if !folder.exists() {
                return None;
            }
            // OpenVINO's CPU part needs SSE4.2 and kills the app with an illegal instruction without
            // it: AMD processors before 2011, and virtual machines with QEMU's basic processor.
            if !std::arch::is_x86_feature_detected!("sse4.2") {
                log::info!("AI denoise runs without OpenVINO: this processor has no SSE4.2");
                return None;
            }
            let manifest: Manifest = serde_json::from_str(MANIFEST).ok()?;
            // Only checksum-pinned libraries are loaded; their $ORIGIN dependencies are checked too.
            if let Err(error) = verify_at(&folder, &manifest) {
                log::warn!("AI denoise runs without OpenVINO: {error:#}");
                return None;
            }
            let plugin = register_at(&folder);
            match &plugin {
                Ok(()) => log::info!("AI denoise uses OpenVINO through {}", folder.display()),
                Err(error) => log::info!("ONNX Runtime's OpenVINO plugin is not used: {error:#}"),
            }
            Some(Runtime {
                plugin: plugin.is_ok(),
                fingerprint: manifest.binary_fingerprint,
                folder,
            })
        })
        .as_ref()
}

/// The identity of the registered plugin, or `None` when it cannot be used here.
pub(crate) fn fingerprint() -> Option<&'static str> {
    runtime()
        .filter(|runtime| runtime.plugin)
        .map(|runtime| runtime.fingerprint.as_str())
}

/// OpenVINO without the plugin, for a processor the plugin does not support: the folder with the
/// verified libraries and their identity. `RAPIDROOM_OPENVINO_DIRECT=1` asks for it on an Intel
/// processor too, to test it there.
pub(crate) fn direct() -> Option<(&'static Path, &'static str)> {
    let forced = std::env::var_os("RAPIDROOM_OPENVINO_DIRECT").is_some_and(|value| value == "1");
    let runtime = runtime().filter(|_| forced || !has_cpu())?;
    Some((&runtime.folder, &runtime.fingerprint))
}

fn find(environment: &Environment, kind: DeviceType) -> Option<Device<'_>> {
    environment.devices().find(|device| {
        device.ep().is_ok_and(|ep| ep == EP) && device.hardware_device().ty() == kind
    })
}

/// The Intel CPU, or the Intel GPU when the system also has an OpenCL loader and Intel's compute
/// runtime (optional package dependencies). An Intel GPU counts next to any processor.
fn device(kind: DeviceType) -> Option<Device<'static>> {
    fingerprint()?;
    find(crate::ai::models::environment().ok()?, kind)
}

pub(crate) fn has_cpu() -> bool {
    device(DeviceType::CPU).is_some()
}

/// Models that ask for the GPU (Okeinla) check this first, so a machine without one logs no error.
pub(crate) fn has_gpu() -> bool {
    device(DeviceType::GPU).is_some()
}

/// Adds OpenVINO on `kind` with OpenVINO's own device properties (`load_config`).
pub(crate) fn with_openvino(
    builder: SessionBuilder,
    kind: DeviceType,
    properties: serde_json::Value,
) -> Result<SessionBuilder> {
    let name = match kind {
        DeviceType::GPU => "GPU",
        _ => "CPU",
    };
    let device = device(kind).ok_or_else(|| anyhow::anyhow!("OpenVINO has no {name} device"))?;
    let options = [(
        format!("{EP}.load_config"),
        serde_json::json!({ name: properties }).to_string(),
    )];
    builder
        .with_devices([device], Some(&options[..]))
        .map_err(|error| anyhow::anyhow!("{error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_manifest_and_source_paths_are_closed() {
        let manifest: Manifest = serde_json::from_str(MANIFEST).unwrap();
        assert_eq!(manifest.files.len(), 8);
        assert!(manifest.files.iter().any(|file| file.file == PLUGIN));
        assert!(
            manifest
                .files
                .iter()
                .all(|file| filename(&file.file) && file.sha256.len() == 64 && file.bytes > 0)
        );
        for name in ["", "..", ".", "../lib.so", "/lib.so", "nested/lib.so"] {
            assert!(!filename(name));
        }
    }

    #[test]
    fn runtime_verification_rejects_modified_files_and_alias_escapes() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("lib.so"), b"expected").unwrap();
        let mut manifest = Manifest {
            binary_fingerprint: "fixture".into(),
            files: vec![RuntimeFile {
                file: "lib.so".into(),
                bytes: 8,
                sha256: hex::encode(Sha256::digest(b"expected")),
            }],
            aliases: BTreeMap::new(),
            notices: Vec::new(),
        };
        verify_at(root.path(), &manifest).unwrap();
        manifest.files[0].file = "../lib.so".into();
        assert!(verify_at(root.path(), &manifest).is_err());
        manifest.files[0].file = "lib.so".into();
        fs::write(root.path().join("lib.so"), b"modified").unwrap();
        assert!(verify_at(root.path(), &manifest).is_err());
        fs::remove_file(root.path().join("lib.so")).unwrap();
        let missing = verify_at(root.path(), &manifest).unwrap_err();
        assert!(missing.to_string().contains("lib.so"), "{missing}");
        fs::write(root.path().join("lib.so"), b"expected").unwrap();
        manifest
            .aliases
            .insert("../alias.so".into(), "lib.so".into());
        assert!(verify_at(root.path(), &manifest).is_err());
    }
}
