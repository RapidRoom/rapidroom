use crate::app::state::AppState;
use crate::decode::formats::is_supported_media_file;
use crate::export::settings::{ConflictAction, OriginalExportOptions, TiffBitDepth};
use crate::render::color_space::OutputColorSpace;
use serde::{Deserialize, Serialize};
use std::cell::LazyCell;
use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::Duration;
use tauri::{Emitter, Manager};

const OPEN_MERGE: Duration = Duration::from_millis(300);

use crate::export::output_sharpening::{OutputSharpening, SharpenAmount, SharpenTarget};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalEditSession {
    pub source: String,
    pub output: String,
    pub format: String,
    pub jpeg_quality: u8,
}

// Format, quality, bit depth, color, HDR and metadata stay unset until a flag
// is given, so an export preset can supply them. Explicit flags win.
#[derive(Clone, Debug, PartialEq)]
pub struct HeadlessExportSession {
    pub source: String,
    pub output: String,
    pub format: Option<String>,
    pub quality: Option<u8>,
    pub tiff_bit_depth: Option<TiffBitDepth>,
    pub color_space: Option<OutputColorSpace>,
    pub hdr: Option<bool>,
    pub hdr_headroom: Option<f32>,
    pub keep_metadata: Option<bool>,
    pub adjustments_override: Option<String>,
    pub preset: Option<String>,
    pub sharpening: Option<Option<OutputSharpening>>,
    pub export_original: Option<OriginalExportOptions>,
    pub on_conflict: Option<ConflictAction>,
    pub print_profile: Option<crate::rapidroom::print_proof::PrintProfileOptions>,
}

#[derive(Clone, Debug)]
pub enum LaunchRequest {
    None,
    OpenFiles(Vec<String>),
    EditSession(ExternalEditSession),
    HeadlessExport(HeadlessExportSession),
    HeadlessBench(crate::app::bench::BenchSession),
    HeadlessDenoise(crate::ai::denoising::queue::Cli),
    InvalidDenoise(String),
    InvalidHeadless(String),
    InvalidBench(String),
}

static PROCESS_EXIT_CODE: AtomicI32 = AtomicI32::new(0);

pub fn set_process_exit_code(code: i32) {
    PROCESS_EXIT_CODE.store(code, Ordering::SeqCst);
}

pub fn process_exit_code() -> i32 {
    PROCESS_EXIT_CODE.load(Ordering::SeqCst)
}

// `app_handle.exit(code)` arrives as `RunEvent::ExitRequested { code }`; a failure
// recorded with `set_process_exit_code` must win over a plain window-close exit.
pub fn resolve_exit_code(requested: Option<i32>, recorded: i32) -> i32 {
    match requested {
        Some(code) if code != 0 => code,
        _ => recorded,
    }
}

#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct OpenedFiles {
    pub paths: Vec<String>,
    pub skipped: usize,
}

#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct LaunchPayload {
    pub open_with_files: OpenedFiles,
    pub edit_session: Option<ExternalEditSession>,
}

// `none`, `screen`, `print`, optionally with `:low`, `:standard` or `:high`.
fn parse_sharpen_arg(value: &str) -> Result<Option<OutputSharpening>, String> {
    let invalid = || {
        format!(
            "Invalid --sharpen value '{}'; expected none, screen or print, optionally followed by :low, :standard or :high.",
            value
        )
    };
    let lower = value.to_lowercase();
    let (target, amount) = lower
        .split_once(':')
        .unwrap_or((lower.as_str(), "standard"));
    let target = match target {
        "none" if amount == "standard" && !lower.contains(':') => return Ok(None),
        "screen" => SharpenTarget::Screen,
        "print" => SharpenTarget::Print,
        _ => return Err(invalid()),
    };
    let amount = match amount {
        "low" => SharpenAmount::Low,
        "standard" => SharpenAmount::Standard,
        "high" => SharpenAmount::High,
        _ => return Err(invalid()),
    };
    Ok(Some(OutputSharpening { target, amount }))
}

pub fn parse_launch_args(args: &[String]) -> LaunchRequest {
    if args.first().map(String::as_str) == Some("denoise") {
        return match crate::ai::denoising::queue::parse_args(&args[1..]) {
            Ok(session) => LaunchRequest::HeadlessDenoise(session),
            Err(error) => LaunchRequest::InvalidDenoise(error),
        };
    }
    if args.first().map(|s| s.as_str()) == Some("bench") {
        return match crate::app::bench::parse_bench_args(&args[1..]) {
            Ok(session) => LaunchRequest::HeadlessBench(session),
            Err(e) => LaunchRequest::InvalidBench(e),
        };
    }

    if args.first().map(|s| s.as_str()) == Some("export") {
        let mut iter = args.iter().skip(1);

        let mut source = String::new();
        let mut output = String::new();
        let mut format: Option<String> = None;
        let mut quality: Option<u8> = None;
        let mut tiff_bit_depth: Option<TiffBitDepth> = None;
        let mut color_space: Option<OutputColorSpace> = None;
        let mut hdr: Option<bool> = None;
        let mut hdr_headroom: Option<f32> = None;
        let mut keep_metadata: Option<bool> = None;
        let mut adjustments_override = None;
        let mut preset = None;
        let mut sharpening = None;
        let mut export_original = false;
        let mut original_crop = true;
        let mut original_keep_exposure = false;
        let mut on_conflict = None;
        let mut icc = crate::rapidroom::print_proof::CliProfile::default();

        if let Some(src) = iter.next()
            && !src.starts_with('-')
        {
            source = src.clone();
        }

        while let Some(arg) = iter.next() {
            match arg.as_str() {
                "--output" => {
                    if let Some(out) = iter.next() {
                        output = out.clone();
                    }
                }
                "--format" => {
                    if let Some(fmt) = iter.next() {
                        format = Some(fmt.clone());
                    }
                }
                "--quality" => {
                    if let Some(q) = iter.next() {
                        quality = Some(q.parse().unwrap_or(90));
                    }
                }
                "--tiff-bit-depth" => {
                    let Some(value) = iter.next() else {
                        return LaunchRequest::InvalidHeadless(
                            "Missing value for --tiff-bit-depth; expected 8 or 16.".to_string(),
                        );
                    };
                    let Ok(value) = value.parse::<u8>() else {
                        return LaunchRequest::InvalidHeadless(format!(
                            "Invalid TIFF bit depth '{}'; expected 8 or 16.",
                            value
                        ));
                    };
                    let Ok(value) = TiffBitDepth::try_from(value) else {
                        return LaunchRequest::InvalidHeadless(format!(
                            "Invalid TIFF bit depth '{}'; expected 8 or 16.",
                            value
                        ));
                    };
                    tiff_bit_depth = Some(value);
                }
                "--keep-metadata" => keep_metadata = Some(true),
                "--preset" => {
                    let Some(name) = iter.next() else {
                        return LaunchRequest::InvalidHeadless(
                            "Missing value for --preset; expected an export preset name or id."
                                .to_string(),
                        );
                    };
                    preset = Some(name.clone());
                }
                "--sharpen" => {
                    let Some(value) = iter.next() else {
                        return LaunchRequest::InvalidHeadless(
                            "Missing value for --sharpen; expected none, screen or print."
                                .to_string(),
                        );
                    };
                    match parse_sharpen_arg(value) {
                        Ok(value) => sharpening = Some(value),
                        Err(error) => return LaunchRequest::InvalidHeadless(error),
                    }
                }
                "--color-space" => {
                    const EXPECTED: &str = "srgb, display-p3, adobe-rgb, prophoto-rgb or rec2020";
                    let Some(value) = iter.next() else {
                        return LaunchRequest::InvalidHeadless(format!(
                            "Missing value for --color-space; expected {}.",
                            EXPECTED
                        ));
                    };
                    color_space = Some(
                        match value.to_ascii_lowercase().replace(['-', '_'], "").as_str() {
                            "srgb" => OutputColorSpace::Srgb,
                            "displayp3" | "p3" => OutputColorSpace::DisplayP3,
                            "adobergb" => OutputColorSpace::AdobeRgb,
                            "prophotorgb" | "prophoto" => OutputColorSpace::ProPhotoRgb,
                            "rec2020" => OutputColorSpace::Rec2020,
                            _ => {
                                return LaunchRequest::InvalidHeadless(format!(
                                    "Invalid color space '{}'; expected {}.",
                                    value, EXPECTED
                                ));
                            }
                        },
                    );
                }
                "--hdr" => hdr = Some(true),
                "--hdr-headroom" => {
                    let Some(value) = iter.next() else {
                        return LaunchRequest::InvalidHeadless(
                            "Missing value for --hdr-headroom; expected stops from 1 to 4."
                                .to_string(),
                        );
                    };
                    let Some(stops) = value
                        .parse::<f32>()
                        .ok()
                        .filter(|stops| (1.0..=4.0).contains(stops))
                    else {
                        return LaunchRequest::InvalidHeadless(format!(
                            "Invalid HDR headroom '{}'; expected stops from 1 to 4.",
                            value
                        ));
                    };
                    hdr_headroom = Some(stops);
                }
                "--export-original" => export_original = true,
                "--original-no-crop" => original_crop = false,
                "--original-keep-exposure" => original_keep_exposure = true,
                "--adjustments" => {
                    if let Some(adj) = iter.next() {
                        adjustments_override = Some(adj.clone());
                    }
                }
                "--on-conflict" => {
                    const EXPECTED: &str = "keep-both, overwrite, overwrite-if-changed or skip";
                    let Some(value) = iter.next() else {
                        return LaunchRequest::InvalidHeadless(format!(
                            "Missing value for --on-conflict; expected {}.",
                            EXPECTED
                        ));
                    };
                    on_conflict = Some(
                        match value.to_ascii_lowercase().replace(['-', '_'], "").as_str() {
                            "keepboth" => ConflictAction::CreateUnique,
                            "overwrite" => ConflictAction::Overwrite,
                            "overwriteifchanged" => ConflictAction::OverwriteIfChanged,
                            "skip" => ConflictAction::Skip,
                            _ => {
                                return LaunchRequest::InvalidHeadless(format!(
                                    "Invalid conflict action '{}'; expected {}.",
                                    value, EXPECTED
                                ));
                            }
                        },
                    );
                }
                other => {
                    if let Err(error) = icc.parse(other, &mut iter) {
                        return LaunchRequest::InvalidHeadless(error);
                    }
                }
            }
        }
        let print_profile = match icc.finish() {
            Ok(profile) => profile,
            Err(error) => return LaunchRequest::InvalidHeadless(error),
        };

        return LaunchRequest::HeadlessExport(HeadlessExportSession {
            source,
            output,
            format,
            quality,
            tiff_bit_depth,
            color_space,
            hdr,
            hdr_headroom,
            keep_metadata,
            adjustments_override,
            preset,
            sharpening,
            export_original: export_original.then_some(OriginalExportOptions {
                crop: original_crop,
                keep_exposure: original_keep_exposure,
            }),
            on_conflict,
            print_profile,
        });
    }

    let mut edit: Option<String> = None;
    let mut output: Option<String> = None;
    let mut format: Option<String> = None;
    let mut quality: Option<u8> = None;
    let mut plain: Vec<String> = Vec::new();

    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--edit" => edit = iter.next().cloned(),
            "--output" => output = iter.next().cloned(),
            "--format" => format = iter.next().cloned(),
            "--quality" => quality = iter.next().and_then(|q| q.parse().ok()),
            s if !s.starts_with('-') => plain.push(s.to_string()),
            _ => {}
        }
    }

    match (edit, output) {
        (Some(source), Some(output)) => {
            let format = format.unwrap_or_else(|| {
                std::path::Path::new(&output)
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.to_lowercase())
                    .unwrap_or_else(|| "jpg".to_string())
            });
            let format = match format.as_str() {
                "tif" => "tiff".to_string(),
                _ => format,
            };
            LaunchRequest::EditSession(ExternalEditSession {
                source,
                output,
                format,
                jpeg_quality: quality.unwrap_or(90),
            })
        }
        (Some(source), None) => LaunchRequest::OpenFiles(vec![source]),
        _ if plain.is_empty() => LaunchRequest::None,
        _ => LaunchRequest::OpenFiles(plain),
    }
}

pub fn resolve_gui_launch_paths(request: LaunchRequest, cwd: &Path) -> LaunchRequest {
    let resolve = |path: String| {
        if path.is_empty() || Path::new(&path).is_absolute() || !cwd.is_absolute() {
            return path;
        }
        let joined = cwd.join(&path);
        std::path::absolute(&joined)
            .unwrap_or(joined)
            .to_string_lossy()
            .into_owned()
    };
    match request {
        LaunchRequest::OpenFiles(paths) => {
            LaunchRequest::OpenFiles(paths.into_iter().map(resolve).collect())
        }
        LaunchRequest::EditSession(mut session) => {
            session.source = resolve(session.source);
            session.output = resolve(session.output);
            LaunchRequest::EditSession(session)
        }
        other => other,
    }
}

pub fn emit_launch_request(app_handle: &tauri::AppHandle, request: LaunchRequest) {
    match request {
        LaunchRequest::EditSession(session) => {
            if let Err(e) = app_handle.emit("external-edit-session", &session) {
                log::error!("Failed to emit external-edit-session event: {}", e);
            }
        }
        LaunchRequest::OpenFiles(paths) => open_paths(app_handle, paths),
        LaunchRequest::HeadlessExport(_) => {
            cli_println!(
                "Error: Headless export cannot be attached to an already running GUI instance."
            );
        }
        LaunchRequest::HeadlessBench(_) => {
            cli_println!("Error: bench cannot be attached to an already running GUI instance.");
        }
        LaunchRequest::InvalidHeadless(error) => {
            log::error!("Invalid headless export request: {}", error);
        }
        LaunchRequest::InvalidBench(error) => {
            log::error!("Invalid bench request: {}", error);
        }
        LaunchRequest::HeadlessDenoise(_) => {
            cli_eprintln!("Denoise requires its own headless instance.")
        }
        LaunchRequest::InvalidDenoise(error) => log::error!("Invalid denoise request: {}", error),
        LaunchRequest::None => {}
    }
}

pub fn open_paths(app_handle: &tauri::AppHandle, paths: Vec<String>) {
    if paths.is_empty() {
        return;
    }
    let state = app_handle.state::<AppState>();
    let mut pending = state.pending_open_paths.lock().unwrap();
    pending.extend(paths);
    let generation = state.open_generation.fetch_add(1, Ordering::Relaxed) + 1;
    let ready = state.window_setup_complete.load(Ordering::Relaxed);
    drop(pending);
    if ready {
        let app_handle = app_handle.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(OPEN_MERGE).await;
            let state = app_handle.state::<AppState>();
            if state.open_generation.load(Ordering::Relaxed) != generation {
                return;
            }
            let opened = take_opened(&state);
            if opened.paths.is_empty() && opened.skipped == 0 {
                return;
            }
            if let Some(window) = app_handle.get_webview_window("main") {
                #[cfg(not(any(target_os = "android", target_os = "ios")))]
                let _ = window.unminimize();
                let _ = window.show();
                let _ = window.set_focus();
            }
            if let Err(e) = app_handle.emit("open-with-files", &opened) {
                log::error!("Failed to emit open-with-files event: {}", e);
            }
        });
    }
}

pub fn take_opened(state: &AppState) -> OpenedFiles {
    let requested = std::mem::take(&mut *state.pending_open_paths.lock().unwrap());
    let videos_supported = LazyCell::new(|| crate::video::libav::get().is_some());
    let mut seen = HashSet::new();
    let unique: Vec<String> = requested
        .into_iter()
        .filter(|path| seen.insert(path.clone()))
        .collect();
    let total = unique.len();
    let paths: Vec<String> = unique
        .into_iter()
        .filter(|path| {
            Path::new(path).is_file() && is_supported_media_file(path, || *videos_supported)
        })
        .collect();
    OpenedFiles {
        skipped: total - paths.len(),
        paths,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> LaunchRequest {
        let owned: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        parse_launch_args(&owned)
    }

    fn headless(args: &[&str]) -> HeadlessExportSession {
        match parse(args) {
            LaunchRequest::HeadlessExport(session) => session,
            other => panic!("expected a headless export, got {:?}", other),
        }
    }

    #[test]
    fn plain_export_leaves_preset_fields_unset() {
        let session = headless(&["export", "in.dng", "--output", "out"]);
        assert_eq!(session.format, None);
        assert_eq!(session.quality, None);
        assert_eq!(session.tiff_bit_depth, None);
        assert_eq!(session.keep_metadata, None);
        assert_eq!(session.preset, None);
        assert_eq!(session.sharpening, None);
    }

    #[test]
    fn preset_and_explicit_flags_are_parsed() {
        let session = headless(&[
            "export",
            "in.dng",
            "--preset",
            "Instagram Portrait 4:5 (1080×1350)",
            "--output",
            "out",
            "--quality",
            "85",
            "--keep-metadata",
        ]);
        assert_eq!(
            session.preset.as_deref(),
            Some("Instagram Portrait 4:5 (1080×1350)")
        );
        assert_eq!(session.quality, Some(85));
        assert_eq!(session.keep_metadata, Some(true));
        assert_eq!(session.format, None);
    }

    #[test]
    fn sharpen_flag_accepts_targets_and_amounts() {
        let sharpen = |value: &str| headless(&["export", "in.dng", "--sharpen", value]).sharpening;
        assert_eq!(
            sharpen("screen"),
            Some(Some(OutputSharpening {
                target: SharpenTarget::Screen,
                amount: SharpenAmount::Standard,
            }))
        );
        assert_eq!(
            sharpen("Print:High"),
            Some(Some(OutputSharpening {
                target: SharpenTarget::Print,
                amount: SharpenAmount::High,
            }))
        );
        assert_eq!(sharpen("none"), Some(None));
    }

    #[test]
    fn bad_preset_or_sharpen_values_are_rejected() {
        for args in [
            &["export", "in.dng", "--preset"][..],
            &["export", "in.dng", "--sharpen"][..],
            &["export", "in.dng", "--sharpen", "web"][..],
            &["export", "in.dng", "--sharpen", "screen:max"][..],
            &["export", "in.dng", "--sharpen", "none:low"][..],
        ] {
            assert!(
                matches!(parse(args), LaunchRequest::InvalidHeadless(_)),
                "{:?} should be rejected",
                args
            );
        }
    }

    #[test]
    fn failed_exit_request_keeps_its_code() {
        assert_eq!(resolve_exit_code(Some(1), 0), 1);
        assert_eq!(resolve_exit_code(Some(2), 1), 2);
    }

    #[test]
    fn recorded_failure_survives_a_plain_exit() {
        assert_eq!(resolve_exit_code(None, 1), 1);
        assert_eq!(resolve_exit_code(Some(0), 1), 1);
    }

    #[test]
    fn success_and_window_close_exit_zero() {
        assert_eq!(resolve_exit_code(Some(0), 0), 0);
        assert_eq!(resolve_exit_code(None, 0), 0);
    }

    #[test]
    fn gui_file_paths_use_the_launching_directory() {
        let cwd = std::env::temp_dir().join("rapidroom launch directory");
        for path in ["photo.jpg", "./photo.jpg", "nested/photo.jpg"] {
            let LaunchRequest::OpenFiles(resolved) = resolve_gui_launch_paths(parse(&[path]), &cwd)
            else {
                panic!("expected a file launch");
            };
            assert_eq!(resolved.len(), 1);
            assert_eq!(
                Path::new(&resolved[0]),
                std::path::absolute(cwd.join(path)).unwrap()
            );
            assert!(Path::new(&resolved[0]).is_absolute());
        }
    }

    #[test]
    fn forwarded_launch_uses_caller_cwd_and_preserves_absolute_paths() {
        let caller = std::env::temp_dir().join("second caller");
        let absolute = std::env::temp_dir().join("absolute photo.jpg");
        for (input, expected) in [
            ("photo.jpg".to_string(), caller.join("photo.jpg")),
            (absolute.to_string_lossy().into_owned(), absolute),
        ] {
            let LaunchRequest::OpenFiles(resolved) =
                resolve_gui_launch_paths(parse(&[&input]), &caller)
            else {
                panic!("expected a file launch");
            };
            assert_eq!(resolved.len(), 1);
            assert_eq!(Path::new(&resolved[0]), expected);
        }
    }

    #[test]
    fn gui_edit_session_resolves_source_and_uncreated_output() {
        let cwd = std::env::temp_dir().join("external editor caller");
        let LaunchRequest::EditSession(session) = resolve_gui_launch_paths(
            parse(&["--edit", "photo.jpg", "--output", "new-output/result.jpg"]),
            &cwd,
        ) else {
            panic!("expected an edit session");
        };
        assert_eq!(Path::new(&session.source), cwd.join("photo.jpg"));
        assert_eq!(
            Path::new(&session.output),
            cwd.join("new-output/result.jpg")
        );
        assert_eq!(session.format, "jpg");
        assert_eq!(session.jpeg_quality, 90);
    }

    #[test]
    fn headless_paths_and_unknown_caller_cwd_are_not_reinterpreted() {
        let cwd = std::env::temp_dir().join("caller");
        let LaunchRequest::HeadlessExport(session) =
            resolve_gui_launch_paths(parse(&["export", "photo.dng", "--output", "out"]), &cwd)
        else {
            panic!("expected headless export");
        };
        assert_eq!(session.source, "photo.dng");
        assert_eq!(session.output, "out");
        let LaunchRequest::OpenFiles(paths) =
            resolve_gui_launch_paths(parse(&["photo.jpg"]), Path::new(""))
        else {
            panic!("expected a file launch");
        };
        assert_eq!(paths, vec!["photo.jpg".to_string()]);
    }
}
