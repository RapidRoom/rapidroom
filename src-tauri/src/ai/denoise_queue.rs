//! Persistent marks and crash-safe, content-addressed denoise results, shared by CLI and UI.
use super::*;
use crate::adjustments::lens_correction::LENS_NO_ZOOM_OUT_KEY;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::PathBuf;

const PIPELINE: &str = "rapidroom-denoise-queue-v3";
/// Tree pipeline version recorded in receipts of methods that do not use it (frozen at v2).
const LEGACY_TREE_PIPELINE: &str = "rawforge-bayer-malvar-f16-cpu-colour-cosine-v2";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Options {
    pub method: String,
    pub strength: f32,
    pub sharpen: bool,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            method: "best".into(),
            strength: 50.,
            sharpen: false,
        }
    }
}
/// Methods that write an editable DNG from the Bayer RAW and keep the source's RAW edits.
fn sensor_dng(method: Option<&str>) -> bool {
    matches!(method, Some("best" | "fast" | "okeinla"))
}

impl Options {
    fn internal(&self) -> Result<DenoiseOptions, String> {
        let method = match self.method.as_str() {
            "best" => "tree_best",
            "fast" => "tree_fast",
            "okeinla" => "okeinla",
            "nind" => "ai",
            "bm3d" => "bm3d",
            "raw9" if cfg!(target_os = "macos") => "raw9",
            _ => {
                return Err(
                    "Method must be best, fast, okeinla, nind, bm3d or raw9 (macOS only)".into(),
                );
            }
        };
        if !self.strength.is_finite() || !(0. ..=100.).contains(&self.strength) {
            return Err("Strength must be between 0 and 100".into());
        }
        if self.sharpen && !matches!(self.method.as_str(), "best" | "fast") {
            return Err("Sharpen is supported only by best and fast".into());
        }
        Ok(DenoiseOptions {
            method: method.into(),
            intensity: if sensor_dng(Some(self.method.as_str())) {
                1.0
            } else {
                self.strength / 100.0
            },
            sharpen: self.sharpen,
            exposure_policies: HashMap::new(),
            // Unattended runs never download; the Denoise dialog asks first.
            allow_model_download: false,
        })
    }
}

#[derive(Clone, Debug)]
pub struct Cli {
    pub folder: String,
    pub recursive: bool,
    pub dry_run: bool,
    pub options: Options,
}

pub fn parse_args(args: &[String]) -> Result<Cli, String> {
    let mut result = Cli {
        folder: String::new(),
        recursive: false,
        dry_run: false,
        options: Options::default(),
    };
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--marked" if result.folder.is_empty() => {
                result.folder = iter.next().ok_or("Missing folder after --marked")?.clone()
            }
            "--recursive" => result.recursive = true,
            "--dry-run" => result.dry_run = true,
            "--sharpen" => result.options.sharpen = true,
            "--method" => {
                result.options.method = iter.next().ok_or("Missing --method value")?.clone()
            }
            "--strength" => {
                result.options.strength = iter
                    .next()
                    .ok_or("Missing --strength value")?
                    .parse()
                    .map_err(|_| "Invalid --strength")?
            }
            _ => return Err(format!("Unknown denoise argument: {arg}")),
        }
    }
    if result.folder.is_empty() {
        return Err("Usage: rapidroom denoise --marked <folder> [--recursive] [--method best|fast|okeinla|nind|bm3d|raw9] [--strength 0..100] [--sharpen] [--dry-run]".into());
    }
    result.options.internal()?;
    Ok(result)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Receipt {
    key: String,
    source_hash: String,
    identity: Value,
    output: String,
    output_hash: String,
    edits_hash: String,
    completed_at: String,
}

fn strict_json(path: &Path) -> Result<Value, String> {
    let value = crate::metadata::sidecar::sidecar_document(path)
        .map_err(|e| format!("Invalid sidecar {}: {e}", path.display()))?;
    if !value.is_object() || (!value["adjustments"].is_null() && !value["adjustments"].is_object())
    {
        return Err(format!(
            "Invalid sidecar object or adjustments: {}",
            path.display()
        ));
    }
    // Validate edit schema too; never replace unreadable edits with defaults.
    serde_json::from_value::<crate::metadata::sidecar::ImageMetadata>(value.clone())
        .map_err(|e| format!("Invalid sidecar {}: {e}", path.display()))?;
    Ok(value)
}

fn mutate(
    path: &Path,
    change: impl FnOnce(&mut Value) -> Result<(), String>,
) -> Result<(), String> {
    crate::library::file_ops::ensure_card_writable_for_paths(&[path.to_string_lossy().as_ref()])?;
    let _guard = crate::metadata::sidecar::lock_sidecar(path).map_err(|e| e.to_string())?;
    let mut value = strict_json(path)?;
    change(&mut value)?;
    crate::library::file_ops::write_file_atomic_unmerged(
        path,
        &serde_json::to_vec_pretty(&value).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())
}

fn queue(value: &Value) -> Result<Value, String> {
    match value.get("denoise") {
        None | Some(Value::Null) => Ok(json!({ "version":1, "marked":false, "completed":[] })),
        Some(q) if q["version"] == 1 && q["marked"].is_boolean() && q["completed"].is_array() => {
            Ok(q.clone())
        }
        _ => Err("Unsupported denoise sidecar version or invalid queue metadata".into()),
    }
}

#[tauri::command]
pub fn set_denoise_mark(paths: Vec<String>, marked: bool) -> Result<(), String> {
    crate::library::file_ops::ensure_card_writable_for_paths(&paths)?;
    for path in paths {
        let (source, sidecar) = parse_virtual_path(&path);
        if !source.is_file() {
            return Err(format!("Missing source: {}", source.display()));
        }
        mutate(&sidecar, |value| {
            let mut q = queue(value)?;
            q["marked"] = marked.into();
            value["denoise"] = q;
            Ok(())
        })?;
    }
    Ok(())
}

#[derive(Default, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MarkStatus {
    pub marked: bool,
    pub denoised: bool,
}

#[tauri::command]
pub async fn denoise_mark_status(
    paths: Vec<String>,
) -> Result<HashMap<String, MarkStatus>, String> {
    tokio::task::spawn_blocking(move || mark_status(paths))
        .await
        .map_err(|e| e.to_string())
}

fn mark_status(paths: Vec<String>) -> HashMap<String, MarkStatus> {
    paths
        .into_iter()
        .map(|path| {
            let (_, sidecar) = parse_virtual_path(&path);
            // The badges ask for every photo in the list; without a sidecar there is no mark to read.
            if !crate::metadata::sidecar::has_sidecar(&sidecar) {
                return (path, MarkStatus::default());
            }
            let status = strict_json(&sidecar)
                .and_then(|v| queue(&v))
                .map(|q| {
                    let denoised = q["completed"].as_array().is_some_and(|rs| {
                        rs.iter().any(|r| {
                            r["output"]
                                .as_str()
                                .and_then(|name| safe_output(&sidecar, name).ok())
                                .is_some_and(|p| p.is_file())
                        })
                    });
                    MarkStatus {
                        marked: q["marked"] == true,
                        denoised,
                    }
                })
                .unwrap_or_default();
            (path, status)
        })
        .collect()
}

/// The marked photos to run, plus a message for every marked entry that could not be used.
/// One bad sidecar or one photo that is gone must not stop the others from running.
#[derive(Debug, Default, serde::Serialize)]
pub struct Discovery {
    pub paths: Vec<String>,
    pub skipped: Vec<String>,
}

pub fn discover(folder: &str, recursive: bool) -> Result<Discovery, String> {
    let root = Path::new(folder);
    if !root.is_dir() {
        return Err("Marked folder is not a directory".into());
    }
    let mut found = Discovery::default();
    for entry in walkdir::WalkDir::new(root)
        .follow_links(false)
        .max_depth(if recursive { usize::MAX } else { 1 })
    {
        let entry = match entry {
            Ok(entry) => entry,
            Err(e) => {
                found.skipped.push(format!("Could not read a folder: {e}"));
                continue;
            }
        };
        if !entry.file_type().is_file()
            || entry.path().extension().and_then(|e| e.to_str()) != Some("rrdata")
        {
            continue;
        }
        match marked_source(entry.path()) {
            Ok(Some(path)) => found.paths.push(path),
            Ok(None) => {}
            Err(e) => found.skipped.push(e),
        }
    }
    found.paths.sort();
    found.paths.dedup();
    Ok(found)
}

/// The photo a marked sidecar belongs to, `None` when the sidecar is not marked.
fn marked_source(sidecar: &Path) -> Result<Option<String>, String> {
    let describe = |e: String| format!("{}: {e}", sidecar.display());
    let value = strict_json(sidecar).map_err(describe)?;
    if queue(&value).map_err(describe)?["marked"] != true {
        return Ok(None);
    }
    let name = sidecar
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.strip_suffix(".rrdata"))
        .ok_or_else(|| describe("Non-UTF8 sidecar filename".into()))?;
    let direct = sidecar.with_file_name(name);
    if direct.is_file() {
        return Ok(Some(direct.to_string_lossy().into_owned()));
    }
    let (base, vc) = name
        .rsplit_once('.')
        .ok_or_else(|| describe("Missing source for marked sidecar".into()))?;
    let source = sidecar.with_file_name(base);
    if !source.is_file() {
        return Err(describe("Missing source for marked sidecar".into()));
    }
    Ok(Some(format!("{}?vc={vc}", source.to_string_lossy())))
}

fn hash_file(path: &Path) -> Result<String, String> {
    let mut input = File::open(path).map_err(|e| e.to_string())?;
    let mut hasher = blake3::Hasher::new();
    let mut buffer = [0; 128 * 1024];
    loop {
        let n = input.read(&mut buffer).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
    }
    Ok(hasher.finalize().to_hex().to_string())
}
fn hash_value(value: &Value) -> String {
    blake3::hash(&serde_json::to_vec(value).expect("JSON serialization"))
        .to_hex()
        .to_string()
}
/// Receipts from before `lensNoZoomOut` don't have it. Those edits keep their framing with `true`.
fn hashed_adjustments(adjustments: &Value) -> Value {
    let mut hashed = adjustments.clone();
    if let Some(fields) = hashed.as_object_mut()
        && fields.get(LENS_NO_ZOOM_OUT_KEY) == Some(&Value::Bool(true))
    {
        fields.remove(LENS_NO_ZOOM_OUT_KEY);
    }
    hashed
}
fn edits(mut metadata: Value) -> Value {
    metadata.as_object_mut().unwrap().remove("denoise");
    metadata.as_object_mut().unwrap().remove("stack");
    metadata
}
fn edit_hash(metadata: &Value) -> String {
    let mut value = metadata.clone();
    value.as_object_mut().unwrap().remove("exif");
    value.as_object_mut().unwrap().remove("exif_stamp");
    for key in crate::metadata::sidecar::SIDECAR_OWNED_FIELDS {
        value.as_object_mut().unwrap().remove(key);
    }
    if value.get("version").is_some() {
        value["version"] = 1.into();
    }
    if let Some(adjustments) = value.get_mut("adjustments") {
        *adjustments = hashed_adjustments(adjustments);
    }
    hash_value(&value)
}
fn safe_output(sidecar: &Path, name: &str) -> Result<PathBuf, String> {
    let path = Path::new(name);
    if path.components().count() != 1
        || !matches!(
            path.components().next(),
            Some(std::path::Component::Normal(_))
        )
    {
        return Err("Invalid denoise output filename".into());
    }
    Ok(sidecar.with_file_name(name))
}
fn receipt_valid(receipt: &Receipt, sidecar: &Path) -> bool {
    safe_output(sidecar, &receipt.output)
        .and_then(|p| hash_file(&p))
        .is_ok_and(|h| h == receipt.output_hash)
}

fn source_baseline_eligible(adjustments: &Value) -> bool {
    adjustments.is_null() || adjustments["baselineExposure"].as_bool().unwrap_or(false)
}

fn rendered_raw(source: &Path, ident: &Value) -> bool {
    is_raw_file(source) && !sensor_dng(ident["method"].as_str())
}

struct RecipeSnapshot {
    adjustments: Value,
    identity: Value,
    lut_bytes: Option<Vec<u8>>,
}

struct RecipeContext<'a> {
    settings: &'a crate::app::settings::AppSettings,
    lens_db: Option<&'static crate::adjustments::lens_correction::LensDatabase>,
    exif: std::collections::HashMap<String, String>,
    source_hash: String,
}

impl<'a> RecipeContext<'a> {
    fn for_source(
        path: &str,
        settings: &'a crate::app::settings::AppSettings,
    ) -> Result<Self, String> {
        let (source, _) = parse_virtual_path(path);
        let bytes =
            crate::library::file_ops::read_file_mapped(&source).map_err(|e| e.to_string())?;
        Ok(Self {
            settings,
            lens_db: crate::adjustments::lens_correction::database(),
            exif: crate::metadata::exif_processing::read_exif_data_from_bytes(
                &source.to_string_lossy(),
                &bytes,
            ),
            source_hash: blake3::hash(&bytes).to_hex().to_string(),
        })
    }
}

fn rendered_snapshot(
    metadata: &Value,
    source: &Path,
    context: Option<&RecipeContext<'_>>,
) -> Result<RecipeSnapshot, String> {
    let mut adjustments = metadata["adjustments"].clone();
    if let Some(context) = context {
        let mut resolved: crate::metadata::sidecar::ImageMetadata =
            serde_json::from_value(metadata.clone())
                .map_err(|e| format!("Cannot freeze source metadata: {e}"))?;
        let (_, sidecar) = parse_virtual_path(&source.to_string_lossy());
        // An explicit in-memory EXIF map prevents the normal helper's healing
        // loader from acquiring metadata locks during the destination transaction.
        resolved.exif = Some(context.exif.clone());
        crate::library::sidecars::apply_raw_defaults_and_resolve_auto_lens(
            &mut resolved,
            source,
            &sidecar,
            context.settings,
            context.lens_db,
        );
        adjustments = resolved.adjustments;
    } else if adjustments.is_null() {
        // Callers without an app. The crop comes last: with it alone the edit is no longer empty,
        // and the other start values were left out (#1180).
        adjustments = crate::render::adjustment_utils::default_adjustments(source);
        crate::decode::raw_processing::apply_camera_crop_default_from_path(
            &mut adjustments,
            source,
        );
    }
    let mut assets = Vec::new();
    let lut_bytes = if let Some(path) = adjustments["lutPath"].as_str().filter(|p| !p.is_empty()) {
        crate::adjustments::lut_processing::validate_lut_path(path).map_err(|e| e.to_string())?;
        let bytes = fs::read(path).map_err(|e| format!("Cannot freeze source LUT: {e}"))?;
        assets.push(json!({"role":"lut","path":path,"bytes":bytes.len(),
            "blake3":blake3::hash(&bytes).to_hex().as_str()}));
        Some(bytes)
    } else {
        None
    };
    let identity = json!({"version":1,"adjustments":hash_value(&hashed_adjustments(&adjustments)),"assets":assets});
    Ok(RecipeSnapshot {
        adjustments,
        identity,
        lut_bytes,
    })
}

/// Holds the exact source recipe and parsed asset bytes used by a rendered RAW job.
pub(crate) struct RenderedRecipe {
    snapshot: RecipeSnapshot,
    lut: Option<std::sync::Arc<crate::adjustments::lut_processing::Lut>>,
    identity_hash: String,
    as_shot: crate::decode::as_shot::AsShot,
}

impl RenderedRecipe {
    pub(crate) fn adjustments(&self) -> &Value {
        &self.snapshot.adjustments
    }

    #[cfg(test)]
    fn load(path: &str, ident: &Value) -> Result<Option<Self>, String> {
        Self::load_with_context(path, ident, None)
    }

    fn load_with_context(
        path: &str,
        ident: &Value,
        context: Option<&RecipeContext<'_>>,
    ) -> Result<Option<Self>, String> {
        let (source, sidecar) = parse_virtual_path(path);
        if !rendered_raw(&source, ident) {
            return Ok(None);
        }
        let metadata = strict_json(&sidecar)?;
        ensure_rendered_eligible_with_context(&metadata, &source, ident, context)?;
        let snapshot = rendered_snapshot(&metadata, &source, context)?;
        if snapshot.identity != ident["renderedSource"] {
            return Err("Source recipe or LUT changed before denoise; run the queue again.".into());
        }
        let lut = snapshot
            .lut_bytes
            .as_deref()
            .map(|bytes| {
                crate::adjustments::lut_processing::parse_lut_bytes(
                    snapshot.adjustments["lutPath"].as_str().unwrap(),
                    bytes,
                )
                .map(std::sync::Arc::new)
                .map_err(|e| format!("Cannot freeze source LUT: {e}"))
            })
            .transpose()?;
        // Bind camera WB/baseline to this source, avoiding the editor's path-only cache.
        let bytes =
            crate::library::file_ops::read_file_mapped(&source).map_err(|e| e.to_string())?;
        let mut as_shot = crate::decode::raw_processing::read_as_shot(&bytes)
            .unwrap_or_else(crate::decode::as_shot::AsShot::reference);
        if snapshot.adjustments[crate::render::adjustment_utils::CAMERA_MATCH_KEY] == true {
            as_shot.camera_match = crate::decode::raw_processing::read_camera_match(&bytes);
        }
        Ok(Some(Self {
            snapshot,
            lut,
            identity_hash: hash_value(
                &json!({"job":ident,"source":blake3::hash(&bytes).to_hex().as_str()}),
            ),
            as_shot,
        }))
    }

    pub(crate) fn render(
        &self,
        path: &str,
        image: &image::DynamicImage,
        settings: &crate::app::settings::AppSettings,
        app: &AppHandle,
        job: &DenoiseJob,
    ) -> Result<image::DynamicImage, String> {
        use sha2::Digest;
        use std::hash::{Hash, Hasher};
        job.check()?;
        let invalid = match image {
            image::DynamicImage::ImageRgb32F(rgb) => rgb.as_raw().iter().any(|v| !v.is_finite()),
            image::DynamicImage::ImageRgba32F(rgba) => rgba.as_raw().iter().any(|v| !v.is_finite()),
            _ => false,
        };
        if invalid {
            return Err("Rendered RAW denoise requires finite source RGB samples".into());
        }
        let state = app.state::<AppState>();
        let context = crate::render::gpu::context::get_or_init_gpu_context(&state, app)?;
        let adjustments = crate::masks::anchor::anchored(
            &self.snapshot.adjustments,
            path,
            image::GenericImageView::dimensions(image),
        );
        let mut hash = std::collections::hash_map::DefaultHasher::new();
        self.identity_hash.hash(&mut hash);
        path.hash(&mut hash);
        image.as_bytes().hash(&mut hash);
        let options = crate::export::SourceViewOptions {
            render: crate::render::options::resolve_render_options(settings, true),
            as_shot: self.as_shot,
            lut: self.lut.clone(),
            job_hash: hash.finish(),
            output_precision: crate::render::gpu::processor::RenderOutputPrecision::SixteenBit,
            require_gpu_render: true,
        };
        let view = crate::export::process_source_view(
            path,
            image,
            1.0,
            &adjustments,
            &context,
            &state,
            true,
            "denoise_source_view",
            &options,
        )?;
        job.check()?;
        let rgb = view.to_rgb16();
        log::info!(
            "Denoise baked source view {}x{} RGB16-native SHA256 {}",
            rgb.width(),
            rgb.height(),
            hex::encode(sha2::Sha256::digest(bytemuck::cast_slice(rgb.as_raw())))
        );
        Ok(view)
    }
}

#[cfg(test)]
fn ensure_rendered_eligible(metadata: &Value, source: &Path, ident: &Value) -> Result<(), String> {
    ensure_rendered_eligible_with_context(metadata, source, ident, None)
}

fn ensure_rendered_eligible_with_context(
    metadata: &Value,
    source: &Path,
    ident: &Value,
    context: Option<&RecipeContext<'_>>,
) -> Result<(), String> {
    if !rendered_raw(source, ident) {
        return Ok(());
    }
    let adjustments = &metadata["adjustments"];
    if ident["method"] == "nind"
        && let Some(expected) = ident["sourceBaselineEligible"].as_bool()
        && expected != source_baseline_eligible(adjustments)
    {
        return Err(
            "Source baseline setting changed during denoise; run the marked queue again.".into(),
        );
    }
    if ident["method"] == "nind"
        && let Some(expected) = ident.get("sourceExposurePolicy")
        && expected != &nind_raw_defaults(adjustments)
    {
        return Err(
            "Source exposure policy changed during denoise; run the marked queue again.".into(),
        );
    }
    if !ident["renderedSource"].is_null() {
        if rendered_snapshot(metadata, source, context)?.identity != ident["renderedSource"] {
            return Err("Source recipe or LUT changed during denoise; run the queue again.".into());
        }
    } else {
        // Callers without a frozen recipe retain the original eligibility contract.
        let override_mode = (ident["settings"]["toneOverride"] == true).then(|| {
            if ident["settings"]["rawTone"].as_str().unwrap_or("agx") == "agx" {
                1
            } else {
                0
            }
        });
        let cropped = adjustments.get("crop").is_some_and(|c| !c.is_null());
        if cropped
            || !adjustments["whiteBalance"].is_null()
            || crate::metadata::sidecar::is_image_edited(adjustments, source, true, override_mode)
        {
            return Err("Edited photo: use Fast or Best, or reset edits first. A frozen source recipe is required for rendered RAW denoise.".into());
        }
    }
    if ident["settings"]["toneOverride"] == true && ident["settings"]["nonRawTone"] == "agx" {
        return Err("Rendered-image AgX override would tone-map this TIFF again; use Fast or Best, or select Basic for rendered images in Processing settings.".into());
    }
    // Capture sharpening only runs on RAW captures, so for non-RAW images the
    // only preprocessing that touches the TIFF again is the colour noise pass.
    if ident["settings"]["applyToNonRaws"] == true
        && ident["settings"]["colorNR"].as_f64().unwrap_or(0.5) > 0.0
    {
        return Err("Rendered-image preprocessing would process this TIFF again; use Fast or Best, or disable preprocessing for non-RAW images in Processing settings.".into());
    }
    Ok(())
}

#[cfg(test)]
fn save_result_edits(
    source: &Path,
    source_image: &Path,
    output: &Path,
    ident: &Value,
    previous: Option<&Receipt>,
) -> Result<String, String> {
    save_result_edits_with_context(source, source_image, output, ident, previous, None)
}

fn save_result_edits_with_context(
    source: &Path,
    source_image: &Path,
    output: &Path,
    ident: &Value,
    previous: Option<&Receipt>,
    context: Option<&RecipeContext<'_>>,
) -> Result<String, String> {
    let original = strict_json(source)?;
    ensure_rendered_eligible_with_context(&original, source_image, ident, context)?;
    let mut source_edits = edits(original);
    // The output's snapshot is the source's EXIF, so it must not carry the source's stamp.
    source_edits.as_object_mut().unwrap().remove("exif_stamp");
    if source_edits.get("exif").is_none_or(Value::is_null)
        && let Some(exif) = crate::metadata::exif_processing::read_rrexif_sidecar(source_image)
    {
        source_edits["exif"] = json!(exif);
    }
    if is_raw_file(source_image) && !sensor_dng(ident["method"].as_str()) {
        // Source development, WB, geometry, masks and repairs are already baked.
        // The encoded TIFF starts neutral and can receive its own raster edits.
        source_edits["adjustments"] = json!({"toneMapper":"basic","baselineExposure":false});
        source_edits["appliedPreset"] = Value::Null;
        source_edits["exportFraming"] = Value::Null;
        if let Some(exif) = source_edits.get_mut("exif").and_then(Value::as_object_mut) {
            exif.insert("Orientation".into(), "1".into());
        }
    }
    let (_, dest) = parse_virtual_path(&output.to_string_lossy());
    let _guard = crate::metadata::sidecar::lock_sidecar(&dest).map_err(|e| e.to_string())?;
    // A normal save can change the source while this job waits for the output lock.
    ensure_rendered_eligible_with_context(&strict_json(source)?, source_image, ident, context)?;
    // The destination ownership check and write are one transaction with ordinary saves.
    if dest.exists() {
        let existing = strict_json(&dest)?;
        if source_edits.get("exif").is_none_or(Value::is_null)
            && let Some(exif) = existing.get("exif")
        {
            source_edits["exif"] = exif.clone();
        }
        if edit_hash(&existing) != edit_hash(&source_edits)
            && !previous.is_some_and(|r| edit_hash(&existing) == r.edits_hash)
        {
            return Err("Denoised output has independent edits; keeping them. Resolve those edits before synchronizing.".into());
        }
        crate::metadata::sidecar::preserve_sidecar_owned_fields(
            &existing,
            source_edits.as_object_mut().unwrap(),
        );
    }
    crate::library::file_ops::write_file_atomic_unmerged(
        &dest,
        &serde_json::to_vec_pretty(&source_edits).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    Ok(edit_hash(&source_edits))
}

fn record(sidecar: &Path, receipt: &Receipt) -> Result<(), String> {
    mutate(sidecar, |value| {
        let mut q = queue(value)?;
        q.as_object_mut().unwrap().remove("last_error");
        let rows = q["completed"].as_array_mut().unwrap();
        rows.retain(|row| row["key"] != receipt.key);
        rows.push(serde_json::to_value(receipt).map_err(|e| e.to_string())?);
        if rows.len() > 32 {
            rows.remove(0);
        }
        value["denoise"] = q;
        Ok(())
    })
}

#[derive(Default, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub completed: usize,
    pub skipped: usize,
    pub failed: usize,
    pub cancelled: bool,
    pub errors: Vec<String>,
    pub outputs: Vec<String>,
}

fn publish(
    output: DenoisedOutput,
    path: &Path,
    raw: bool,
    job: &DenoiseJob,
    before_publish: impl FnOnce(&str) -> Result<(), String>,
) -> Result<String, String> {
    let mut temp =
        tempfile::NamedTempFile::new_in(path.parent().unwrap()).map_err(|e| e.to_string())?;
    match output {
        DenoisedOutput::Raw(bytes) => temp.write_all(&bytes).map_err(|e| e.to_string())?,
        DenoisedOutput::Image(image) => {
            let (image, format) = if raw {
                (
                    DynamicImage::ImageRgb16(image.to_rgb16()),
                    ImageFormat::Tiff,
                )
            } else {
                (DynamicImage::ImageRgb8(image.to_rgb8()), ImageFormat::Png)
            };
            image
                .save_with_format(temp.path(), format)
                .map_err(|e| e.to_string())?;
        }
    }
    temp.as_file().sync_all().map_err(|e| e.to_string())?;
    job.check()?;
    let hash = hash_file(temp.path())?;
    before_publish(&hash)?;
    job.check()?;
    temp.persist_noclobber(path)
        .map_err(|e| format!("Cannot publish without overwriting {}: {e}", path.display()))?;
    Ok(hash)
}

fn identity(models: &DenoiseModels, options: &Options, settings: &Value) -> Value {
    let profiles = match models {
        DenoiseModels::Tree { sessions, .. } => sessions
            .iter()
            .map(|s| s.profile.clone())
            .collect::<Vec<_>>(),
        DenoiseModels::Okeinla(session) => vec![session.profile.clone()],
        DenoiseModels::LegacyAi(_) => vec![format!("CPU:{}", ort::info())],
        DenoiseModels::Basic => vec!["CPU".into()],
    };
    let model = match options.method.as_str() {
        "best" => crate::ai::tree_denoise::BEST.sha256,
        "fast" => crate::ai::tree_denoise::FAST.sha256,
        "okeinla" => crate::ai::okeinla_denoise::MODEL.sha256,
        "nind" => crate::ai::models::DENOISE_SHA256,
        _ => "builtin",
    };
    // Only Best/Fast depend on the tree pipeline. Other methods keep the value their receipts were
    // written with, so a tree pipeline bump does not re-queue photos denoised by NIND or BM3D.
    let tree_pipeline = match options.method.as_str() {
        "best" | "fast" => crate::ai::tree_denoise::PIPELINE,
        "okeinla" => crate::ai::okeinla_denoise::PIPELINE,
        _ => LEGACY_TREE_PIPELINE,
    };
    json!({ "pipeline":PIPELINE, "treePipeline":tree_pipeline, "method":options.method, "strength":if sensor_dng(Some(options.method.as_str())) {0.} else {options.strength}, "sharpen":options.sharpen, "model":model, "sharpenModel":options.sharpen.then_some(crate::ai::tree_denoise::SHARPEN.sha256), "runtime":profiles, "settings":settings })
}

fn processing_identity(settings: &crate::app::settings::AppSettings, options: &Options) -> Value {
    if sensor_dng(Some(options.method.as_str())) {
        return json!({});
    }
    // Whitelist processing controls; never persist library paths, terminal settings or credentials.
    json!({"rawHighlightCompression":settings.raw_highlight_compression.unwrap_or(2.5),
        "colorNR":settings.raw_preprocessing_color_nr.unwrap_or(0.5),
        "captureSharpening":settings.capture_sharpening.unwrap_or(100.0),
        "applyToNonRaws":settings.apply_preprocessing_to_non_raws.unwrap_or(false),
        "appleRaw9":settings.use_apple_raw9.unwrap_or(false),
        "baselineEnabled":settings.enable_baseline_exposure,"baselineExposure":settings.baseline_exposure,
        "highlightCompensation":settings.compensate_highlight_preservation,
        "toneOverride":settings.tonemapper_override_enabled.unwrap_or(false),
        "rawTone":settings.default_raw_tonemapper,"nonRawTone":settings.default_non_raw_tonemapper})
}

fn require_models(app: &AppHandle, options: &Options) -> Result<(), String> {
    use sha2::{Digest, Sha256};
    let mut wanted = Vec::new();
    match options.method.as_str() {
        "best" => wanted.push((
            crate::ai::tree_denoise::BEST.file,
            crate::ai::tree_denoise::BEST.sha256,
        )),
        "fast" => wanted.push((
            crate::ai::tree_denoise::FAST.file,
            crate::ai::tree_denoise::FAST.sha256,
        )),
        "okeinla" => wanted.push((
            crate::ai::okeinla_denoise::MODEL.file,
            crate::ai::okeinla_denoise::MODEL.sha256,
        )),
        "nind" => wanted.push((
            crate::ai::models::DENOISE_FILENAME,
            crate::ai::models::DENOISE_SHA256,
        )),
        _ => {}
    }
    if options.sharpen {
        wanted.push((
            crate::ai::tree_denoise::SHARPEN.file,
            crate::ai::tree_denoise::SHARPEN.sha256,
        ));
    }
    if wanted.is_empty() {
        return Ok(());
    }
    let dir = crate::ai::models::get_models_dir(app).map_err(|e| e.to_string())?;
    for (name, hash) in wanted {
        let mut f = File::open(dir.join(name)).map_err(|_| {
            format!(
                "Install the {name} model in the Denoise dialog before running an unattended queue"
            )
        })?;
        let mut digest = Sha256::new();
        let mut buffer = [0; 128 * 1024];
        loop {
            let n = f.read(&mut buffer).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            digest.update(&buffer[..n]);
        }
        if hex::encode(digest.finalize()) != hash {
            return Err(format!("Model checksum mismatch: {name}"));
        }
    }
    Ok(())
}

pub async fn run(
    job_id: u64,
    paths: Vec<String>,
    options: Options,
    app: AppHandle,
) -> Result<Summary, String> {
    let since = crate::library::rapidroom_moved_photos::now();
    let state = app.state::<AppState>();
    let Some(job) = state.denoise_jobs.start(job_id, Some(event_sink(&app))) else {
        return Ok(Summary {
            cancelled: true,
            ..Default::default()
        });
    };
    let outcome = async {
        let internal = options.internal()?;
        crate::library::file_ops::ensure_card_writable_for_paths(&paths)?;
        if paths.is_empty() {
            return Ok(Summary::default());
        }
        let frozen_settings = load_settings(app.clone())?;
        if frozen_settings.ai_provider.as_deref() == Some("ai-free")
            && matches!(
                options.method.as_str(),
                "best" | "fast" | "okeinla" | "nind"
            )
        {
            return Err("AI-Free mode allows only Basic or Apple RAW 9 denoise".into());
        }
        require_models(&app, &options)?;
        let models = match options.method.as_str() {
            "best" | "fast" => DenoiseModels::Tree {
                sessions: crate::ai::tree_denoise::cached_models(
                    &app,
                    &state,
                    options.method == "fast",
                    options.sharpen,
                    &job,
                )
                .await
                .map_err(|e| e.to_string())?,
                fast: options.method == "fast",
                sharpen: options.sharpen,
            },
            "okeinla" => DenoiseModels::Okeinla(
                crate::ai::okeinla_denoise::model(&app, &state, &job, false)
                    .await
                    .map_err(|e| e.to_string())?,
            ),
            "nind" => DenoiseModels::LegacyAi(
                crate::ai::models::cached_denoise_model(&app, &state.ai_state, &state.ai_init_lock)
                    .await
                    .map_err(|e| e.to_string())?,
            ),
            _ => DenoiseModels::Basic,
        };
        let settings = processing_identity(&frozen_settings, &options);
        let ident = identity(&models, &options, &settings);
        let app = app.clone();
        tokio::task::spawn_blocking(move || {
            #[cfg(unix)]
            unsafe {
                libc::setpriority(libc::PRIO_PROCESS, 0, 10);
            }
            let mut summary = Summary::default();
            for (index, path) in paths.iter().enumerate() {
                let now = since.path_now(path);
                if job.is_cancelled() {
                    summary.cancelled = true;
                    break;
                }
                job.emit(
                    "denoise-queue-progress",
                    json!({"current":index+1,"total":paths.len(),"path":path,"summary":summary}),
                );
                let run_now = |path: &str| {
                    let (source, _) = parse_virtual_path(path);
                    let recipe_context = if rendered_raw(&source, &ident) {
                        Some(RecipeContext::for_source(path, &frozen_settings)?)
                    } else {
                        None
                    };
                    run_item_with_context(
                        path,
                        &ident,
                        &job,
                        recipe_context.as_ref(),
                        |item_identity| {
                            let recipe = RenderedRecipe::load_with_context(
                                path,
                                item_identity,
                                recipe_context.as_ref(),
                            )?;
                            denoise_for_save(
                                path,
                                &internal,
                                &app,
                                models.clone(),
                                &job,
                                frozen_settings.clone(),
                                recipe.as_ref(),
                            )
                        },
                    )
                };
                let mut result = run_now(&now);
                // Renamed or moved meanwhile: the result belongs to the file under its new name.
                let renamed = since.path_now(path);
                if result.is_err() && renamed != now && !job.is_cancelled() {
                    result = run_now(&renamed);
                }
                match result {
                    Ok((output, skipped)) => {
                        if skipped {
                            summary.skipped += 1;
                        } else {
                            summary.completed += 1;
                        }
                        summary.outputs.push(output);
                    }
                    Err(e) if e == DENOISE_CANCELLED => {
                        summary.cancelled = true;
                        break;
                    }
                    Err(e) => {
                        summary.failed += 1;
                        let _ = since.write(path, |path| {
                            mutate(&parse_virtual_path(path).1, |v| {
                                let mut q = queue(v)?;
                                q["last_error"] =
                                    json!({"message":e,"at":chrono::Utc::now().to_rfc3339()});
                                v["denoise"] = q;
                                Ok(())
                            })
                        });
                        summary.errors.push(format!("{path}: {e}"));
                    }
                }
                job.emit(
                    "denoise-queue-progress",
                    json!({"current":index+1,"total":paths.len(),"path":path,"summary":summary}),
                );
            }
            summary
        })
        .await
        .map_err(|e| e.to_string())
    }
    .await;
    state.denoise_jobs.finish(job_id);
    match outcome {
        Err(error) if error == DENOISE_CANCELLED => Ok(Summary {
            cancelled: true,
            ..Default::default()
        }),
        other => other,
    }
}

struct SourceClaim(File, PathBuf);

impl Drop for SourceClaim {
    fn drop(&mut self) {
        // The marker file must not stay next to the photo: remove it while the lock is still held.
        let _ = fs::remove_file(&self.1);
        // A concurrent fork can briefly inherit the description even with CLOEXEC.
        let _ = self.0.unlock();
    }
}

/// The marker is deleted before its lock is released, so a queue that opened it just before that holds a lock
/// on a file nobody else will see: it only owns the photo if the path still names the file it locked.
#[cfg(unix)]
fn claim_is_current(claim: &File, path: &std::path::Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (claim.metadata(), fs::metadata(path)) {
        (Ok(held), Ok(named)) => held.dev() == named.dev() && held.ino() == named.ino(),
        _ => false,
    }
}

#[cfg(not(unix))]
fn claim_is_current(_claim: &File, _path: &std::path::Path) -> bool {
    true
}

#[cfg(test)]
fn run_item(
    path: &str,
    ident: &Value,
    job: &DenoiseJob,
    denoise: impl FnOnce(&Value) -> Result<DenoisedOutput, String>,
) -> Result<(String, bool), String> {
    run_item_with_context(path, ident, job, None, denoise)
}

fn run_item_with_context(
    path: &str,
    ident: &Value,
    job: &DenoiseJob,
    context: Option<&RecipeContext<'_>>,
    denoise: impl FnOnce(&Value) -> Result<DenoisedOutput, String>,
) -> Result<(String, bool), String> {
    let (source, sidecar) = parse_virtual_path(path);
    if source.is_symlink() {
        return Err(
            "Linked sources are not supported by the denoise queue; mark the original photo".into(),
        );
    }
    let source = fs::canonicalize(source).map_err(|e| e.to_string())?;
    // Lock the canonical source, independently of the short metadata lock.
    let claim_path = source.with_file_name(format!(
        ".{}.denoise-lock",
        source.file_name().unwrap().to_string_lossy()
    ));
    let claim = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&claim_path)
        .map_err(|e| e.to_string())?;
    claim
        .try_lock()
        .map_err(|_| "Source is already being denoised by another queue".to_string())?;
    if !claim_is_current(&claim, &claim_path) {
        return Err("Source is already being denoised by another queue".to_string());
    }
    let _claim = SourceClaim(claim, claim_path);
    let metadata = strict_json(&sidecar)?;
    let mut item_identity = ident.clone();
    if is_raw_file(&source) && ident["method"] == "nind" {
        item_identity["sourceBaselineEligible"] =
            source_baseline_eligible(&metadata["adjustments"]).into();
        item_identity["sourceExposurePolicy"] = nind_raw_defaults(&metadata["adjustments"]);
    }
    if rendered_raw(&source, ident) {
        item_identity["renderedSource"] = rendered_snapshot(&metadata, &source, context)?.identity;
    }
    let ident = &item_identity;
    ensure_rendered_eligible_with_context(&metadata, &source, ident, context)?;
    let q = queue(&metadata)?;
    if q["marked"] != true {
        return Err("Photo is no longer marked for denoise".into());
    }
    let source_hash = hash_file(&source)?;
    if context.is_some_and(|context| context.source_hash != source_hash) {
        return Err("Source changed while freezing camera metadata; run the queue again.".into());
    }
    let key =
        hash_value(&json!({"source":source_hash,"sidecar":sidecar.file_name(),"identity":ident}));
    let previous = q["completed"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| serde_json::from_value::<Receipt>(r.clone()).ok())
        .find(|r| r.key == key);
    if let Some(mut receipt) = previous.clone().filter(|r| receipt_valid(r, &sidecar)) {
        let output = safe_output(&sidecar, &receipt.output)?;
        receipt.edits_hash = save_result_edits_with_context(
            &sidecar,
            &source,
            &output,
            ident,
            Some(&receipt),
            context,
        )?;
        record(&sidecar, &receipt)?;
        return Ok((output.to_string_lossy().into_owned(), true));
    }
    let raw = is_raw_file(&source);
    if sensor_dng(ident["method"].as_str()) && !raw {
        return Err(
            "Best, Fast and Okeinla require a Bayer RAW source; choose another method for rendered photos"
                .into(),
        );
    }
    let ext = if sensor_dng(ident["method"].as_str()) {
        "dng"
    } else if raw {
        "tiff"
    } else {
        "png"
    };
    let output = source.with_file_name(format!(
        "{}_Denoised_{}.{}",
        source.file_name().unwrap().to_string_lossy(),
        key,
        ext
    ));
    let provenance = output.with_extension(format!("{ext}.rrqueue"));
    if output.exists() {
        let mut receipt: Receipt = serde_json::from_slice(
            &fs::read(&provenance).map_err(|_| "Unverified denoise output exists; keeping it")?,
        )
        .map_err(|e| e.to_string())?;
        if receipt.key != key || !receipt_valid(&receipt, &sidecar) {
            return Err(
                "Existing denoise output failed provenance/hash validation; keeping it".into(),
            );
        }
        receipt.edits_hash = save_result_edits_with_context(
            &sidecar,
            &source,
            &output,
            ident,
            Some(&receipt),
            context,
        )?;
        record(&sidecar, &receipt)?;
        return Ok((output.to_string_lossy().into_owned(), true));
    }
    let staged_receipt = fs::read(&provenance)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Receipt>(&bytes).ok())
        .filter(|r| r.key == key);
    job.check()?;
    let image = denoise(ident)?;
    job.check()?;
    if hash_file(&source)? != source_hash {
        return Err("Source changed during denoise; result discarded".into());
    }
    let mut committed = None;
    publish(image, &output, raw, job, |hash| {
        let edits_hash = save_result_edits_with_context(
            &sidecar,
            &source,
            &output,
            ident,
            previous.as_ref().or(staged_receipt.as_ref()),
            context,
        )?;
        let receipt = Receipt {
            key,
            source_hash,
            identity: ident.clone(),
            output: output.file_name().unwrap().to_string_lossy().into_owned(),
            output_hash: hash.into(),
            edits_hash,
            completed_at: chrono::Utc::now().to_rfc3339(),
        };
        crate::library::file_ops::write_file_atomic(
            &provenance,
            &serde_json::to_vec_pretty(&receipt).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        committed = Some(receipt);
        Ok(())
    })?;
    record(&sidecar, &committed.unwrap())?;
    Ok((output.to_string_lossy().into_owned(), false))
}

#[tauri::command]
pub async fn run_denoise_queue(
    job_id: u64,
    paths: Vec<String>,
    options: Options,
    app: AppHandle,
) -> Result<Summary, String> {
    run(job_id, paths, options, app).await
}

pub async fn headless(session: Cli, app: AppHandle) -> i32 {
    #[cfg(unix)]
    unsafe {
        libc::setpriority(libc::PRIO_PROCESS, 0, 10);
    }
    let Discovery { paths, skipped } = match discover(&session.folder, session.recursive) {
        Ok(found) => found,
        Err(e) => {
            cli_eprintln!("Denoise: {e}");
            return 1;
        }
    };
    cli_println!("Denoise: {} marked photos", paths.len());
    for problem in &skipped {
        cli_eprintln!("Denoise skipped: {problem}");
    }
    if session.dry_run {
        for p in paths {
            cli_println!("Marked: {p}");
        }
        return i32::from(!skipped.is_empty());
    }
    use tauri::Listener;
    let progress = app.listen("denoise-queue-progress", |event| {
        cli_println!("Denoise progress: {}", event.payload());
    });
    let job_id = app.state::<AppState>().denoise_jobs.create();
    let run = run(job_id, paths, session.options, app.clone());
    tokio::pin!(run);
    let result = tokio::select! {
        result = &mut run => result,
        signal = tokio::signal::ctrl_c() => {
            if signal.is_ok() { app.state::<AppState>().denoise_jobs.cancel(job_id); }
            run.await
        }
    };
    app.unlisten(progress);
    match result {
        Ok(s) => {
            for e in &s.errors {
                cli_eprintln!("Denoise error: {e}");
            }
            cli_println!(
                "Denoise: {} completed, {} skipped, {} failed{}",
                s.completed,
                s.skipped,
                s.failed,
                if s.cancelled { ", cancelled" } else { "" }
            );
            if s.cancelled {
                130
            } else if s.failed > 0 || !skipped.is_empty() {
                1
            } else {
                0
            }
        }
        Err(e) => {
            cli_eprintln!("Denoise failed: {e}");
            if e == DENOISE_CANCELLED { 130 } else { 1 }
        }
    }
}

#[tauri::command]
pub async fn denoise_queue_paths(folder: String, recursive: bool) -> Result<Discovery, String> {
    tokio::task::spawn_blocking(move || discover(&folder, recursive))
        .await
        .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> (tempfile::TempDir, String) {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("photo.png");
        DynamicImage::new_rgb8(8, 6).save(&source).unwrap();
        let path = source.to_string_lossy().into_owned();
        set_denoise_mark(vec![path.clone()], true).unwrap();
        let (_, sidecar) = parse_virtual_path(&path);
        mutate(&sidecar, |v| {
            v["adjustments"] = json!({"exposure":0.5,"crop":{"x":1,"y":1,"width":4,"height":3}});
            v["rating"] = 4.into();
            Ok(())
        })
        .unwrap();
        (dir, path)
    }
    fn output(_: &Value) -> Result<DenoisedOutput, String> {
        Ok(DenoisedOutput::Image(DynamicImage::new_rgb8(8, 6)))
    }
    fn ident() -> Value {
        json!({"method":"bm3d","pipeline":PIPELINE,"strength":15})
    }

    /// #1180: the crop was written first, so the other start values were left out.
    #[test]
    fn a_raw_cropped_in_the_camera_keeps_its_start_values_without_an_app() {
        use crate::decode::raw_processing::CAMERA_CROP;
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("a.ARW");
        fs::write(&raw, b"raw").unwrap();
        CAMERA_CROP.set(Some(crate::render::geometry::Crop {
            x: 392.0,
            y: 0.0,
            width: 6224.0,
            height: 4672.0,
        }));
        let snapshot = rendered_snapshot(&json!({}), &raw, None);
        CAMERA_CROP.set(None);
        let adjustments = snapshot.unwrap().adjustments;
        assert_eq!(adjustments["crop"]["width"], 6224.0);
        let start = crate::render::adjustment_utils::default_adjustments(&raw);
        for (key, value) in start.as_object().unwrap() {
            assert_eq!(&adjustments[key], value, "{key}");
        }
    }

    #[test]
    fn a_baked_queue_copy_takes_the_camera_match_of_its_recipe() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("photo.dng");
        fs::write(&source, crate::ai::denoise_preview::tests::original(1)).unwrap();
        let path = source.to_string_lossy().into_owned();
        set_denoise_mark(vec![path.clone()], true).unwrap();
        let (_, sidecar) = parse_virtual_path(&path);
        for (recipe, expected) in [
            (json!({"exposure": 0.5, "cameraMatch": true}), true),
            (json!({"exposure": 0.5, "cameraMatch": false}), false),
            (json!({"exposure": 0.5}), false),
        ] {
            mutate(&sidecar, |v| {
                v["adjustments"] = recipe.clone();
                v["denoise"]["completed"] = json!([]);
                Ok(())
            })
            .unwrap();
            let mut seen = None;
            run_item(&path, &ident(), &DenoiseJob::testing(), |identity| {
                let recipe = RenderedRecipe::load(&path, identity)?.unwrap();
                seen = Some(recipe.as_shot.camera_match.is_some());
                output(identity)
            })
            .unwrap();
            assert_eq!(seen, Some(expected), "{recipe}");
        }
    }

    #[test]
    fn interrupted_five_photo_queue_skips_finished_and_resumes_without_rewriting() {
        let dir = tempfile::tempdir().unwrap();
        let mut paths = Vec::new();
        for n in 0..5 {
            let source = dir.path().join(format!("photo{n}.png"));
            DynamicImage::new_rgb8(8, 6).save(&source).unwrap();
            paths.push(source.to_string_lossy().into_owned());
        }
        set_denoise_mark(paths.clone(), true).unwrap();
        let job = DenoiseJob::testing();
        let mut hashes = Vec::new();
        for path in &paths[..2] {
            let (out, skipped) = run_item(path, &ident(), &job, output).unwrap();
            assert!(!skipped);
            hashes.push(hash_file(Path::new(&out)).unwrap());
        }
        job.cancel_for_test();
        assert_eq!(
            run_item(&paths[2], &ident(), &job, output).unwrap_err(),
            DENOISE_CANCELLED
        );
        let job = DenoiseJob::testing();
        let mut calls = 0;
        for (n, path) in paths.iter().enumerate() {
            let (out, skipped) = run_item(path, &ident(), &job, |item_identity| {
                calls += 1;
                output(item_identity)
            })
            .unwrap();
            assert_eq!(skipped, n < 2);
            if n < 2 {
                assert_eq!(hash_file(Path::new(&out)).unwrap(), hashes[n]);
            }
        }
        assert_eq!(calls, 3);
        assert_eq!(
            discover(dir.path().to_str().unwrap(), false)
                .unwrap()
                .paths
                .len(),
            5
        );
    }

    #[test]
    fn one_bad_marked_entry_does_not_stop_the_other_marked_photos() {
        let dir = tempfile::tempdir().unwrap();
        let mut paths = Vec::new();
        for n in 0..5 {
            let source = dir.path().join(format!("photo{n}.png"));
            DynamicImage::new_rgb8(8, 6).save(&source).unwrap();
            paths.push(source.to_string_lossy().into_owned());
        }
        set_denoise_mark(paths.clone(), true).unwrap();
        let sidecar_of = |path: &str| parse_virtual_path(path).1;

        // photo1: sidecar damaged; photo3: photo gone but its sidecar remains.
        let damaged = sidecar_of(&paths[1]);
        let damaged_bytes = b"{\"adjustments\": ".to_vec();
        fs::write(&damaged, &damaged_bytes).unwrap();
        fs::remove_file(&paths[3]).unwrap();
        // photo4 has a sidecar from a newer schema: a denoise block with another version.
        let newer = sidecar_of(&paths[4]);
        let mut value: Value = serde_json::from_slice(&fs::read(&newer).unwrap()).unwrap();
        value["denoise"] = json!({"version": 99, "marked": true, "completed": []});
        fs::write(&newer, serde_json::to_vec_pretty(&value).unwrap()).unwrap();
        let newer_bytes = fs::read(&newer).unwrap();

        let found = discover(dir.path().to_str().unwrap(), false).unwrap();
        assert!(found.paths.contains(&paths[0]));
        assert!(found.paths.contains(&paths[2]));
        assert!(!found.paths.contains(&paths[1]));
        assert!(!found.paths.contains(&paths[3]));
        assert!(
            found
                .skipped
                .iter()
                .any(|m| m.contains("photo1.png.rrdata")),
            "{:?}",
            found.skipped
        );
        assert!(
            found
                .skipped
                .iter()
                .any(|m| m.contains("photo3.png.rrdata") && m.contains("Missing source")),
            "{:?}",
            found.skipped
        );

        assert_eq!(found.skipped.len(), 3, "{:?}", found.skipped);

        // The good photos still run, and nothing about the bad entries is touched.
        let job = DenoiseJob::testing();
        for path in &found.paths {
            let (out, skipped) = run_item(path, &ident(), &job, output).unwrap();
            assert!(!skipped && Path::new(&out).is_file());
        }
        assert_eq!(found.paths.len(), 2);
        assert_eq!(fs::read(&damaged).unwrap(), damaged_bytes);
        assert_eq!(fs::read(&newer).unwrap(), newer_bytes);
        assert!(sidecar_of(&paths[3]).exists());
    }

    #[test]
    fn an_unreadable_subfolder_is_reported_and_the_rest_still_found() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("photo.png");
        DynamicImage::new_rgb8(8, 6).save(&source).unwrap();
        let path = source.to_string_lossy().into_owned();
        set_denoise_mark(vec![path.clone()], true).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let locked = dir.path().join("locked");
            fs::create_dir(&locked).unwrap();
            fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
            let found = discover(dir.path().to_str().unwrap(), true);
            fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
            let found = found.unwrap();
            assert_eq!(found.paths, vec![path]);
            // Running as root can read the folder anyway.
            if unsafe { libc::geteuid() } != 0 {
                assert_eq!(found.skipped.len(), 1, "{:?}", found.skipped);
            }
        }
    }

    #[test]
    fn source_exif_stamp_is_not_copied_and_an_output_refresh_does_not_block_resync() {
        let (_dir, path) = fixture();
        let (_, sidecar) = parse_virtual_path(&path);
        let stamp = crate::metadata::exif_cache::get_file_stamp(Path::new(&path)).unwrap();
        mutate(&sidecar, |v| {
            v["exif"] = json!({"Make":"Canon"});
            v["exif_stamp"] = json!(stamp);
            Ok(())
        })
        .unwrap();
        let (out, _) = run_item(&path, &ident(), &DenoiseJob::testing(), output).unwrap();
        let (_, dest) = parse_virtual_path(&out);
        assert!(strict_json(&dest).unwrap().get("exif_stamp").is_none());
        let exif = crate::metadata::exif_processing::read_rrexif_sidecar(Path::new(&out)).unwrap();
        assert_eq!(exif["Make"], "Canon");

        // A refresh stamps the output; that is not an edit of the output.
        mutate(&dest, |v| {
            v["exif_stamp"] = json!([1, 2]);
            Ok(())
        })
        .unwrap();
        mutate(&sidecar, |v| {
            v["adjustments"]["exposure"] = 1.0.into();
            Ok(())
        })
        .unwrap();
        run_item(&path, &ident(), &DenoiseJob::testing(), output).unwrap();
        assert_eq!(strict_json(&dest).unwrap()["adjustments"]["exposure"], 1.0);
    }

    #[test]
    fn completion_preserves_latest_edits_and_queue_survives_stale_editor_write() {
        let (_dir, path) = fixture();
        let (_, sidecar) = parse_virtual_path(&path);
        let stale = fs::read(&sidecar).unwrap();
        let (out, _) = run_item(&path, &ident(), &DenoiseJob::testing(), output).unwrap();
        crate::library::file_ops::write_file_atomic(&sidecar, &stale).unwrap();
        assert_eq!(
            queue(&strict_json(&sidecar).unwrap()).unwrap()["completed"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        mutate(&sidecar, |v| {
            v["adjustments"]["exposure"] = 1.25.into();
            Ok(())
        })
        .unwrap();
        assert!(
            run_item(&path, &ident(), &DenoiseJob::testing(), |_| panic!(
                "must skip"
            ))
            .unwrap()
            .1
        );
        let (_, dest) = parse_virtual_path(&out);
        let saved = strict_json(&dest).unwrap();
        assert_eq!(saved["adjustments"]["exposure"], 1.25);
        assert_eq!(saved["rating"], 4);
        assert!(saved.get("denoise").is_none());
        mutate(&dest, |v| {
            v["adjustments"]["exposure"] = 3.into();
            Ok(())
        })
        .unwrap();
        assert!(
            run_item(&path, &ident(), &DenoiseJob::testing(), output)
                .unwrap_err()
                .contains("independent edits")
        );
        assert_eq!(strict_json(&dest).unwrap()["adjustments"]["exposure"], 3);
    }

    #[test]
    fn completed_source_claim_releases_an_inherited_file_description() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("claim");
        let file = File::create_new(&path).unwrap();
        file.lock().unwrap();
        let inherited = file.try_clone().unwrap();
        // Not the marker's path: this test reopens `path` after the claim is gone.
        let claim = SourceClaim(file, dir.path().join("no-marker"));
        drop(claim);
        let contender = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        contender
            .try_lock()
            .expect("completed claim must not survive in an inherited description");
        contender.unlock().unwrap();
        drop(inherited);
    }

    #[test]
    fn recovery_relinks_published_output_after_source_receipt_was_not_committed() {
        let (_dir, path) = fixture();
        let (_, sidecar) = parse_virtual_path(&path);
        let (out, _) = run_item(&path, &ident(), &DenoiseJob::testing(), output).unwrap();
        mutate(&sidecar, |v| {
            v["denoise"]["completed"] = json!([]);
            Ok(())
        })
        .unwrap();
        let (recovered, skipped) = run_item(&path, &ident(), &DenoiseJob::testing(), |_| {
            panic!("must recover")
        })
        .unwrap();
        assert_eq!(recovered, out);
        assert!(skipped);
        assert_eq!(
            queue(&strict_json(&sidecar).unwrap()).unwrap()["completed"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        fs::write(&out, b"tampered").unwrap();
        assert!(
            run_item(&path, &ident(), &DenoiseJob::testing(), output)
                .unwrap_err()
                .contains("validation")
        );
        assert_eq!(fs::read(out).unwrap(), b"tampered");
    }

    #[test]
    fn no_lock_marker_is_left_next_to_the_photo() {
        let (dir, path) = fixture();
        let job = DenoiseJob::testing();
        let leftovers = || {
            fs::read_dir(dir.path())
                .unwrap()
                .filter_map(|entry| entry.ok())
                .filter(|entry| {
                    entry
                        .file_name()
                        .to_string_lossy()
                        .ends_with(".denoise-lock")
                })
                .count()
        };
        run_item(&path, &ident(), &job, output).unwrap();
        assert_eq!(leftovers(), 0, "after a processed item");
        // Skipped (already done) and failing items leave nothing behind either.
        run_item(&path, &ident(), &job, output).unwrap();
        assert_eq!(leftovers(), 0, "after a skipped item");
        let mut changed = ident();
        changed["strength"] = 30.into();
        run_item(&path, &changed, &job, |_| Err("boom".to_string())).unwrap_err();
        assert_eq!(leftovers(), 0, "after a failed item");
    }

    #[test]
    fn options_source_changes_missing_outputs_and_concurrent_claims_are_not_skipped() {
        let (_dir, path) = fixture();
        let job = DenoiseJob::testing();
        let (first, _) = run_item(&path, &ident(), &job, output).unwrap();
        let mut changed = ident();
        changed["strength"] = 30.into();
        let (second, skip) = run_item(&path, &changed, &job, output).unwrap();
        assert!(!skip);
        assert_ne!(first, second);
        fs::remove_file(&second).unwrap();
        assert!(!run_item(&path, &changed, &job, output).unwrap().1);
        fs::write(&path, b"changed source").unwrap();
        assert!(!run_item(&path, &ident(), &job, output).unwrap().1);
        let source = fs::canonicalize(&path).unwrap();
        let name = format!(
            ".{}.denoise-lock",
            source.file_name().unwrap().to_str().unwrap()
        );
        let claim = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(source.with_file_name(name))
            .unwrap();
        claim.lock().unwrap();
        assert!(
            run_item(&path, &ident(), &job, |_| panic!("must not run"))
                .unwrap_err()
                .contains("another queue")
        );
    }

    #[test]
    fn corrupt_sidecar_and_changing_source_do_not_publish_or_erase_edits() {
        let (dir, path) = fixture();
        let (_, sidecar) = parse_virtual_path(&path);
        let error = run_item(&path, &ident(), &DenoiseJob::testing(), |item_identity| {
            fs::write(&path, b"changed").unwrap();
            output(item_identity)
        })
        .unwrap_err();
        assert!(error.contains("Source changed"));
        assert!(!fs::read_dir(dir.path()).unwrap().any(|e| {
            e.unwrap()
                .file_name()
                .to_string_lossy()
                .contains("_Denoised_")
        }));
        fs::write(&sidecar, b"broken json").unwrap();
        assert!(set_denoise_mark(vec![path.clone()], false).is_err());
        assert_eq!(fs::read(&sidecar).unwrap(), b"broken json");
        let malformed = json!({"version":1,"rating":4,"adjustments":["invalid"]}).to_string();
        fs::write(&sidecar, &malformed).unwrap();
        assert!(set_denoise_mark(vec![path], false).is_err());
        assert_eq!(fs::read_to_string(sidecar).unwrap(), malformed);
    }

    #[test]
    fn queue_preset_framing_and_stale_saves_share_one_destination_transaction() {
        let (_dir, path) = fixture();
        let (_, sidecar) = parse_virtual_path(&path);
        let (out, _) = run_item(&path, &ident(), &DenoiseJob::testing(), output).unwrap();
        let (_, destination) = parse_virtual_path(&out);
        let stale = strict_json(&sidecar).unwrap();
        let start = std::sync::Barrier::new(4);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                start.wait();
                for revision in 0..12 {
                    crate::metadata::sidecar::update_applied_preset(
                        &sidecar,
                        json!({"id":"source", "revision":revision}),
                    )
                    .unwrap();
                }
            });
            scope.spawn(|| {
                start.wait();
                for revision in 0..12 {
                    crate::metadata::sidecar::update_export_framing(&sidecar, |_| {
                        Ok(json!({"instagram":{"revision":revision}}))
                    })
                    .unwrap();
                }
            });
            scope.spawn(|| {
                start.wait();
                for revision in 0..12 {
                    set_denoise_mark(vec![path.clone()], revision % 2 == 1).unwrap();
                }
            });
            start.wait();
            for _ in 0..12 {
                crate::library::file_ops::write_file_atomic(
                    &sidecar,
                    &serde_json::to_vec(&stale).unwrap(),
                )
                .unwrap();
            }
        });
        let saved = strict_json(&sidecar).unwrap();
        assert_eq!(saved["appliedPreset"]["revision"], 11);
        assert_eq!(saved["exportFraming"]["instagram"]["revision"], 11);
        assert_eq!(saved["denoise"]["marked"], true);
        assert_eq!(saved["denoise"]["completed"].as_array().unwrap().len(), 1);
        assert_eq!(saved["adjustments"], stale["adjustments"]);

        // A derived photo's framing/preset belong to that destination. Queue
        // resynchronization may update source edits but cannot undo those choices.
        crate::metadata::sidecar::update_applied_preset(&destination, Value::Null).unwrap();
        crate::metadata::sidecar::update_export_framing(&destination, |_| Ok(Value::Null)).unwrap();
        set_denoise_mark(vec![out.clone()], true).unwrap();
        mutate(&sidecar, |v| {
            v["adjustments"]["exposure"] = 1.25.into();
            Ok(())
        })
        .unwrap();
        assert!(
            run_item(&path, &ident(), &DenoiseJob::testing(), |_| panic!(
                "already denoised"
            ))
            .unwrap()
            .1
        );
        let target = strict_json(&destination).unwrap();
        assert_eq!(target["adjustments"]["exposure"], 1.25);
        assert_eq!(target.get("appliedPreset"), Some(&Value::Null));
        assert_eq!(target.get("exportFraming"), Some(&Value::Null));
        assert_eq!(target["denoise"]["marked"], true);
        assert!(
            target["denoise"]["completed"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        crate::library::file_ops::write_file_atomic(
            &destination,
            &serde_json::to_vec(&saved).unwrap(),
        )
        .unwrap();
        let target = strict_json(&destination).unwrap();
        assert_eq!(target.get("appliedPreset"), Some(&Value::Null));
        assert_eq!(target.get("exportFraming"), Some(&Value::Null));
        assert!(
            target["denoise"]["completed"]
                .as_array()
                .unwrap()
                .is_empty()
        );

        let ordinary = destination.with_file_name("legacy.RRDATA");
        let bytes = b"{ \"adjustments\": null, \"rating\": 2 }\n";
        crate::library::file_ops::write_file_atomic(&ordinary, bytes).unwrap();
        assert_eq!(fs::read(&ordinary).unwrap(), bytes);
        crate::library::file_ops::write_file_atomic(&ordinary, b"older non-JSON sidecar").unwrap();
        assert_eq!(fs::read(ordinary).unwrap(), b"older non-JSON sidecar");
    }

    #[test]
    fn queued_and_legacy_outputs_do_not_inherit_source_stack_membership() {
        let (_dir, path) = fixture();
        let (_, sidecar) = parse_virtual_path(&path);
        mutate(&sidecar, |v| {
            v["stack"] = json!({"id":"source-burst","position":0});
            Ok(())
        })
        .unwrap();
        let before = fs::read(&sidecar).unwrap();
        run_item(&path, &ident(), &DenoiseJob::testing(), output).unwrap();
        let receipt = queue(&strict_json(&sidecar).unwrap()).unwrap()["completed"][0].clone();
        let dest = safe_output(&sidecar, receipt["output"].as_str().unwrap()).unwrap();
        let (_, dest_sidecar) = parse_virtual_path(&dest.to_string_lossy());
        assert!(strict_json(&dest_sidecar).unwrap().get("stack").is_none());
        let legacy = sidecar.with_file_name("legacy.tiff.rrdata");
        copy_denoised_sidecar(&sidecar, &legacy).unwrap();
        assert!(strict_json(&legacy).unwrap().get("stack").is_none());
        let source: Value = serde_json::from_slice(&before).unwrap();
        assert_eq!(strict_json(&sidecar).unwrap()["stack"], source["stack"]);
        mutate(&legacy, |v| {
            v["stack"] = json!({"id":"output-stack","position":2});
            Ok(())
        })
        .unwrap();
        copy_denoised_sidecar(&sidecar, &legacy).unwrap();
        assert_eq!(strict_json(&legacy).unwrap()["stack"]["id"], "output-stack");
    }

    #[test]
    fn legacy_save_and_batch_do_not_inherit_the_source_queue_ownership() {
        let (_dir, path) = fixture();
        let identity = ident();
        let (_, source_sidecar) = parse_virtual_path(&path);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&source_sidecar, fs::Permissions::from_mode(0o600)).unwrap();
        }
        run_item(&path, &identity, &DenoiseJob::testing(), output).unwrap();
        let results = run_batch(&DenoiseJob::testing(), std::slice::from_ref(&path), |_| {
            output(&identity)
        });
        assert_eq!(results.len(), 1);
        let (_, dest) = parse_virtual_path(&results[0]);
        assert!(strict_json(&dest).unwrap().get("denoise").is_none());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&dest).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        assert_eq!(
            discover(Path::new(&path).parent().unwrap().to_str().unwrap(), false)
                .unwrap()
                .paths,
            vec![path.clone()]
        );
        set_denoise_mark(results, true).unwrap();
        mutate(&source_sidecar, |v| {
            v["adjustments"]["exposure"] = 1.25.into();
            Ok(())
        })
        .unwrap();
        copy_denoised_sidecar(&source_sidecar, &dest).unwrap();
        let target = strict_json(&dest).unwrap();
        assert_eq!(target["adjustments"]["exposure"], 1.25);
        let ownership = queue(&target).unwrap();
        assert_eq!(ownership["marked"], true);
        assert_eq!(ownership["completed"].as_array().unwrap().len(), 0);
        assert_eq!(
            queue(&strict_json(&source_sidecar).unwrap()).unwrap()["completed"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn nind_queue_baseline_matches_source_defaults_with_actual_exposure_and_highlight_options() {
        let mut settings = crate::app::settings::AppSettings {
            enable_baseline_exposure: true,
            baseline_exposure: 1.,
            ..Default::default()
        };
        let shot = crate::decode::as_shot::AsShot {
            white_balance: crate::decode::white_balance::WhiteBalance::reference(),
            exposure: crate::decode::baseline_exposure::RawExposure {
                scene_referred: true,
                dng_baseline: Some(0.58),
                highlight_preservation: 2.,
                camera_baseline: Some(0.35),
            },
            source_peak: 1.0,
            camera_match: None,
            camera: None,
        };
        for compensate in [false, true] {
            settings.compensate_highlight_preservation = compensate;
            let render = crate::render::options::resolve_render_options(&settings, true);
            for source in [
                Value::Null,
                json!({}),
                json!({"baselineExposure":false,"exposure":0}),
                json!({"baselineExposure":true}),
                json!({"baselineExposure":true,"cameraExposureCompensation":true}),
                json!({"baselineExposure":true,"cameraExposureCompensation":false}),
            ] {
                let prepared = nind_raw_defaults(&source);
                let expected = crate::render::uniforms::get_all_adjustments_from_json(
                    &source, true, shot, render,
                );
                let actual = crate::render::uniforms::get_all_adjustments_from_json(
                    &prepared, true, shot, render,
                );
                assert_eq!(bytemuck::bytes_of(&actual), bytemuck::bytes_of(&expected));
            }
            let legacy = crate::render::uniforms::get_all_adjustments_from_json(
                &json!({}),
                true,
                shot,
                render,
            );
            let fresh = crate::render::uniforms::get_all_adjustments_from_json(
                &nind_raw_defaults(&Value::Null),
                true,
                shot,
                render,
            );
            let expected_camera_ev = 0.35 + if compensate { 2.0 } else { 0.0 };
            assert!(
                (fresh.global.exposure - legacy.global.exposure - expected_camera_ev).abs() < 1e-6
            );
        }
        let mut metadata =
            serde_json::to_value(crate::metadata::sidecar::ImageMetadata::default()).unwrap();
        metadata["adjustments"] = json!({"baselineExposure":false});
        let identity = json!({"method":"nind","sourceBaselineEligible":true});
        assert!(
            ensure_rendered_eligible(&metadata, Path::new("photo.ARW"), &identity)
                .unwrap_err()
                .contains("Source baseline setting changed")
        );
    }

    #[test]
    fn nind_queue_keys_and_publication_follow_the_selected_copy_camera_policy() {
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("photo.ARW");
        fs::write(&raw, b"unchanged RAW fixture").unwrap();
        let selected = format!("{}?vc=a1b2c3", raw.display());
        let (_, sidecar) = parse_virtual_path(&selected);
        set_denoise_mark(vec![selected.clone()], true).unwrap();
        let identity = json!({"method":"nind","pipeline":PIPELINE});
        let mut outputs = Vec::new();
        for camera in [false, true] {
            mutate(&sidecar, |metadata| {
                metadata["adjustments"] = json!({
                    "baselineExposure":true,"cameraExposureCompensation":camera
                });
                Ok(())
            })
            .unwrap();
            let (path, skipped) =
                run_item(&selected, &identity, &DenoiseJob::testing(), |frozen| {
                    assert_eq!(
                        frozen["sourceExposurePolicy"]["cameraExposureCompensation"],
                        camera
                    );
                    output(frozen)
                })
                .unwrap();
            assert!(!skipped);
            assert!(
                run_item(&selected, &identity, &DenoiseJob::testing(), |_| panic!(
                    "must reuse identical policy"
                ))
                .unwrap()
                .1
            );
            outputs.push(path);
        }
        assert_ne!(outputs[0], outputs[1]);
        assert_eq!(fs::read(&raw).unwrap(), b"unchanged RAW fixture");
        let error = run_item(
            &selected,
            &json!({"method":"nind","pipeline":"new-attempt"}),
            &DenoiseJob::testing(),
            |frozen| {
                mutate(&sidecar, |metadata| {
                    metadata["adjustments"]["cameraExposureCompensation"] = false.into();
                    Ok(())
                })?;
                output(frozen)
            },
        )
        .unwrap_err();
        assert!(error.contains("Source exposure policy changed"));
    }

    #[test]
    fn queue_strength_uses_the_existing_unit_interval_contract() {
        for method in ["nind", "bm3d"] {
            let options = Options {
                method: method.into(),
                strength: 50.,
                sharpen: false,
            };
            assert_eq!(options.internal().unwrap().intensity, 0.5);
        }
        assert_eq!(Options::default().internal().unwrap().intensity, 1.0);
    }

    #[test]
    fn rendered_raw_refuses_agx_wb_offsets_and_crops_while_sensor_dng_retains_them() {
        let source = Path::new("photo.ARW");
        let mut metadata =
            serde_json::to_value(crate::metadata::sidecar::ImageMetadata::default()).unwrap();
        for adjustment in [
            json!({"toneMapper":"agx"}),
            json!({"whiteBalance":{"temperature":4300,"tint":12}}),
            json!({"temperature":10,"tint":-5}),
            json!({"crop":{"unit":"%","x":0,"y":0,"width":80,"height":80}}),
        ] {
            metadata["adjustments"] = adjustment;
            assert!(
                ensure_rendered_eligible(&metadata, source, &ident())
                    .unwrap_err()
                    .contains("Edited photo")
            );
            assert!(ensure_rendered_eligible(&metadata, source, &json!({"method":"fast"})).is_ok());
        }
        metadata["adjustments"] = crate::render::adjustment_utils::default_adjustments(source);
        assert!(ensure_rendered_eligible(&metadata, source, &ident()).is_ok());
        assert!(
            ensure_rendered_eligible(
                &metadata,
                source,
                &json!({"method":"nind","settings":{"toneOverride":true,"nonRawTone":"agx"}})
            )
            .is_err()
        );
    }

    #[test]
    fn unedited_raw_projects_only_neutral_nonraw_defaults_onto_tiff() {
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("photo.ARW");
        fs::write(&raw, b"fixture").unwrap();
        let (_, sidecar) = parse_virtual_path(&raw.to_string_lossy());
        set_denoise_mark(vec![raw.to_string_lossy().into_owned()], true).unwrap();
        mutate(&sidecar, |v| {
            v["adjustments"] = crate::render::adjustment_utils::default_adjustments(&raw);
            v["exif"] = json!({"Orientation":"8"});
            Ok(())
        })
        .unwrap();
        let output = dir.path().join("photo.tiff");
        save_result_edits(&sidecar, &raw, &output, &ident(), None).unwrap();
        let (_, dest) = parse_virtual_path(&output.to_string_lossy());
        let metadata = strict_json(&dest).unwrap();
        assert_eq!(
            metadata["adjustments"],
            json!({"toneMapper":"basic","baselineExposure":false})
        );
        assert_eq!(metadata["exif"]["Orientation"], "1");
        let all = crate::render::uniforms::get_all_adjustments_from_json(
            &metadata["adjustments"],
            false,
            crate::decode::as_shot::AsShot::reference(),
            crate::render::options::RenderOptions::default(),
        );
        assert_eq!(all.global.tonemapper_mode, 0);
    }

    #[test]
    fn baked_raw_sidecars_recover_and_key_edits_and_actual_lut_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("recipe.ARW");
        // This exercises the publication/sidecar protocol; native checks supply real RAWs.
        fs::write(&raw, b"queue protocol source").unwrap();
        let path = raw.to_string_lossy().into_owned();
        let lut = dir.path().join("source.cube");
        let cube = "LUT_3D_SIZE 2\n0 0 0\n1 0 0\n0 1 0\n1 1 0\n0 0 1\n1 0 1\n0 1 1\n1 1 1\n";
        fs::write(&lut, cube).unwrap();
        let (_, sidecar) = parse_virtual_path(&path);
        set_denoise_mark(vec![path.clone()], true).unwrap();
        let adjustments = json!({"toneMapper":"agx","whiteBalance":{"temperature":4300,"tint":12},
            "temperature":10,"tint":-5,"exposure":0.75,
            "crop":{"unit":"%","x":0,"y":0,"width":80,"height":80},"lutPath":lut});
        mutate(&sidecar, |v| {
            v["adjustments"] = adjustments.clone();
            v["rating"] = 2.into();
            v["appliedPreset"] = json!({"id":"source-preset"});
            v["exportFraming"] = json!({"ratio":"4:5"});
            Ok(())
        })
        .unwrap();
        let (first, skipped) = run_item(&path, &ident(), &DenoiseJob::testing(), |identity| {
            let recipe = RenderedRecipe::load(&path, identity)?.unwrap();
            assert_eq!(recipe.snapshot.adjustments, adjustments);
            assert_eq!(recipe.lut.unwrap().size, 2);
            output(identity)
        })
        .unwrap();
        assert!(!skipped);
        let first_hash = hash_file(Path::new(&first)).unwrap();
        let source = strict_json(&sidecar).unwrap();
        assert_eq!(source["adjustments"], adjustments);
        assert_eq!(source["appliedPreset"]["id"], "source-preset");
        assert_eq!(source["exportFraming"]["ratio"], "4:5");
        let original_recipe =
            source["denoise"]["completed"][0]["identity"]["renderedSource"].clone();
        assert!(!original_recipe.is_null());
        let (_, result_sidecar) = parse_virtual_path(&first);
        assert!(strict_json(&result_sidecar).unwrap()["appliedPreset"].is_null());
        assert!(strict_json(&result_sidecar).unwrap()["exportFraming"].is_null());
        assert_eq!(
            strict_json(&result_sidecar).unwrap()["adjustments"],
            json!({"toneMapper":"basic","baselineExposure":false})
        );

        // Simulate a crash after durable image/provenance publication, before completion.
        mutate(&sidecar, |v| {
            v["denoise"]["completed"] = json!([]);
            v["rating"] = 5.into();
            Ok(())
        })
        .unwrap();
        let (recovered, skipped) = run_item(&path, &ident(), &DenoiseJob::testing(), |_| {
            panic!("must recover without inference")
        })
        .unwrap();
        assert!(skipped);
        assert_eq!(recovered, first);
        assert_eq!(hash_file(Path::new(&first)).unwrap(), first_hash);
        assert_eq!(strict_json(&result_sidecar).unwrap()["rating"], 5);

        mutate(&sidecar, |v| {
            v["adjustments"]["exposure"] = 1.25.into();
            Ok(())
        })
        .unwrap();
        let (second, skipped) = run_item(&path, &ident(), &DenoiseJob::testing(), output).unwrap();
        assert!(!skipped);
        assert_ne!(first, second);

        // Same pathname, byte count and timestamp, different external asset contents.
        let time = fs::metadata(&lut).unwrap().modified().unwrap();
        fs::write(&lut, cube.replacen("0 0 0", "1 0 0", 1)).unwrap();
        fs::set_times(&lut, fs::FileTimes::new().set_modified(time)).unwrap();
        let (third, skipped) = run_item(&path, &ident(), &DenoiseJob::testing(), |identity| {
            let recipe = RenderedRecipe::load(&path, identity)?.unwrap();
            assert_eq!(recipe.lut.unwrap().data[0], 1.0);
            output(identity)
        })
        .unwrap();
        assert!(!skipped);
        assert_ne!(second, third);
        assert_eq!(hash_file(Path::new(&first)).unwrap(), first_hash);
        let (_, target) = parse_virtual_path(&third);
        mutate(&target, |v| {
            v["adjustments"]["exposure"] = 2.0.into();
            Ok(())
        })
        .unwrap();
        let independent = fs::read(&target).unwrap();
        assert!(
            run_item(&path, &ident(), &DenoiseJob::testing(), |_| panic!(
                "must reuse"
            ))
            .unwrap_err()
            .contains("independent edits")
        );
        assert_eq!(fs::read(target).unwrap(), independent);
    }

    #[test]
    fn baked_gpu_limit_uses_effective_crop_and_keeps_failed_photos_unpublished() {
        let dir = tempfile::tempdir().unwrap();
        let base = DynamicImage::new_rgb8(64, 48);
        // Synthetic RAW placeholders exercise real transforms, sidecars and publication,
        // without claiming to execute GPU rendering or model inference.
        let cases = [
            ("oversize", json!({"exposure":0.5}), None),
            (
                "boundary",
                json!({"crop":{"x":4,"y":3,"width":32,"height":32}}),
                Some((32, 32)),
            ),
            (
                "height",
                json!({"crop":{"x":4,"y":3,"width":32,"height":33}}),
                None,
            ),
            (
                "later",
                json!({"crop":{"x":4,"y":3,"width":16,"height":16}}),
                Some((16, 16)),
            ),
        ];
        let mut successes = 0;
        let mut failures = 0;
        for (name, adjustments, expected) in cases {
            let raw = dir.path().join(format!("{name}.ARW"));
            fs::write(&raw, b"queue protocol source").unwrap();
            let path = raw.to_string_lossy().into_owned();
            set_denoise_mark(vec![path.clone()], true).unwrap();
            let (_, sidecar) = parse_virtual_path(&path);
            mutate(&sidecar, |v| {
                v["adjustments"] = adjustments.clone();
                Ok(())
            })
            .unwrap();
            let result = run_item(&path, &ident(), &DenoiseJob::testing(), |identity| {
                let recipe = RenderedRecipe::load(&path, identity)?.unwrap();
                let (view, _) = crate::export::prepare_source_view(
                    &base,
                    "",
                    &recipe.snapshot.adjustments,
                    Some(32),
                )?;
                Ok(DenoisedOutput::Image(view.into_owned()))
            });
            let metadata = strict_json(&sidecar).unwrap();
            assert_eq!(metadata["adjustments"], adjustments);
            if let Some(dimensions) = expected {
                let (output, skipped) = result.unwrap();
                assert!(!skipped);
                assert_eq!(image::image_dimensions(&output).unwrap(), dimensions);
                assert_eq!(
                    queue(&metadata).unwrap()["completed"]
                        .as_array()
                        .unwrap()
                        .len(),
                    1
                );
                successes += 1;
            } else {
                let error = result.unwrap_err();
                assert!(error.contains("exceeds GPU image limit 32"), "{error}");
                assert!(
                    queue(&metadata).unwrap()["completed"]
                        .as_array()
                        .unwrap()
                        .is_empty()
                );
                assert!(queue(&metadata).unwrap()["marked"].as_bool().unwrap());
                assert!(!fs::read_dir(dir.path()).unwrap().any(|p| {
                    p.unwrap()
                        .file_name()
                        .to_string_lossy()
                        .starts_with(&format!("{name}.ARW_Denoised_"))
                }));
                failures += 1;
            }
        }
        assert_eq!((successes, failures), (2, 2));
        // Ordinary export retains its previous oversized fallback behavior.
        let (ordinary, _) =
            crate::export::prepare_source_view(&base, "", &json!({"exposure":0.5}), None).unwrap();
        assert_eq!(ordinary.dimensions(), (64, 48));
    }

    #[test]
    fn changed_baked_recipe_or_asset_is_rejected_before_publication() {
        for change_asset in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let raw = dir.path().join("changing.ARW");
            fs::write(&raw, b"queue protocol source").unwrap();
            let path = raw.to_string_lossy().into_owned();
            let (_, sidecar) = parse_virtual_path(&path);
            let lut = dir.path().join("source.cube");
            fs::write(&lut, "original asset").unwrap();
            set_denoise_mark(vec![path.clone()], true).unwrap();
            mutate(&sidecar, |v| {
                v["adjustments"] = json!({"lutPath":lut,"exposure":0.5});
                Ok(())
            })
            .unwrap();
            let error = run_item(&path, &ident(), &DenoiseJob::testing(), |identity| {
                if change_asset {
                    fs::write(&lut, "modified asset").unwrap();
                } else {
                    mutate(&sidecar, |v| {
                        v["adjustments"]["exposure"] = 1.0.into();
                        Ok(())
                    })
                    .unwrap();
                }
                output(identity)
            })
            .unwrap_err();
            assert!(error.contains("Source recipe or LUT changed"), "{error}");
            assert!(!fs::read_dir(dir.path()).unwrap().any(|p| {
                p.unwrap()
                    .file_name()
                    .to_string_lossy()
                    .contains("_Denoised_")
            }));
            assert!(
                queue(&strict_json(&sidecar).unwrap()).unwrap()["completed"]
                    .as_array()
                    .unwrap()
                    .is_empty()
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn waiting_output_sync_checks_user_edits_after_acquiring_the_destination_lock() {
        use std::os::unix::fs::MetadataExt;
        let (_dir, path) = fixture();
        let (_, sidecar) = parse_virtual_path(&path);
        let ident = ident();
        let (out, _) = run_item(&path, &ident, &DenoiseJob::testing(), output).unwrap();
        let (_, dest) = parse_virtual_path(&out);
        let receipt: Receipt = serde_json::from_value(
            queue(&strict_json(&sidecar).unwrap()).unwrap()["completed"][0].clone(),
        )
        .unwrap();
        mutate(&sidecar, |v| {
            v["adjustments"]["exposure"] = 1.25.into();
            Ok(())
        })
        .unwrap();
        let guard = crate::metadata::sidecar::lock_sidecar_as_external_writer(&dest).unwrap();
        let inode = guard.metadata().unwrap().ino();
        let source = PathBuf::from(path);
        let output = PathBuf::from(out);
        let worker = std::thread::spawn(move || {
            save_result_edits(&sidecar, &source, &output, &ident, Some(&receipt))
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut blocked = false;
        while std::time::Instant::now() < deadline {
            let locks = fs::read_to_string("/proc/locks").unwrap();
            if locks
                .lines()
                .any(|line| line.contains("->") && line.contains(&format!(":{inode} ")))
            {
                blocked = true;
                break;
            }
            std::thread::yield_now();
        }
        let mut user = strict_json(&dest).unwrap();
        user["adjustments"]["exposure"] = 3.into();
        crate::library::file_ops::write_file_atomic_unmerged(
            &dest,
            &serde_json::to_vec(&user).unwrap(),
        )
        .unwrap();
        drop(guard);
        let outcome = worker.join().unwrap();
        assert!(blocked, "queue did not block on the held destination lock");
        assert!(outcome.unwrap_err().contains("independent edits"));
        assert_eq!(strict_json(&dest).unwrap()["adjustments"]["exposure"], 3);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn resolved_recipe_publication_completes_after_destination_lock_release() {
        let dir = tempfile::tempdir().unwrap();
        let log_path = dir.path().join("child.log");
        let log = fs::File::create(&log_path).unwrap();
        // A regressed WRITE reentry must never keep the suite's own global
        // mutex locked. Only this owned child contains the actual lock probe.
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "ai::denoising::queue::tests::resolved_recipe_publication_child",
                "--ignored",
                "--nocapture",
            ])
            .env("RAPIDROOM_RECIPE_LOCK_TEST_DIR", dir.path())
            .stdin(std::process::Stdio::null())
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .unwrap();
        let child_pid = child.id();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(
                    status.success(),
                    "child {child_pid}: {}",
                    fs::read_to_string(&log_path).unwrap()
                );
                assert!(
                    dir.path().join("recipe-assertions-complete").is_file(),
                    "child did not execute the recipe assertions"
                );
                break;
            }
            if std::time::Instant::now() >= deadline {
                // The handle and PID were captured at spawn; never select a
                // process by name or search, and reap it before fixture cleanup.
                let _ = child.kill();
                child.wait().unwrap();
                panic!(
                    "recipe lock child {child_pid} exceeded 15 seconds: {}",
                    fs::read_to_string(&log_path).unwrap()
                );
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "Subprocess-only recipe lock probe, run by the bounded parent test"]
    fn resolved_recipe_publication_child() {
        use std::os::unix::fs::MetadataExt;
        let dir = PathBuf::from(
            std::env::var_os("RAPIDROOM_RECIPE_LOCK_TEST_DIR")
                .expect("owned subprocess fixture directory"),
        );
        let raw = dir.join("context.ARW");
        // Real sidecar/lock/publication protocol; camera bytes are synthetic here.
        fs::write(&raw, b"context protocol RAW").unwrap();
        let path = raw.to_string_lossy().into_owned();
        set_denoise_mark(vec![path.clone()], true).unwrap();
        let (_, sidecar) = parse_virtual_path(&path);
        let exif = std::collections::HashMap::from([("Make".into(), "SONY".into())]);
        mutate(&sidecar, |metadata| {
            metadata["adjustments"] =
                json!({"lensCorrectionMode":"auto", "cameraLensCorrectionVersion":1});
            metadata["exif"] = json!(exif);
            Ok(())
        })
        .unwrap();
        let settings = crate::app::settings::AppSettings::default();
        let context = RecipeContext {
            settings: &settings,
            lens_db: None,
            exif: exif.clone(),
            source_hash: hash_file(&raw).unwrap(),
        };
        let (out, _) = run_item_with_context(
            &path,
            &ident(),
            &DenoiseJob::testing(),
            Some(&context),
            output,
        )
        .unwrap();
        let (_, dest) = parse_virtual_path(&out);
        let receipt: Receipt = serde_json::from_value(
            queue(&strict_json(&sidecar).unwrap()).unwrap()["completed"][0].clone(),
        )
        .unwrap();
        let source_hash = context.source_hash.clone();
        drop(context);
        // Hold a separate-process file lock so the worker must enter the
        // shared destination transaction before publishing the resolved recipe.
        let external = crate::metadata::sidecar::lock_sidecar_as_external_writer(&dest).unwrap();
        let inode = external.metadata().unwrap().ino();
        let worker_sidecar = sidecar.clone();
        let worker_output = PathBuf::from(&out);
        let worker_raw = raw.clone();
        let (send, receive) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let context = RecipeContext {
                settings: &settings,
                lens_db: None,
                exif,
                source_hash,
            };
            let result = save_result_edits_with_context(
                &worker_sidecar,
                &worker_raw,
                &worker_output,
                &receipt.identity,
                Some(&receipt),
                Some(&context),
            );
            send.send(result).unwrap();
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut waiting_for_destination = false;
        while std::time::Instant::now() < deadline {
            if fs::read_to_string("/proc/locks")
                .unwrap()
                .lines()
                .any(|line| line.contains("->") && line.contains(&format!(":{inode} ")))
            {
                waiting_for_destination = true;
                break;
            }
            std::thread::yield_now();
        }
        // The old separate metadata mutex no longer exists. Completion after
        // releasing the external lock still detects reentry into WRITE.
        drop(external);
        let completed = receive
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("context recheck reentered the sidecar transaction");
        worker.join().unwrap();
        assert!(
            waiting_for_destination,
            "publication never reached the destination transaction"
        );
        completed.unwrap();
        crate::metadata::sidecar::update_sidecar_file(&sidecar, |metadata| metadata.rating = 5)
            .unwrap();
        assert_eq!(strict_json(&sidecar).unwrap()["rating"], 5);
        assert_eq!(
            strict_json(&dest).unwrap()["adjustments"],
            json!({"toneMapper":"basic","baselineExposure":false})
        );
        fs::write(
            dir.join("recipe-assertions-complete"),
            b"real recipe, external lock, rating and neutral output assertions passed",
        )
        .unwrap();
    }

    #[test]
    fn tree_pipeline_bump_keeps_receipts_of_other_methods_current() {
        // Identity as written by main before the tree pipeline moved to v3.
        let options = Options {
            method: "bm3d".into(),
            ..Default::default()
        };
        let from_main = json!({"pipeline":PIPELINE,"treePipeline":"rawforge-bayer-malvar-f16-cpu-colour-cosine-v2","method":"bm3d","strength":options.strength,"sharpen":options.sharpen,"model":"builtin","sharpenModel":null,"runtime":["CPU"],"settings":{}});
        assert_eq!(
            identity(&DenoiseModels::Basic, &options, &json!({})),
            from_main
        );
        let nind = Options {
            method: "nind".into(),
            ..Default::default()
        };
        assert_eq!(
            identity(&DenoiseModels::Basic, &nind, &json!({}))["treePipeline"],
            "rawforge-bayer-malvar-f16-cpu-colour-cosine-v2"
        );
        let best = Options {
            method: "best".into(),
            ..Default::default()
        };
        assert_eq!(
            identity(&DenoiseModels::Basic, &best, &json!({}))["treePipeline"],
            crate::ai::tree_denoise::PIPELINE
        );
    }

    #[test]
    fn processing_identity_excludes_private_and_ui_settings() {
        let mut settings = crate::app::settings::AppSettings::default();
        let options = Options {
            method: "nind".into(),
            ..Default::default()
        };
        let original = processing_identity(&settings, &options);
        settings.last_root_path = Some("PRIVATE_PATH_DO_NOT_RECORD".into());
        settings.terminal_settings = Some(json!({"token":"PRIVATE_SECRET_DO_NOT_RECORD"}));
        settings.theme = Some("light".into());
        assert_eq!(processing_identity(&settings, &options), original);
        assert!(!original.to_string().contains("PRIVATE"));
        settings.baseline_exposure += 0.1;
        assert_ne!(processing_identity(&settings, &options), original);
        assert_eq!(
            processing_identity(&settings, &Options::default()),
            json!({})
        );
    }

    #[test]
    fn strict_cli_arguments_never_fall_through_to_gui() {
        for args in [
            vec![],
            vec!["--marked"],
            vec!["--marked", "folder", "--method", "oops"],
            vec!["--marked", "folder", "--strength", "NaN"],
            vec!["--marked", "folder", "--shrapen"],
        ] {
            let args = args.into_iter().map(str::to_owned).collect::<Vec<_>>();
            assert!(parse_args(&args).is_err());
        }
        let args = [
            "--marked",
            "folder",
            "--method",
            "fast",
            "--sharpen",
            "--dry-run",
        ]
        .map(str::to_owned);
        let args = parse_args(&args).unwrap();
        assert!(args.dry_run && args.options.sharpen);
        assert_eq!(args.options.method, "fast");
    }
}
