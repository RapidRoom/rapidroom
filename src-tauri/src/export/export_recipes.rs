use crate::app::settings::ExportPreset;
use crate::export::output_sharpening::{OutputSharpening, SharpenAmount, SharpenTarget};
use crate::export::rapidroom_jxl::JxlBitDepth;
use crate::export::settings::{
    BorderBasis, BorderOptions, ExportSettings, OriginalExportOptions, PadOptions, ResizeMode,
    ResizeOptions, TextWatermark, TiffBitDepth, WatermarkAlign, WatermarkAnchor, WatermarkSettings,
    WatermarkSource,
};

pub const RECIPE_ID_PREFIX: &str = "recipe-";
const LAST_USED_ID: &str = "__last_used__";

fn instagram_recipe(
    id: &str,
    name: &str,
    suffix: &str,
    ratio_width: f32,
    ratio_height: f32,
) -> ExportPreset {
    ExportPreset {
        instagram_ratio: None,
        dpi: None,
        id: format!("{RECIPE_ID_PREFIX}{id}"),
        name: name.to_string(),
        file_format: "jpeg".to_string(),
        jpeg_quality: 90,
        enable_resize: true,
        resize_mode: "width".to_string(),
        resize_value: 1080,
        dont_enlarge: false,
        keep_metadata: true,
        strip_gps: true,
        strip_private_metadata: Some(true),
        filename_template: format!("{{original_filename}}_{suffix}"),
        enable_watermark: false,
        watermark_path: None,
        watermark_anchor: Some("bottomRight".to_string()),
        watermark_scale: 10.0,
        watermark_spacing: 5.0,
        watermark_offset_x: None,
        watermark_offset_y: None,
        watermark_opacity: 75.0,
        watermark_source: None,
        watermark_text: None,
        watermark_font: None,
        watermark_font_weight: None,
        watermark_color: None,
        export_masks: Some(false),
        export_original: None,
        original_crop: None,
        original_keep_exposure: None,
        preserve_folders: Some(false),
        enable_pad: Some(true),
        pad_ratio_width: Some(ratio_width),
        pad_ratio_height: Some(ratio_height),
        pad_color: Some("#ffffff".to_string()),
        enable_border: Some(false),
        border_basis: Some("longEdge".to_string()),
        border_horizontal_percent: Some(2.0),
        border_vertical_percent: Some(2.0),
        border_color: Some("#ffffff".to_string()),
        last_export_path: None,
        destination_type: Some("customFolder".to_string()),
        subfolder: Some(String::new()),
        tiff_bit_depth: Some(16),
        jxl_bit_depth: None,
        color_space: Some(crate::render::color_space::OutputColorSpace::Srgb),
        hdr: Some(false),
        hdr_headroom: None,
        preserve_timestamps: Some(false),
        output_sharpening: Some(OutputSharpening {
            target: SharpenTarget::Screen,
            amount: SharpenAmount::Low,
        }),
        on_conflict: Some(crate::export::settings::ConflictAction::CreateUnique),
    }
}

// The original padded recipe IDs retain their behaviour. New crop recipes
// opt into separately remembered framing of the finished edit.
fn instagram_crop_recipe(
    ratio: crate::export::export_framing::InstagramRatio,
    id: &str,
    label: &str,
    rw: f32,
    rh: f32,
) -> ExportPreset {
    let mut preset = instagram_recipe(id, label, id, rw, rh);
    preset.instagram_ratio = Some(ratio);
    preset.enable_pad = Some(false);
    preset.filename_template = format!(
        "{{original_filename}}_{}",
        match ratio {
            crate::export::export_framing::InstagramRatio::Portrait => "ig45",
            crate::export::export_framing::InstagramRatio::Grid => "ig34",
            crate::export::export_framing::InstagramRatio::Stories => "ig916",
            crate::export::export_framing::InstagramRatio::Landscape => "ig191",
        }
    );
    preset
}

fn web_share_recipe() -> ExportPreset {
    let mut preset = instagram_recipe(
        "web-share",
        "Web / Share (camera info, no GPS)",
        "share",
        1.0,
        1.0,
    );
    preset.enable_pad = Some(false);
    preset.resize_mode = "longEdge".to_string();
    preset.resize_value = 2048;
    preset.dont_enlarge = true;
    preset
}

pub fn builtin_export_recipes() -> Vec<ExportPreset> {
    use crate::export::export_framing::InstagramRatio;
    vec![
        web_share_recipe(),
        instagram_crop_recipe(
            InstagramRatio::Portrait,
            "instagram-crop-4x5",
            "Instagram Portrait crop 4:5 (1080×1350)",
            4.0,
            5.0,
        ),
        instagram_crop_recipe(
            InstagramRatio::Grid,
            "instagram-crop-3x4",
            "Instagram Grid crop 3:4 (1080×1440)",
            3.0,
            4.0,
        ),
        instagram_crop_recipe(
            InstagramRatio::Stories,
            "instagram-crop-9x16",
            "Instagram Stories crop 9:16 (1080×1920)",
            9.0,
            16.0,
        ),
        instagram_crop_recipe(
            InstagramRatio::Landscape,
            "instagram-crop-landscape",
            "Instagram Landscape crop 1.91:1 (1080×565)",
            1080.0,
            565.0,
        ),
        instagram_recipe(
            "instagram-portrait",
            "Instagram Portrait 4:5 (1080×1350)",
            "ig_4x5",
            4.0,
            5.0,
        ),
        instagram_recipe(
            "instagram-square",
            "Instagram Square 1:1 (1080×1080)",
            "ig_1x1",
            1.0,
            1.0,
        ),
        instagram_recipe(
            "instagram-landscape",
            "Instagram Landscape 1.91:1 (1080×566)",
            "ig_191x1",
            540.0,
            283.0,
        ),
    ]
}

/// Matches a preset by id or by name (case-insensitive), user presets first.
pub fn find_export_preset(
    user_presets: &[ExportPreset],
    query: &str,
) -> Result<ExportPreset, String> {
    let query = query.trim();
    let recipes = builtin_export_recipes();
    let candidates: Vec<&ExportPreset> = user_presets
        .iter()
        .chain(recipes.iter())
        .filter(|preset| preset.id != LAST_USED_ID)
        .collect();

    candidates
        .iter()
        .find(|preset| preset.id == query)
        .or_else(|| {
            candidates
                .iter()
                .find(|preset| preset.name.eq_ignore_ascii_case(query))
        })
        .map(|preset| (*preset).clone())
        .ok_or_else(|| {
            let names: Vec<String> = candidates
                .iter()
                .map(|preset| format!("\"{}\"", preset.name))
                .collect();
            format!(
                "Unknown export preset '{}'. Available presets: {}",
                query,
                names.join(", ")
            )
        })
}

/// The file extension `export_images` expects for a preset's format.
pub fn preset_output_format(preset: &ExportPreset) -> String {
    match preset.file_format.to_lowercase().as_str() {
        "jpeg" | "jpg" => "jpg".to_string(),
        "tif" | "tiff" => "tiff".to_string(),
        other => other.to_string(),
    }
}

fn parse_resize_mode(mode: &str) -> Result<ResizeMode, String> {
    serde_json::from_value(serde_json::Value::String(mode.to_string()))
        .map_err(|_| format!("Unknown resize mode '{mode}'"))
}

/// Builds the same `ExportSettings` the export panel sends for this preset.
pub fn preset_to_export_settings(preset: &ExportPreset) -> Result<ExportSettings, String> {
    let resize = if preset.enable_resize {
        Some(ResizeOptions {
            mode: parse_resize_mode(&preset.resize_mode)?,
            value: preset.resize_value,
            dont_enlarge: preset.dont_enlarge,
        })
    } else {
        None
    };

    let pad = match (
        preset.enable_pad.unwrap_or(false),
        preset.pad_ratio_width,
        preset.pad_ratio_height,
    ) {
        (true, Some(ratio_width), Some(ratio_height)) => Some(PadOptions {
            ratio_width,
            ratio_height,
            color: preset
                .pad_color
                .clone()
                .unwrap_or_else(|| "#ffffff".to_string()),
        }),
        _ => None,
    };

    let border = match (
        preset.enable_border.unwrap_or(false),
        preset.border_horizontal_percent,
        preset.border_vertical_percent,
    ) {
        (true, Some(horizontal_percent), Some(vertical_percent)) => Some(BorderOptions {
            basis: preset
                .border_basis
                .as_deref()
                .and_then(|basis| {
                    serde_json::from_value::<BorderBasis>(serde_json::Value::String(
                        basis.to_string(),
                    ))
                    .ok()
                })
                .unwrap_or_default(),
            horizontal_percent,
            vertical_percent,
            color: preset
                .border_color
                .clone()
                .unwrap_or_else(|| "#ffffff".to_string()),
        }),
        _ => None,
    };

    let watermark = (|| -> Result<Option<WatermarkSettings>, String> {
        if !preset.enable_watermark {
            return Ok(None);
        }
        let anchor_name = preset.watermark_anchor.as_deref().unwrap_or("bottomRight");
        let anchor = serde_json::from_value::<WatermarkAnchor>(serde_json::Value::String(
            anchor_name.to_string(),
        ))
        .map_err(|_| format!("Unknown watermark anchor '{anchor_name}'"))?;
        let (horizontal, vertical) = anchor.alignment();
        let margin = preset.watermark_spacing;
        let offset_x =
            preset
                .watermark_offset_x
                .unwrap_or(if horizontal == WatermarkAlign::Center {
                    0.0
                } else {
                    margin
                });
        let offset_y = preset
            .watermark_offset_y
            .unwrap_or(if vertical == WatermarkAlign::Center {
                0.0
            } else {
                margin
            });
        let source = if preset.watermark_source.as_deref() == Some("text") {
            WatermarkSource::Text(TextWatermark {
                text: preset.watermark_text.clone().unwrap_or_default(),
                font: preset.watermark_font.clone(),
                weight: preset.watermark_font_weight.unwrap_or(400),
                color: preset
                    .watermark_color
                    .clone()
                    .unwrap_or_else(|| "#ffffff".to_string()),
            })
        } else {
            let Some(path) = preset
                .watermark_path
                .clone()
                .filter(|path| !path.is_empty())
            else {
                return Ok(None);
            };
            WatermarkSource::Image { path }
        };
        Ok(Some(WatermarkSettings {
            source,
            anchor,
            scale: preset.watermark_scale,
            offset_x,
            offset_y,
            opacity: preset.watermark_opacity,
        }))
    })()?;

    if preset.dpi == Some(0) {
        return Err("DPI must be between 1 and 65535".to_string());
    }
    Ok(ExportSettings {
        print_profile: None,
        instagram: preset.instagram_ratio.map(|ratio| {
            crate::export::export_framing::InstagramExport {
                ratio,
                frames_by_path: Default::default(),
            }
        }),
        dpi: preset.dpi,
        jpeg_quality: preset.jpeg_quality,
        tiff_bit_depth: preset
            .tiff_bit_depth
            .map(TiffBitDepth::try_from)
            .transpose()?
            .unwrap_or_default(),
        jxl_bit_depth: preset
            .jxl_bit_depth
            .map(JxlBitDepth::try_from)
            .transpose()?
            .unwrap_or_default(),
        color_space: preset.color_space.unwrap_or_default(),
        hdr: preset.hdr.unwrap_or(false),
        hdr_headroom: preset
            .hdr_headroom
            .unwrap_or(crate::render::hdr::Headroom::DEFAULT_STOPS),
        resize,
        border,
        pad,
        keep_metadata: preset.keep_metadata,
        preserve_timestamps: preset.preserve_timestamps.unwrap_or(false),
        strip_gps: preset.strip_gps,
        strip_private_metadata: preset.strip_private_metadata.unwrap_or(false),
        filename_template: Some(preset.filename_template.clone()),
        watermark,
        export_masks: preset.export_masks.unwrap_or(false),
        preserve_folders: preset.preserve_folders.unwrap_or(false),
        destination_type: preset.destination_type.clone(),
        subfolder: preset.subfolder.clone(),
        on_conflict: preset.on_conflict,
        output_sharpening: preset.output_sharpening,
        export_original: preset
            .export_original
            .unwrap_or(false)
            .then_some(OriginalExportOptions {
                crop: preset.original_crop.unwrap_or(true),
                keep_exposure: preset.original_keep_exposure.unwrap_or(false),
            }),
    })
}

#[tauri::command]
pub fn get_export_recipes() -> Vec<ExportPreset> {
    builtin_export_recipes()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::settings::default_export_presets;
    use crate::export::geometry::compute_export_output_size;

    const CAMERA_SIZES: &[(u32, u32)] = &[
        (6000, 4000),
        (4000, 6000),
        (5472, 3648),
        (4032, 3024),
        (3024, 4032),
        (8256, 5504),
        (7952, 5304),
        (4000, 4000),
        (4800, 6000),
        (1600, 2000),
        (12000, 3000),
        (3000, 9000),
        (640, 480),
    ];

    #[test]
    fn share_recipe_jpeg_round_trip_keeps_camera_lens_date_without_gps() {
        use crate::metadata::export_metadata::{ExportXmp, write_image_with_metadata};
        use crate::metadata::export_privacy::ExportMetadataPrivacy;
        use little_exif::rational::uR64;
        use little_exif::{exif_tag::ExifTag, filetype::FileExtension, metadata::Metadata};
        use std::io::Cursor;

        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("camera.jpg");
        let mut encoded = Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(16, 8)
            .write_to(&mut encoded, image::ImageFormat::Jpeg)
            .unwrap();
        let pixels = encoded.into_inner();
        let mut source_bytes = pixels.clone();
        let mut metadata = Metadata::new();
        metadata.set_tag(ExifTag::Make("Sony".into()));
        metadata.set_tag(ExifTag::Model("ILCE-7CM2".into()));
        metadata.set_tag(ExifTag::LensModel("FE 35mm F1.4 GM".into()));
        metadata.set_tag(ExifTag::DateTimeOriginal("2026:10:16 12:34:56".into()));
        metadata.set_tag(ExifTag::GPSLatitudeRef("N".into()));
        metadata.set_tag(ExifTag::GPSLatitude(vec![
            uR64 {
                nominator: 45,
                denominator: 1,
            },
            uR64 {
                nominator: 30,
                denominator: 1,
            },
            uR64 {
                nominator: 0,
                denominator: 1,
            },
        ]));
        metadata
            .write_to_vec(&mut source_bytes, FileExtension::JPEG)
            .unwrap();
        std::fs::write(&source, source_bytes).unwrap();
        let xmp = ExportXmp::from_metadata(&Default::default());

        for (id, expect_gps) in [("default-hq", true), ("recipe-web-share", false)] {
            let preset = find_export_preset(&default_export_presets(), id).unwrap();
            let settings = preset_to_export_settings(&preset).unwrap();
            let mut output = pixels.clone();
            assert!(settings.keep_metadata, "{id} keeps camera metadata");
            write_image_with_metadata(
                &mut output,
                source.to_str().unwrap(),
                "jpg",
                ExportMetadataPrivacy::from_settings(&settings),
                &xmp,
                None,
                settings.color_space_for("jpg")
                    == crate::render::color_space::OutputColorSpace::Srgb,
            )
            .unwrap();
            let decoded = exif::Reader::new()
                .read_from_container(&mut Cursor::new(output))
                .unwrap();
            for (tag, expected) in [
                (exif::Tag::Make, "Sony"),
                (exif::Tag::Model, "ILCE-7CM2"),
                (exif::Tag::LensModel, "FE 35mm F1.4 GM"),
                (exif::Tag::DateTimeOriginal, "2026:10:16 12:34:56"),
            ] {
                let value = &decoded
                    .get_field(tag, exif::In::PRIMARY)
                    .expect("camera info retained")
                    .value;
                assert!(
                    matches!(value, exif::Value::Ascii(values) if values[0] == expected.as_bytes()),
                    "{id}: {tag}"
                );
            }
            for tag in [exif::Tag::GPSLatitude, exif::Tag::GPSLatitudeRef] {
                assert_eq!(
                    decoded.get_field(tag, exif::In::PRIMARY).is_some(),
                    expect_gps,
                    "{id}: {tag}"
                );
            }
        }
    }

    fn assert_recipe_size(id: &str, expected: (u32, u32), with_border: bool) {
        let mut preset = find_export_preset(&[], id).expect("recipe exists");
        preset.enable_border = Some(with_border);
        let settings = preset_to_export_settings(&preset).unwrap();
        for &(w, h) in CAMERA_SIZES {
            assert_eq!(
                compute_export_output_size(w, h, &settings),
                expected,
                "{id} from {w}x{h} (border {with_border})"
            );
        }
    }

    #[test]
    fn instagram_recipes_produce_exact_sizes() {
        for border in [false, true] {
            assert_recipe_size("recipe-instagram-crop-4x5", (1080, 1350), border);
            assert_recipe_size("recipe-instagram-crop-3x4", (1080, 1440), border);
            assert_recipe_size("recipe-instagram-crop-9x16", (1080, 1920), border);
            assert_recipe_size("recipe-instagram-crop-landscape", (1080, 565), border);
            assert_recipe_size("recipe-instagram-portrait", (1080, 1350), border);
            assert_recipe_size("recipe-instagram-square", (1080, 1080), border);
            assert_recipe_size("recipe-instagram-landscape", (1080, 566), border);
        }
    }

    #[test]
    fn instagram_recipes_are_srgb_jpeg_with_light_screen_sharpening() {
        for recipe in builtin_export_recipes() {
            assert!(recipe.id.starts_with(RECIPE_ID_PREFIX));
            assert_eq!(preset_output_format(&recipe), "jpg");
            let settings = preset_to_export_settings(&recipe).unwrap();
            assert_eq!(settings.jpeg_quality, 90);
            assert!(settings.strip_gps);
            assert!(settings.border.is_none());
            assert_eq!(
                settings.output_sharpening,
                Some(OutputSharpening {
                    target: SharpenTarget::Screen,
                    amount: SharpenAmount::Low,
                })
            );
        }
    }

    #[test]
    fn default_presets_have_no_output_sharpening() {
        for preset in default_export_presets() {
            assert!(
                preset_to_export_settings(&preset)
                    .unwrap()
                    .output_sharpening
                    .is_none()
            );
        }
    }

    #[test]
    fn finds_presets_by_id_or_name_with_user_presets_first() {
        let mut user = default_export_presets();
        let mut shadow = user[0].clone();
        shadow.id = "user-1".to_string();
        shadow.name = "Instagram Square 1:1 (1080×1080)".to_string();
        shadow.jpeg_quality = 70;
        user.push(shadow);

        assert_eq!(
            find_export_preset(&user, "default-fast").unwrap().id,
            "default-fast"
        );
        assert_eq!(
            find_export_preset(&user, "fast (web)").unwrap().id,
            "default-fast"
        );
        assert_eq!(
            find_export_preset(&user, "instagram square 1:1 (1080×1080)")
                .unwrap()
                .id,
            "user-1"
        );
        assert_eq!(
            find_export_preset(&user, "recipe-instagram-square")
                .unwrap()
                .jpeg_quality,
            90
        );
    }

    #[test]
    fn unknown_or_last_used_preset_lists_the_choices() {
        let mut user = default_export_presets();
        let mut last_used = user[0].clone();
        last_used.id = LAST_USED_ID.to_string();
        last_used.name = LAST_USED_ID.to_string();
        user.push(last_used);

        let error = find_export_preset(&user, LAST_USED_ID).unwrap_err();
        assert!(error.contains("\"High Quality\""));
        assert!(error.contains("\"Instagram Portrait 4:5 (1080×1350)\""));
        assert!(!error.contains(&format!("\"{LAST_USED_ID}\"")));
    }

    #[test]
    fn preset_settings_match_the_export_panel() {
        let mut preset = default_export_presets()[1].clone();
        let settings = preset_to_export_settings(&preset).unwrap();
        let resize = settings.resize.expect("Fast (Web) resizes");
        assert!(matches!(resize.mode, ResizeMode::Width));
        assert_eq!(resize.value, 2048);
        assert!(settings.pad.is_none());
        assert!(settings.watermark.is_none());
        assert_eq!(
            settings.filename_template.as_deref(),
            Some("{original_filename}_web")
        );

        // A watermark without an image is ignored, as in the panel.
        preset.enable_watermark = true;
        assert!(
            preset_to_export_settings(&preset)
                .unwrap()
                .watermark
                .is_none()
        );
        preset.watermark_path = Some("/tmp/logo.png".to_string());
        preset.watermark_anchor = Some("topLeft".to_string());
        let watermark = preset_to_export_settings(&preset)
            .unwrap()
            .watermark
            .unwrap();
        assert!(matches!(watermark.anchor, WatermarkAnchor::TopLeft));

        preset.tiff_bit_depth = Some(8);
        assert_eq!(
            preset_to_export_settings(&preset).unwrap().tiff_bit_depth,
            TiffBitDepth::Eight
        );
        preset.resize_mode = "diagonal".to_string();
        assert!(preset_to_export_settings(&preset).is_err());
    }
}

#[cfg(test)]
mod print_resolution_tests {
    use super::*;

    #[test]
    fn stored_preset_resolution_survives_deserialization_and_export_conversion() {
        let mut preset = crate::app::settings::default_export_presets().remove(0);
        assert!(preset_to_export_settings(&preset).unwrap().dpi.is_none());
        preset.dpi = Some(240);
        let saved = serde_json::to_vec(&preset).unwrap();
        let restored: ExportPreset = serde_json::from_slice(&saved).unwrap();
        assert_eq!(preset_to_export_settings(&restored).unwrap().dpi, Some(240));
        let mut old = serde_json::to_value(&restored).unwrap();
        old.as_object_mut().unwrap().remove("dpi");
        let restored: ExportPreset = serde_json::from_value(old).unwrap();
        assert!(restored.dpi.is_none());
        preset.dpi = Some(0);
        assert!(preset_to_export_settings(&preset).is_err());
    }

    #[test]
    fn the_hdr_headroom_of_a_preset_is_used() {
        let mut preset = web_share_recipe();
        let headroom =
            |preset: &ExportPreset| preset_to_export_settings(preset).unwrap().hdr_headroom;
        assert_eq!(
            headroom(&preset),
            crate::render::hdr::Headroom::DEFAULT_STOPS
        );
        preset.hdr_headroom = Some(3.5);
        assert_eq!(headroom(&preset), 3.5);
    }
}
