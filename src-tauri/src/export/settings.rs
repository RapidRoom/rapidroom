use crate::app::settings::AppSettings;
use crate::export::rapidroom_jxl::JxlBitDepth;
use crate::render::color_space::OutputColorSpace;
use crate::render::gpu::processor::RenderOutputPrecision;
use crate::render::hdr::Headroom;
use crate::render::options::{RenderOptions, resolve_render_options};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(try_from = "u8", into = "u8")]
pub enum TiffBitDepth {
    Eight = 8,
    #[default]
    Sixteen = 16,
}

impl TryFrom<u8> for TiffBitDepth {
    type Error = String;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            8 => Ok(Self::Eight),
            16 => Ok(Self::Sixteen),
            _ => Err(format!(
                "Invalid TIFF bit depth '{}'; expected 8 or 16.",
                value
            )),
        }
    }
}

impl From<TiffBitDepth> for u8 {
    fn from(value: TiffBitDepth) -> Self {
        value as u8
    }
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub enum ResizeMode {
    LongEdge,
    ShortEdge,
    Width,
    Height,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct ResizeOptions {
    pub mode: ResizeMode,
    pub value: u32,
    pub dont_enlarge: bool,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
#[allow(clippy::enum_variant_names)]
pub enum BorderBasis {
    #[default]
    LongEdge,
    ShortEdge,
    EachEdge,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct BorderOptions {
    #[serde(default)]
    pub basis: BorderBasis,
    pub horizontal_percent: f32,
    pub vertical_percent: f32,
    pub color: String,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct PadOptions {
    pub ratio_width: f32,
    pub ratio_height: f32,
    pub color: String,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub enum ConflictAction {
    #[default]
    CreateUnique,
    Overwrite,
    OverwriteIfChanged,
    Skip,
}

impl ConflictAction {
    pub fn replaces(self) -> bool {
        matches!(self, Self::Overwrite | Self::OverwriteIfChanged)
    }
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct ExportSettings {
    #[serde(default)]
    pub instagram: Option<crate::export::export_framing::InstagramExport>,
    #[serde(default, deserialize_with = "deserialize_export_dpi")]
    pub dpi: Option<u16>,
    pub jpeg_quality: u8,
    #[serde(default)]
    pub tiff_bit_depth: TiffBitDepth,
    #[serde(default)]
    pub jxl_bit_depth: JxlBitDepth,
    #[serde(default)]
    pub color_space: OutputColorSpace,
    #[serde(default)]
    pub hdr: bool,
    #[serde(default = "default_hdr_headroom")]
    pub hdr_headroom: f32,
    pub resize: Option<ResizeOptions>,
    #[serde(default)]
    pub border: Option<BorderOptions>,
    #[serde(default)]
    pub pad: Option<PadOptions>,
    pub keep_metadata: bool,
    #[serde(default)]
    pub preserve_timestamps: bool,
    pub strip_gps: bool,
    // Preserve the behavior of previously serialized export settings.
    #[serde(default)]
    pub strip_private_metadata: bool,
    pub filename_template: Option<String>,
    pub watermark: Option<WatermarkSettings>,
    #[serde(default)]
    pub export_masks: bool,
    #[serde(default)]
    pub preserve_folders: bool,
    #[serde(default)]
    pub destination_type: Option<String>,
    #[serde(default)]
    pub subfolder: Option<String>,
    #[serde(default)]
    pub on_conflict: Option<ConflictAction>,
    #[serde(default)]
    pub export_original: Option<OriginalExportOptions>,
    #[serde(default)]
    pub output_sharpening: Option<crate::export::output_sharpening::OutputSharpening>,
    /// RapidRoom print phase 1: convert to a chosen local ICC profile (off when `None`).
    #[serde(default)]
    pub print_profile: Option<crate::rapidroom::print_proof::PrintProfileOptions>,
}

fn default_hdr_headroom() -> f32 {
    Headroom::DEFAULT_STOPS
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HdrOutput {
    Pq,
    GainMap,
}

impl ExportSettings {
    pub fn allows_overwrite(&self) -> bool {
        self.on_conflict.is_some_and(ConflictAction::replaces)
    }

    pub fn hdr_output(&self, output_format: &str) -> Option<HdrOutput> {
        match output_format.to_lowercase().as_str() {
            "jxl" if self.hdr => Some(HdrOutput::Pq),
            "jpg" | "jpeg" if self.hdr => Some(HdrOutput::GainMap),
            _ => None,
        }
    }

    pub fn color_space_for(&self, output_format: &str) -> OutputColorSpace {
        if self.hdr_output(output_format) == Some(HdrOutput::Pq) {
            return OutputColorSpace::Rec2020;
        }
        match output_format.to_lowercase().as_str() {
            "jpg" | "jpeg" | "png" | "tif" | "tiff" | "webp" | "jxl" => self.color_space,
            _ => OutputColorSpace::Srgb,
        }
    }

    pub fn render_options(
        &self,
        output_format: &str,
        settings: &AppSettings,
        is_raw: bool,
    ) -> RenderOptions {
        RenderOptions {
            output_space: self.color_space_for(output_format),
            headroom: if self.hdr_output(output_format) == Some(HdrOutput::Pq) {
                Headroom::from_stops(self.hdr_headroom)
            } else {
                Headroom::SDR
            },
            ..resolve_render_options(settings, is_raw)
        }
    }

    pub fn gain_map_render_options(
        &self,
        output_format: &str,
        settings: &AppSettings,
        is_raw: bool,
    ) -> Option<RenderOptions> {
        (self.hdr_output(output_format) == Some(HdrOutput::GainMap)).then(|| RenderOptions {
            headroom: Headroom::from_stops(self.hdr_headroom),
            ..self.render_options(output_format, settings, is_raw)
        })
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct OriginalExportOptions {
    pub crop: bool,
    pub keep_exposure: bool,
}

pub(crate) fn configure_instagram_output(settings: &mut ExportSettings) {
    settings.jpeg_quality = 90;
    settings.strip_gps = true;
    settings.resize = None;
    settings.pad = None;
    settings.border = None;
    settings.watermark = None;
    settings.export_masks = false;
    settings.output_sharpening = Some(crate::export::output_sharpening::OutputSharpening {
        target: crate::export::output_sharpening::SharpenTarget::Screen,
        amount: crate::export::output_sharpening::SharpenAmount::Low,
    });
}

fn deserialize_export_dpi<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<u16>, D::Error> {
    let dpi = Option::<u16>::deserialize(deserializer)?;
    if dpi == Some(0) {
        return Err(serde::de::Error::custom("DPI must be between 1 and 65535"));
    }
    Ok(dpi)
}

#[cfg(feature = "mcp")]
pub(crate) struct ExportRequest {
    pub(crate) paths: Vec<String>,
    pub(crate) output_folder: String,
    pub(crate) base_origin_folders: Vec<String>,
    pub(crate) export_settings: ExportSettings,
    pub(crate) output_format: String,
    pub(crate) current_edit_path: Option<String>,
    pub(crate) current_edit_adjustments: Option<Value>,
}

#[derive(Clone)]
pub(crate) enum ExportAdjustmentsMode {
    UseSidecars {
        active_path: Option<String>,
        active_adjustments: Option<Value>,
    },
    GlobalOverride(Value),
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy)]
#[serde(rename_all = "camelCase")]
pub enum WatermarkAnchor {
    TopLeft,
    TopCenter,
    TopRight,
    CenterLeft,
    Center,
    CenterRight,
    BottomLeft,
    BottomCenter,
    BottomRight,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatermarkAlign {
    Start,
    Center,
    End,
}

impl WatermarkAnchor {
    pub fn alignment(self) -> (WatermarkAlign, WatermarkAlign) {
        use WatermarkAlign::{Center, End, Start};
        match self {
            Self::TopLeft => (Start, Start),
            Self::TopCenter => (Center, Start),
            Self::TopRight => (End, Start),
            Self::CenterLeft => (Start, Center),
            Self::Center => (Center, Center),
            Self::CenterRight => (End, Center),
            Self::BottomLeft => (Start, End),
            Self::BottomCenter => (Center, End),
            Self::BottomRight => (End, End),
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TextWatermark {
    pub text: String,
    pub font: Option<String>,
    pub weight: u16,
    pub color: String,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum WatermarkSource {
    Image { path: String },
    Text(TextWatermark),
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct WatermarkSettings {
    pub source: WatermarkSource,
    pub anchor: WatermarkAnchor,
    pub scale: f32,
    pub offset_x: f32,
    pub offset_y: f32,
    pub opacity: f32,
}

pub fn render_output_precision(
    output_format: &str,
    export_settings: &ExportSettings,
) -> RenderOutputPrecision {
    if export_settings.hdr_output(output_format) == Some(HdrOutput::Pq) {
        RenderOutputPrecision::Float
    } else if export_settings.print_profile.is_some()
        || (matches!(output_format.to_lowercase().as_str(), "tif" | "tiff")
            && export_settings.tiff_bit_depth == TiffBitDepth::Sixteen)
        || (output_format.eq_ignore_ascii_case("jxl")
            && export_settings.jxl_bit_depth == JxlBitDepth::Sixteen)
    {
        RenderOutputPrecision::SixteenBit
    } else {
        RenderOutputPrecision::EightBit
    }
}
