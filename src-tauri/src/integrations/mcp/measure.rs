use ab_glyph::{Font, FontRef};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use image::{DynamicImage, Rgb, RgbImage, imageops};
use serde::Deserialize;
use serde_json::{Value, json};
use tauri::AppHandle;

use super::{adjustments, preview, tools};
use crate::rapidroom::print_proof::{PrintProfileOptions, soft_proof};

const FONT: &[u8] = include_bytes!("../../../../rapidroom/assets/poppins/Poppins-Regular.ttf");
const MAX_PIXELS: u64 = 4096 * 4096;

#[derive(Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
struct PixelRegion {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

fn pixel_region(value: &Value) -> Result<PixelRegion, String> {
    let region: PixelRegion = serde_json::from_value(value.clone())
        .map_err(|_| "region requires nonnegative integer x/y and positive integer width/height in rendered native pixels")?;
    if region.width == 0
        || region.height == 0
        || region.width > 2048
        || region.height > 2048
        || region.x.checked_add(region.width).is_none()
        || region.y.checked_add(region.height).is_none()
    {
        return Err("Native region is limited to 2048 pixels per edge".into());
    }
    Ok(region)
}

fn dimension(arguments: &Value) -> Result<u32, String> {
    let value = arguments.get("maxDimension").map_or(Ok(1280), |v| {
        v.as_u64()
            .ok_or_else(|| "maxDimension must be an integer".to_string())
    })?;
    if !(128..=4096).contains(&value) {
        return Err("maxDimension must be between 128 and 4096".into());
    }
    Ok(value as u32)
}

fn linear(value: u8) -> f64 {
    let value = f64::from(value) / 255.0;
    if value <= 0.04045 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

fn channel_median(histogram: &[u64; 256], count: u64) -> f64 {
    let ranks = [(count - 1) / 2, count / 2];
    let mut total = 0;
    let mut values = [0.0; 2];
    let mut rank = 0;
    for (value, frequency) in histogram.iter().enumerate() {
        total += frequency;
        while rank < 2 && total > ranks[rank] {
            values[rank] = value as f64;
            rank += 1;
        }
    }
    (values[0] + values[1]) / 2.0
}

fn statistics(image: &DynamicImage, include_histogram: bool) -> Result<Value, String> {
    let count = u64::from(image.width()) * u64::from(image.height());
    if count == 0 || count > MAX_PIXELS {
        return Err("Measurement requires 1–16777216 rendered pixels".into());
    }
    let rgb = image.to_rgb8();
    let mut channels = [[0_u64; 256]; 3];
    let mut histogram = [0_u64; 256];
    let mut sums = [0_u64; 3];
    let mut luminances = Vec::with_capacity(count as usize);
    let mut luminance_sum = 0.0;
    for pixel in rgb.pixels() {
        for channel in 0..3 {
            channels[channel][pixel[channel] as usize] += 1;
            sums[channel] += u64::from(pixel[channel]);
        }
        let luminance =
            0.2126 * linear(pixel[0]) + 0.7152 * linear(pixel[1]) + 0.0722 * linear(pixel[2]);
        histogram[(luminance * 255.0).floor().min(255.0) as usize] += 1;
        luminance_sum += luminance;
        luminances.push(luminance);
    }
    luminances.sort_unstable_by(f64::total_cmp);
    let count_float = count as f64;
    let mean_rgb = sums.map(|sum| sum as f64 / count_float);
    let median_rgb = channels.map(|histogram| channel_median(&histogram, count));
    let clipping = channels.map(|histogram| {
        json!({
            "shadowPixels": histogram[0], "highlightPixels": histogram[255],
            "shadowPercent": histogram[0] as f64 * 100.0 / count_float,
            "highlightPercent": histogram[255] as f64 * 100.0 / count_float,
        })
    });
    let percentile = |fraction: f64| {
        let rank = fraction * (count - 1) as f64;
        let lower = rank.floor() as usize;
        let upper = rank.ceil() as usize;
        luminances[lower] + (luminances[upper] - luminances[lower]) * rank.fract()
    };
    let mut value = json!({
        "width":image.width(), "height":image.height(), "pixelCount":count,
        "stage":"rendered_srgb_u8_before_jpeg", "rgbUnits":"0–255 encoded sRGB",
        "luminanceUnits":"0–1 linear relative luminance, sRGB transfer and Rec.709 weights",
        "clippingDefinition":"encoded channel equals 0 (shadow) or 255 (highlight); not sensor RAW clipping",
        "meanRGB":mean_rgb, "medianRGB":median_rgb,
        "meanLuminance":luminance_sum / count_float,
        "medianLuminance":(luminances[(count as usize-1)/2] + luminances[count as usize/2])/2.0,
        "clipping": {"red":clipping[0],"green":clipping[1],"blue":clipping[2]},
        "luminancePercentiles":{"p05":percentile(0.05),"p25":percentile(0.25),"p50":percentile(0.5),"p75":percentile(0.75),"p95":percentile(0.95)},
        "percentileMethod":"Linear interpolation at p*(pixelCount-1) in sorted linear luminance",
    });
    if include_histogram {
        value["histogram"] = json!({"red":channels[0].as_slice(),"green":channels[1].as_slice(),"blue":channels[2].as_slice(),
            "linearLuminance":histogram.as_slice(),"bins":256,"smoothed":false,"normalized":false});
    }
    Ok(value)
}

fn white_balance(stats: &Value) -> Value {
    let rgb = stats["meanRGB"].as_array().unwrap();
    let means: Vec<_> = rgb.iter().map(|v| v.as_f64().unwrap()).collect();
    if means.iter().any(|v| *v < 1.0) || stats["meanLuminance"].as_f64().unwrap() < 0.01 {
        return json!({"available":false,"reason":"Patch is too dark or has a zero channel"});
    }
    json!({"available":true,"assumption":"User selected a neutral patch",
        "neutralRGBGainSuggestion":[means[1]/means[0],1.0,means[1]/means[2]],
        "applied":false,"warning":"Rendered sRGB gain ratios are not temperature/tint slider values or sensor calibration; review visually"})
}

fn png(image: &DynamicImage) -> Result<Vec<u8>, String> {
    let mut bytes = std::io::Cursor::new(Vec::new());
    image
        .write_to(&mut bytes, image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    Ok(bytes.into_inner())
}

pub(super) fn content(images: &[DynamicImage]) -> Result<Value, String> {
    let mut total = 0_usize;
    let mut result = Vec::with_capacity(images.len());
    for image in images {
        let bytes = png(image)?;
        total = total
            .checked_add(bytes.len())
            .ok_or("Image payload overflow")?;
        if total > preview::MAX_PREVIEW_BYTES {
            return Err(
                "Combined image payload exceeds 8 MiB; request a smaller maxDimension".into(),
            );
        }
        result.push(json!({"type":"image","data":BASE64.encode(bytes),"mimeType":"image/png"}));
    }
    Ok(Value::Array(result))
}

fn contact_sheet(
    images: &[DynamicImage],
    labels: &[String],
    bound: u32,
) -> Result<DynamicImage, String> {
    if images.is_empty() {
        return Err("Contact sheet needs images".into());
    }
    let font = FontRef::try_from_slice(FONT).map_err(|e| e.to_string())?;
    let columns = if matches!(images.len(), 2 | 4) { 2 } else { 3 };
    let rows = (images.len() as u32).div_ceil(columns);
    let max_width = bound / columns;
    let max_height = bound / rows;
    let label_height = (max_width / 5).clamp(16, 24).min(max_height / 2);
    let thumbnails = images
        .iter()
        .map(|image| image.thumbnail(max_width, max_height - label_height))
        .collect::<Vec<_>>();
    let cell_width = thumbnails.iter().map(DynamicImage::width).max().unwrap();
    let image_height = thumbnails.iter().map(DynamicImage::height).max().unwrap();
    let cell_height = image_height + label_height;
    let mut sheet =
        RgbImage::from_pixel(columns * cell_width, rows * cell_height, Rgb([24, 24, 24]));
    for (index, (image, label)) in images.iter().zip(labels).enumerate() {
        if label.chars().any(|c| {
            c.is_control()
                || font.glyph_id(c).0 == 0
                || (c > '\u{024f}' && !(('\u{2000}'..='\u{206f}').contains(&c)))
        }) {
            return Err("Contact-sheet font cannot display this complete label; use separate images with exact text labels".into());
        }
        let title = format!("{}: {}", (b'A' + index as u8) as char, label);
        let mut scale = 18.0_f32.min(label_height as f32 - 4.0);
        while scale >= 8.0
            && imageproc::drawing::text_size(scale, &font, &title).0 > cell_width.saturating_sub(8)
        {
            scale -= 1.0;
        }
        if scale < 8.0 {
            return Err("Complete contact-sheet label does not fit; increase maxDimension or use separate images".into());
        }
        let x = index as u32 % columns * cell_width;
        let y = index as u32 / columns * cell_height;
        imageproc::drawing::draw_text_mut(
            &mut sheet,
            Rgb([240, 240, 240]),
            (x + 4) as i32,
            (y + 2) as i32,
            scale,
            &font,
            &title,
        );
        let thumb = image
            .thumbnail(
                cell_width.min(image.width()),
                image_height.min(image.height()),
            )
            .to_rgb8();
        imageops::overlay(
            &mut sheet,
            &thumb,
            (x + (cell_width - thumb.width()) / 2) as i64,
            (y + label_height + (image_height - thumb.height()) / 2) as i64,
        );
    }
    Ok(DynamicImage::ImageRgb8(sheet))
}

pub(super) fn geometry(value: &Value) -> Value {
    let fields = [
        "crop",
        "orientationSteps",
        "rotation",
        "flipHorizontal",
        "flipVertical",
        "transformDistortion",
        "transformVertical",
        "transformHorizontal",
        "transformRotate",
        "transformAspect",
        "transformScale",
        "transformXOffset",
        "transformYOffset",
        "guidedPerspective",
        "lensDistortionParams",
        "lensDistortionAmount",
        "lensDistortionEnabled",
        "lensNoZoomOut",
        "lensTcaAmount",
        "lensTcaEnabled",
    ];
    let mut geometry: serde_json::Map<String, Value> = fields
        .into_iter()
        .map(|key| (key.to_string(), value[key].clone()))
        .collect();
    let mode = value["lensCorrectionMode"].as_str().unwrap_or("manual");
    geometry.insert("lensCorrectionMode".into(), json!(mode));
    geometry.insert(
        "cameraLensCorrectionVersion".into(),
        json!(crate::adjustments::rapidroom_lens::auto_policy_version(
            value
        )),
    );
    Value::Object(geometry)
}

fn native_region(
    arguments: &Value,
) -> Result<(Option<PixelRegion>, Option<preview::Region>), String> {
    let value = arguments.get("region").ok_or("region is required")?;
    let units = match arguments.get("regionUnits") {
        None => {
            if ["x", "y", "width", "height"].iter().any(|key| {
                value[key]
                    .as_f64()
                    .is_some_and(|number| number.fract() != 0.0)
            }) {
                "fraction"
            } else {
                "pixels"
            }
        }
        Some(value) => value
            .as_str()
            .ok_or("regionUnits must be pixels or fraction")?,
    };
    match units {
        "pixels" => Ok((Some(pixel_region(value)?), None)),
        "fraction" => Ok((None, preview::region(arguments)?)),
        _ => Err("regionUnits must be pixels or fraction".into()),
    }
}

fn bounded_region(
    image: DynamicImage,
    fraction: Option<preview::Region>,
    bound: u32,
) -> DynamicImage {
    let image = preview::crop(image, fraction);
    if image.width() > bound || image.height() > bound {
        image.resize(bound, bound, imageops::FilterType::Lanczos3)
    } else {
        image
    }
}

pub(super) fn tool_definitions() -> Vec<Value> {
    let fractions = json!({"type":"object","additionalProperties":false,"properties":{
        "x":{"type":"number","minimum":0,"maximum":1},"y":{"type":"number","minimum":0,"maximum":1},
        "width":{"type":"number","exclusiveMinimum":0,"maximum":1},"height":{"type":"number","exclusiveMinimum":0,"maximum":1}},
        "required":["x","y","width","height"]});
    let mut definitions = Vec::new();
    for (name, description) in [
        (
            "analyze",
            "Read exact rendered sRGB clipping, RGB/linear-luminance means and medians, and luminance percentiles. Optional histogram:true adds four unsmoothed 256-bin histograms. Does not change edits.",
        ),
        (
            "sample_region",
            "Read mean/median rendered RGB and linear luminance in a fractional rectangle. Optional neutral-patch RGB gain suggestion is read-only and is not temperature/tint slider calibration.",
        ),
        (
            "render_region",
            "Return a native 1:1 crop after edit geometry. region accepts pixels or fractions; regionUnits disambiguates integer fractions (default: pixels for all-integer rectangles), at most 2048 pixels per edge, without upsampling or changing edits/history/revision.",
        ),
        (
            "soft_proof",
            "Show the photo through a local printer/paper ICC profile and report the percentage of pixels it cannot reproduce, marked magenta in the returned image. Assumes an sRGB display. View only: never changes edits or exports.",
        ),
        (
            "render_compare",
            "Render 2–6 temporary patches or existing virtual copies of the active photo, each with its own crop/orientation/lens geometry and aspect ratio. Fractional regions are cropped at native resolution before sizing to maxDimension (never upsampled). Return a labelled contact sheet or separate images. Never applies edits.",
        ),
    ] {
        let mut properties = json!({"imagePath":{"type":"string"},"expectedRevision":{"type":"string","description":"Advisory; renders the latest edit and returns its editRevision even when this revision is stale."},
            "maxDimension":{"type":"integer","minimum":128,"maximum":4096,"default":1280},
            "stage":{"type":"string","enum":["edited","original"],"default":"edited"},"region":fractions});
        let mut required = vec!["imagePath"];
        if matches!(name, "analyze" | "sample_region") {
            properties["histogram"] = json!({"type":"boolean","default":false,"description":"Include four unsmoothed 256-bin pixel-count histograms."});
        }
        if name == "sample_region" {
            properties["regions"] = json!({"type":"array","minItems":1,"maxItems":16,"description":"Batch of labelled fractional rectangles, measured from ONE shared render. Use region OR regions.","items":{"type":"object","additionalProperties":false,"properties":{
                "label":{"type":"string","minLength":1,"maxLength":80},
                "x":{"type":"number","minimum":0,"maximum":1},"y":{"type":"number","minimum":0,"maximum":1},
                "width":{"type":"number","exclusiveMinimum":0,"maximum":1},"height":{"type":"number","exclusiveMinimum":0,"maximum":1}},"required":["label","x","y","width","height"]}});
            properties["suggestWhiteBalance"] = json!({"type":"boolean","default":false});
        }
        if name == "render_region" {
            properties.as_object_mut().unwrap().remove("maxDimension");
            properties["region"] = json!({"type":"object","additionalProperties":false,"properties":{
                "x":{"type":"integer","minimum":0},"y":{"type":"integer","minimum":0},
                "width":{"type":"integer","minimum":1,"maximum":2048},"height":{"type":"integer","minimum":1,"maximum":2048}},
                "required":["x","y","width","height"]});
            let pixels = properties["region"].clone();
            properties["region"] = json!({"anyOf":[pixels, fractions]});
            properties["regionUnits"] = json!({"type":"string","enum":["pixels","fraction"],"description":"If omitted, rectangles containing non-integer values use fractions; all-integer rectangles use pixels. Fractions map floor(start) and ceil(end) in the native rendered image; resolved edges must be at most 2048 pixels."});
            required.push("region");
        }
        if name == "soft_proof" {
            properties["proof"] = json!({"type":"object","additionalProperties":false,"required":["profilePath"],"properties":{
                "profilePath":{"type":"string","description":"Absolute path of an RGB or CMYK printer/paper (output class) .icc or .icm file."},
                "intent":{"type":"string","enum":["relative","perceptual"],"default":"relative"},
                "blackPointCompensation":{"type":"boolean","default":true},
                "simulatePaper":{"type":"boolean","default":false,"description":"Show the paper's own white."},
                "gamutWarning":{"type":"boolean","default":true,"description":"false returns the proof without marks and percentage."}}});
            required.push("proof");
        }
        if name == "render_compare" {
            properties.as_object_mut().unwrap().remove("stage");
            properties["separateImages"] = json!({"type":"boolean","default":false});
            properties["historyIndex"] = json!({"type":"integer","minimum":0,"description":"Use this active editor history snapshot as the base for variants; no undo or sidecar writes."});
            properties["variants"] = json!({"type":"array","minItems":2,"maxItems":6,"items":{
                "type":"object","additionalProperties":false,"properties":{
                    "name":{"type":"string","minLength":1,"maxLength":80},"imagePath":{"type":"string"},
                    "historyIndex":{"type":"integer","minimum":0,"description":"Read an active image history snapshot for this variant; cannot combine with imagePath."},
                    "changes":{"type":"object"}}}});
            required.push("variants");
        }
        definitions.push(json!({"name":name,"description":description,"annotations":{"readOnlyHint":true,"destructiveHint":false},
            "inputSchema":{"type":"object","additionalProperties":false,"properties":properties,"required":required}}));
    }
    definitions
}

fn snapshot(app: &AppHandle, arguments: &Value) -> Result<Value, String> {
    tools::get_image_state(app, arguments)
}

fn stage_adjustments(arguments: &Value, current: &Value) -> Result<Value, String> {
    let stage = match arguments.get("stage") {
        None => "edited",
        Some(value) => value.as_str().ok_or("stage must be a string")?,
    };
    match stage {
        "edited" => Ok(current.clone()),
        "original" => tools::aligned_original_adjustments_for(current),
        _ => Err("stage must be edited or original".into()),
    }
}

fn proof_options(arguments: &Value) -> Result<PrintProfileOptions, String> {
    let mut proof = arguments["proof"].clone();
    if let Some(proof) = proof.as_object_mut() {
        proof.entry("gamutWarning").or_insert(json!(true));
    }
    serde_json::from_value(proof).map_err(|error| format!("Invalid proof: {error}"))
}

fn proof(image: &DynamicImage, options: &PrintProfileOptions) -> Result<Value, String> {
    let mut image = image.to_rgba8();
    let marked = soft_proof(&mut image, options)?;
    let pixels = u64::from(image.width()) * u64::from(image.height());
    let percent = options
        .gamut_warning
        .then(|| marked as f64 * 100.0 / pixels as f64);
    let image = DynamicImage::ImageRgb8(DynamicImage::ImageRgba8(image).to_rgb8());
    Ok(
        json!({"width":image.width(),"height":image.height(),"outOfGamutPercent":percent,
        "content":content(&[image])?}),
    )
}

pub(super) async fn call(app: &AppHandle, name: &str, arguments: &Value) -> Result<Value, String> {
    let state = snapshot(app, arguments)?;
    let path = tools::required_image_path(arguments)?;
    if name == "render_compare" {
        return compare(app, arguments, &state).await;
    }
    let parameters = stage_adjustments(arguments, &state["adjustments"])?;
    let proofing = (name == "soft_proof")
        .then(|| proof_options(arguments))
        .transpose()?;
    let suggest = name == "sample_region" && preview::option(arguments, "suggestWhiteBalance")?;
    let histogram =
        matches!(name, "analyze" | "sample_region") && preview::option(arguments, "histogram")?;
    let (native, native_fraction) = if name == "render_region" {
        native_region(arguments)?
    } else {
        (None, None)
    };
    let regions = if name == "sample_region" {
        sample_regions(arguments)?
    } else {
        None
    };
    let target = if name == "render_region" {
        0
    } else {
        dimension(arguments)?
    };
    let fraction = if name == "render_region" {
        native_fraction
    } else {
        preview::region(arguments)?
    };
    if name == "sample_region" && fraction.is_none() && regions.is_none() {
        return Err("region is required".into());
    }
    let image = crate::render::commands::generate_measurement_pixels_for_path(
        path.clone(),
        parameters,
        target,
        native.map(|r| (r.x, r.y, r.width, r.height)),
        app.clone(),
    )
    .await?;
    let mut value = if let Some(regions) = regions {
        sample_batch(&image, regions, histogram, suggest)?
    } else if let Some(options) = proofing {
        proof(&preview::crop(image, fraction), &options)?
    } else if name == "render_region" {
        let image = preview::crop(image, fraction);
        if image.width() > 2048 || image.height() > 2048 {
            return Err(
                "Native region is limited to 2048 pixels per edge; request a smaller fraction"
                    .into(),
            );
        }
        json!({"width":image.width(),"height":image.height(),"nativePixels":true,
            "coordinates":"pixels of the full rendered image after edit geometry/crop","content":content(&[image])?})
    } else {
        let image = preview::crop(image, fraction);
        let mut value = statistics(&image, histogram)?;
        if suggest {
            value["whiteBalanceSuggestion"] = white_balance(&value);
        }
        value
    };
    tools::ensure_read_state(app, arguments, &state).await?;
    value["imagePath"] = json!(path);
    value["editRevision"] = state["editRevision"].clone();
    value["region"] = arguments.get("region").cloned().unwrap_or(Value::Null);
    value["stage"] = json!(
        arguments
            .get("stage")
            .and_then(Value::as_str)
            .unwrap_or("edited")
    );
    Ok(value)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SampleRegion {
    label: String,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}
fn sample_regions(arguments: &Value) -> Result<Option<Vec<SampleRegion>>, String> {
    let Some(regions) = arguments.get("regions") else {
        return Ok(None);
    };
    if arguments.get("region").is_some() {
        return Err("Use region or regions, not both".into());
    }
    let regions: Vec<SampleRegion> =
        serde_json::from_value(regions.clone()).map_err(|e| e.to_string())?;
    if regions.is_empty() || regions.len() > 16 {
        return Err("regions must contain 1–16 rectangles".into());
    }
    for r in &regions {
        if r.label.trim().is_empty()
            || r.label.chars().count() > 80
            || r.label.chars().any(char::is_control)
        {
            return Err("Region labels must be 1–80 printable characters".into());
        }
        preview::region(&json!({"region":{"x":r.x,"y":r.y,"width":r.width,"height":r.height}}))?;
    }
    Ok(Some(regions))
}
fn sample_batch(
    image: &DynamicImage,
    regions: Vec<SampleRegion>,
    histogram: bool,
    suggest: bool,
) -> Result<Value, String> {
    let mut total = 0u64;
    let mut samples = Vec::with_capacity(regions.len());
    let mut shared = json!({});
    for r in regions {
        let region = json!({"x":r.x,"y":r.y,"width":r.width,"height":r.height});
        let crop = preview::crop(image.clone(), preview::region(&json!({"region":region}))?);
        total += u64::from(crop.width()) * u64::from(crop.height());
        if total > 32_000_000 {
            return Err(
                "Combined samples exceed 32 million pixels; reduce maxDimension or regions".into(),
            );
        }
        let mut value = statistics(&crop, histogram)?;
        for key in [
            "rgbUnits",
            "luminanceUnits",
            "clippingDefinition",
            "percentileMethod",
        ] {
            if let Some(field) = value.as_object_mut().unwrap().remove(key) {
                shared[key] = field;
            }
        }
        if suggest {
            let mut suggestion = white_balance(&value);
            for key in ["assumption", "warning"] {
                if let Some(field) = suggestion.as_object_mut().unwrap().remove(key) {
                    shared["whiteBalanceAdvice"][key] = field;
                }
            }
            value["whiteBalanceSuggestion"] = suggestion;
        }
        value["label"] = json!(r.label);
        value["region"] = region;
        samples.push(value);
    }
    shared["samples"] = json!(samples);
    shared["sharedRender"] = json!(true);
    shared["renderWidth"] = json!(image.width());
    shared["renderHeight"] = json!(image.height());
    Ok(shared)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Variant {
    name: Option<String>,
    #[serde(rename = "imagePath")]
    path: Option<String>,
    changes: Option<Value>,
    #[serde(rename = "historyIndex")]
    history_index: Option<u64>,
}

fn copy_parameters(
    active_path: &str,
    path: &str,
    current: &Value,
) -> Result<(Value, String), String> {
    use std::io::Read;
    let id = path
        .rsplit_once("?vc=")
        .map(|(_, id)| id)
        .ok_or("Variant imagePath must be an existing virtual copy")?;
    if id.is_empty()
        || id.len() > 128
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err("Invalid virtual copy identifier".into());
    }
    let (source, sidecar) = crate::library::sidecars::parse_virtual_path(path);
    let (active, _) = crate::library::sidecars::parse_virtual_path(active_path);
    if std::fs::canonicalize(&source).map_err(|e| e.to_string())?
        != std::fs::canonicalize(active).map_err(|e| e.to_string())?
    {
        return Err("Comparison virtual copies must share the active photo source".into());
    }
    let parameters = if path == active_path {
        current.clone()
    } else {
        // load_metadata and load_sidecar can write XMP or heal files; this path only reads a bounded snapshot.
        let file = std::fs::File::open(sidecar).map_err(|e| e.to_string())?;
        let mut bytes = Vec::new();
        file.take(12 * 1024 * 1024 + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        if bytes.len() > 12 * 1024 * 1024 {
            return Err("Virtual copy sidecar exceeds 12 MiB".into());
        }
        let mut metadata: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        crate::metadata::rapidroom_sidecar::keep_old_lens_scale(&mut metadata);
        if !metadata["adjustments"].is_object() {
            return Err("Virtual copy has no adjustment snapshot".into());
        }
        adjustments::merge_adjustments(
            tools::original_adjustments_for(&metadata["adjustments"])?,
            metadata["adjustments"].clone(),
        )?
    };
    // Match the current GUI reference label. Named-copy support belongs to #120.
    let label = format!(
        "{} (VC)",
        source.file_name().unwrap_or_default().to_string_lossy()
    );
    Ok((parameters, label))
}

async fn compare(app: &AppHandle, arguments: &Value, state: &Value) -> Result<Value, String> {
    let path = tools::required_image_path(arguments)?;
    let variants: Vec<Variant> = serde_json::from_value(
        arguments
            .get("variants")
            .cloned()
            .ok_or("variants is required")?,
    )
    .map_err(|e| format!("Invalid variants: {e}"))?;
    if !(2..=6).contains(&variants.len()) {
        return Err("Comparison requires 2–6 variants".into());
    }
    let bound = dimension(arguments)?;
    let fraction = preview::region(arguments)?;
    let separate = preview::option(arguments, "separateImages")?;
    let base_history = if let Some(index) = tools::history_index(arguments)? {
        Some(tools::history_snapshot(app, &path, index).await?)
    } else {
        None
    };
    let base = base_history
        .as_ref()
        .map_or(&state["adjustments"], |snapshot| &snapshot["adjustments"]);
    let mut prepared = Vec::new();
    let mut receipts = Vec::new();
    for (index, variant) in variants.into_iter().enumerate() {
        if variant.path.is_some() && variant.history_index.is_some() {
            return Err("A comparison variant cannot combine imagePath with historyIndex".into());
        }
        let history_index = variant.history_index.or_else(|| {
            base_history
                .as_ref()
                .and_then(|snapshot| snapshot["historyIndex"].as_u64())
        });
        let historical = variant.path.is_none() && history_index.is_some();
        let mut history_revision = base_history
            .as_ref()
            .map(|snapshot| snapshot["historyRevision"].clone());
        let (mut parameters, label) = if let Some(copy) = variant.path {
            let (parameters, label) = copy_parameters(&path, &copy, &state["adjustments"])?;
            if variant.name.as_ref().is_some_and(|name| name != &label) {
                return Err("Virtual-copy name must match its GUI label".into());
            }
            (parameters, label)
        } else if let Some(history_index) = variant.history_index {
            let history = tools::history_snapshot(app, &path, history_index).await?;
            history_revision = Some(history["historyRevision"].clone());
            (
                history["adjustments"].clone(),
                variant
                    .name
                    .unwrap_or_else(|| format!("History {history_index}")),
            )
        } else {
            (
                base.clone(),
                variant
                    .name
                    .unwrap_or_else(|| format!("Variant {}", (b'A' + index as u8) as char)),
            )
        };
        let label = crate::app::assistant_text::display(&label);
        if label.trim().is_empty()
            || label.chars().count() > 80
            || label.chars().any(char::is_control)
        {
            return Err("Variant names must be 1–80 characters without control characters".into());
        }
        let baseline = parameters.clone();
        if let Some(changes) = variant.changes {
            parameters = adjustments::merge_adjustments(parameters, changes)?;
        }
        adjustments::validate_adjustments_with_baseline(&parameters, Some(&baseline))?;
        receipts.push(
            json!({"renderRevision":adjustments::revision_for(&path, &parameters),
            "historyIndex":if historical {history_index} else {None},
            "historyRevision":if historical {history_revision} else {None}}),
        );
        prepared.push((parameters, label));
    }
    let mut images = Vec::new();
    let mut labels = Vec::new();
    let mut geometries = Vec::new();
    for (parameters, label) in prepared {
        geometries.push(geometry(&parameters));
        let image = crate::render::commands::generate_measurement_pixels_for_path(
            path.clone(),
            parameters,
            if fraction.is_some() { 0 } else { bound },
            None,
            app.clone(),
        )
        .await?;
        let image = bounded_region(image, fraction, bound);
        images.push(image);
        labels.push(label);
    }
    let dimensions = images
        .iter()
        .map(|image| json!([image.width(), image.height()]))
        .collect::<Vec<_>>();
    let output = if separate {
        images
    } else {
        vec![contact_sheet(&images, &labels, bound)?]
    };
    let mut encoded = content(&output)?;
    if separate {
        let mapping = labels
            .iter()
            .enumerate()
            .map(|(i, label)| format!("{}: {}", (b'A' + i as u8) as char, label))
            .collect::<Vec<_>>()
            .join("\n");
        encoded.as_array_mut().unwrap().insert(
            0,
            json!({"type":"text","text":format!("Images follow in this order:\n{mapping}")}),
        );
    }
    tools::ensure_read_state(app, arguments, state).await?;
    Ok(
        json!({"imagePath":path,"editRevision":state["editRevision"],"labels":labels,"variantDimensions":dimensions,"variants":receipts,
        "identifiers":(0..labels.len()).map(|i|((b'A'+i as u8) as char).to_string()).collect::<Vec<_>>(),
        "separateImages":separate,"width":output[0].width(),"height":output[0].height(),"content":encoded,
        "readOnly":true,"geometry":"each variant rendered with its own crop/orientation/lens geometry","variantGeometry":geometries,"mimeType":"image/png"}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::GenericImageView;

    fn same_geometry_value(left: &Value, right: &Value) -> bool {
        match (left, right) {
            (Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
            (Value::Array(a), Value::Array(b)) => {
                a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same_geometry_value(a, b))
            }
            (Value::Object(a), Value::Object(b)) => {
                a.len() == b.len()
                    && a.iter().all(|(key, value)| {
                        b.get(key)
                            .is_some_and(|other| same_geometry_value(value, other))
                    })
            }
            _ => left == right,
        }
    }

    #[test]
    fn summary_keeps_exact_statistics_and_percentiles_without_histogram_echoes() {
        let image = DynamicImage::ImageRgb8(RgbImage::from_fn(2, 1, |x, _| {
            Rgb([if x == 0 { 0 } else { 255 }; 3])
        }));
        let summary = statistics(&image, false).unwrap();
        let mut full = statistics(&image, true).unwrap();
        assert!(summary.get("histogram").is_none());
        assert_eq!(summary["luminancePercentiles"]["p05"], json!(0.05));
        assert_eq!(summary["luminancePercentiles"]["p95"], json!(0.95));
        assert!(
            serde_json::to_vec(&summary).unwrap().len() * 2
                < serde_json::to_vec(&full).unwrap().len()
        );
        full.as_object_mut().unwrap().remove("histogram");
        assert_eq!(summary, full);
    }

    #[test]
    fn comparison_grid_tracks_landscape_portrait_and_three_tile_geometry() {
        for (count, width, height, expected) in [
            (4, 1000, 666, (1000, 714)),
            (4, 666, 1000, (634, 1000)),
            (3, 1000, 666, (999, 246)),
        ] {
            let images =
                vec![
                    DynamicImage::ImageRgb8(RgbImage::from_pixel(width, height, Rgb([90, 30, 40])));
                    count
                ];
            let labels = vec![String::from("Current"); count];
            let sheet = contact_sheet(&images, &labels, 1000).unwrap();
            assert_eq!(sheet.dimensions(), expected);
            assert!(sheet.width() <= 1000 && sheet.height() <= 1000);
        }
    }

    #[test]
    fn mixed_crop_aspects_are_letterboxed_without_losing_any_image() {
        let images = vec![
            DynamicImage::ImageRgb8(RgbImage::from_pixel(300, 400, Rgb([255, 0, 0]))),
            DynamicImage::ImageRgb8(RgbImage::from_pixel(225, 400, Rgb([0, 0, 255]))),
            DynamicImage::ImageRgb8(RgbImage::from_pixel(400, 225, Rgb([0, 255, 0]))),
        ];
        let sheet = contact_sheet(
            &images,
            &["Feed".into(), "Story".into(), "Wide".into()],
            900,
        )
        .unwrap()
        .to_rgb8();
        assert!(sheet.width() <= 900 && sheet.height() <= 900);
        for color in [Rgb([255, 0, 0]), Rgb([0, 0, 255]), Rgb([0, 255, 0])] {
            assert!(sheet.pixels().any(|pixel| *pixel == color));
        }
    }

    #[test]
    fn contact_sheet_keeps_small_native_tiles_at_one_to_one() {
        let image = DynamicImage::ImageRgb8(RgbImage::from_pixel(16, 12, Rgb([90, 30, 40])));
        let sheet = contact_sheet(&[image.clone(), image], &["A".into(), "B".into()], 512)
            .unwrap()
            .to_rgb8();
        assert_eq!(
            sheet
                .pixels()
                .filter(|pixel| **pixel == Rgb([90, 30, 40]))
                .count(),
            2 * 16 * 12
        );
    }

    #[test]
    fn region_comparison_sizes_the_native_crop_and_never_upsamples() {
        let fraction =
            preview::region(&json!({"region":{"x":0.55,"y":0.5,"width":0.45,"height":0.5}}))
                .unwrap();
        let image = DynamicImage::ImageRgb8(RgbImage::new(4000, 3000));
        let region = bounded_region(image, fraction, 900);
        assert_eq!(region.dimensions(), (900, 750));
        let tiny = DynamicImage::ImageRgb8(RgbImage::from_pixel(20, 10, Rgb([128, 0, 0])));
        assert_eq!(bounded_region(tiny, None, 900).dimensions(), (20, 10));
    }

    #[test]
    fn fractional_native_region_round_trips_to_the_same_integer_pixels() {
        let image = DynamicImage::ImageRgb8(RgbImage::from_fn(100, 80, |x, y| {
            Rgb([x as u8, y as u8, 0])
        }));
        let (_, fraction) =
            native_region(&json!({"region":{"x":0.25,"y":0.25,"width":0.5,"height":0.5}})).unwrap();
        let selected = preview::crop(image.clone(), fraction);
        assert_eq!(selected.dimensions(), (50, 40));
        assert_eq!(selected.to_rgb8(), image.crop_imm(25, 20, 50, 40).to_rgb8());
        let (pixels, fraction) =
            native_region(&json!({"region":{"x":0,"y":0,"width":1,"height":1}})).unwrap();
        assert_eq!(pixels.unwrap().width, 1);
        assert!(fraction.is_none());
        let (_, fraction) = native_region(
            &json!({"regionUnits":"fraction","region":{"x":0,"y":0,"width":1,"height":1}}),
        )
        .unwrap();
        assert_eq!(
            preview::crop(image.clone(), fraction).to_rgb8(),
            image.to_rgb8()
        );
        for invalid in [
            json!({"regionUnits":"fraction","region":{"x":0.9,"y":0,"width":0.2,"height":0.5}}),
            json!({"regionUnits":"pixels","region":{"x":0.5,"y":0,"width":1,"height":1}}),
            json!({"regionUnits":"unknown","region":{"x":0,"y":0,"width":1,"height":1}}),
            json!({"region":{"x":0,"y":0,"width":0,"height":0.5}}),
        ] {
            assert!(native_region(&invalid).is_err());
        }
    }

    #[test]
    fn batched_samples_match_independent_regions_of_one_render() {
        let image = DynamicImage::ImageRgb8(RgbImage::from_fn(20, 10, |x, _| {
            if x < 10 {
                Rgb([30, 60, 90])
            } else {
                Rgb([150, 180, 210])
            }
        }));
        let args = json!({"regions":[{"label":"left","x":0,"y":0,"width":0.5,"height":1},{"label":"right","x":0.5,"y":0,"width":0.5,"height":1}]});
        let samples =
            sample_batch(&image, sample_regions(&args).unwrap().unwrap(), true, true).unwrap();
        for (i, region) in args["regions"].as_array().unwrap().iter().enumerate() {
            let mut rect = region.clone();
            rect.as_object_mut().unwrap().remove("label");
            let crop = preview::crop(
                image.clone(),
                preview::region(&json!({"region":rect})).unwrap(),
            );
            let single = statistics(&crop, true).unwrap();
            assert_eq!(samples["samples"][i]["meanRGB"], single["meanRGB"]);
            assert_eq!(samples["samples"][i]["histogram"], single["histogram"]);
            assert_eq!(
                samples["samples"][i]["whiteBalanceSuggestion"]["neutralRGBGainSuggestion"],
                white_balance(&single)["neutralRGBGainSuggestion"]
            );
        }
        assert_ne!(
            samples["samples"][0]["meanRGB"],
            samples["samples"][1]["meanRGB"]
        );
        assert!(sample_regions(&json!({"region":{},"regions":[]})).is_err());
        assert!(
            sample_regions(
                &json!({"regions":[{"label":"outside","x":0.9,"y":0,"width":0.2,"height":1}]})
            )
            .is_err()
        );
    }

    #[test]
    fn all_sixteen_batch_labels_and_protocol_fields_survive_projection() {
        let image = DynamicImage::ImageRgb8(RgbImage::from_pixel(2, 2, Rgb([30, 60, 90])));
        let regions = (0..16)
            .map(|i| SampleRegion {
                label: format!("Patch{i} {}", "z".repeat(65)),
                x: 0.,
                y: 0.,
                width: 1.,
                height: 1.,
            })
            .collect();
        let raw = sample_batch(&image, regions, true, true).unwrap();
        let projected = crate::app::assistant_text::project(&raw);
        assert_eq!(projected["sharedRender"], true);
        assert_eq!(projected["samples"].as_array().unwrap().len(), 16);
        for (a, b) in raw["samples"]
            .as_array()
            .unwrap()
            .iter()
            .zip(projected["samples"].as_array().unwrap())
        {
            assert_eq!(a["label"], b["label"]);
            assert_eq!(a["meanRGB"], b["meanRGB"]);
            assert_eq!(a["whiteBalanceSuggestion"], b["whiteBalanceSuggestion"]);
        }
        let id = "a".repeat(64);
        let projected = crate::app::assistant_text::project(
            &json!({"caption":"x".repeat(9000),"maskId":id,"subMaskId":id,"coordinateSpace":"view","kind":"subject"}),
        );
        assert_eq!(projected["maskId"], id);
        assert_eq!(projected["subMaskId"], id);
        assert_eq!(projected["coordinateSpace"], "view");
    }

    #[test]
    fn soft_proof_reports_the_unprintable_share_and_refuses_unknown_options() {
        let (file, _) = crate::rapidroom::print_proof::tests::fixture();
        let path = file.path().to_str().unwrap();
        let image = DynamicImage::ImageRgb8(RgbImage::from_pixel(4, 2, Rgb([120, 110, 100])));
        let options = proof_options(&json!({"proof":{"profilePath":path}})).unwrap();
        let report = proof(&image, &options).unwrap();
        assert_eq!(report["outOfGamutPercent"], 0.0);
        assert_eq!(report["content"][0]["type"], "image");
        let plain = json!({"proof":{"profilePath":path,"gamutWarning":false}});
        let report = proof(&image, &proof_options(&plain).unwrap()).unwrap();
        assert!(report["outOfGamutPercent"].is_null());
        for bad in [json!({}), json!({"proof":{"profilePath":path,"rgb":1}})] {
            assert!(proof_options(&bad).is_err());
        }
    }

    #[test]
    fn red_pixels_keep_channel_identity_and_rec709_luminance() {
        let image = DynamicImage::ImageRgb8(RgbImage::from_pixel(1, 1, Rgb([255, 0, 0])));
        let value = statistics(&image, true).unwrap();
        assert_eq!(value["meanRGB"], json!([255.0, 0.0, 0.0]));
        assert_eq!(value["meanLuminance"], json!(0.2126));
        assert_eq!(value["clipping"]["red"]["highlightPercent"], json!(100.0));
        assert_eq!(value["clipping"]["green"]["shadowPercent"], json!(100.0));
        assert_eq!(value["histogram"]["blue"][0], json!(1));
    }

    #[test]
    fn color_patches_preserve_geometry_and_invalid_copy_ids_are_refused_before_io() {
        let current =
            json!({"exposure":0,"rotation":0,"crop":{"x":1,"y":2,"width":20,"height":10}});
        let mut alternative = current.clone();
        alternative["exposure"] = json!(0.5);
        assert_eq!(geometry(&current), geometry(&alternative));
        alternative["rotation"] = json!(90);
        assert_ne!(geometry(&current), geometry(&alternative));
        alternative["rotation"] = json!(0.0);
        assert!(same_geometry_value(
            &geometry(&current),
            &geometry(&alternative)
        ));
        let mut camera = current.clone();
        camera["lensCorrectionMode"] = json!("auto");
        camera["cameraLensCorrectionVersion"] = json!(1);
        let original = stage_adjustments(&json!({"stage":"original"}), &camera).unwrap();
        assert!(same_geometry_value(
            &geometry(&camera),
            &geometry(&original)
        ));
        camera["cameraLensCorrectionVersion"] = json!(0);
        assert!(!same_geometry_value(
            &geometry(&camera),
            &geometry(&original)
        ));
        for path in [
            "/not-a-photo?vc=../../secret",
            "/not-a-photo?vc=",
            "/not-a-photo",
        ] {
            assert!(copy_parameters("/not-a-photo", path, &current).is_err());
        }
    }

    #[test]
    fn saved_virtual_copy_and_original_preserve_legacy_or_explicit_exposure_policy() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("photo.png");
        RgbImage::from_pixel(2, 1, Rgb([90, 30, 40]))
            .save(&source)
            .unwrap();
        let active = source.to_str().unwrap();
        let copy = format!("{active}?vc=saved");
        let (_, sidecar) = crate::library::sidecars::parse_virtual_path(&copy);
        let source_bytes = std::fs::read(&source).unwrap();
        let source_modified = source.metadata().unwrap().modified().unwrap();
        for (saved_policy, baseline, camera) in [
            (json!({}), false, false),
            (json!({"baselineExposure":true}), true, false),
            (
                json!({"baselineExposure":false,"cameraExposureCompensation":true}),
                false,
                true,
            ),
            (
                json!({"baselineExposure":true,"cameraExposureCompensation":false}),
                true,
                false,
            ),
            (
                json!({"baselineExposure":true,"cameraExposureCompensation":true}),
                true,
                true,
            ),
        ] {
            let mut saved = json!({"exposure":1.25,"rotation":90,"toneMapper":"linear"});
            saved
                .as_object_mut()
                .unwrap()
                .extend(saved_policy.as_object().unwrap().clone());
            let bytes = serde_json::to_vec(&json!({"version":1,"adjustments":saved})).unwrap();
            std::fs::write(&sidecar, &bytes).unwrap();
            let modified = sidecar.metadata().unwrap().modified().unwrap();
            let fresh_active = tools::original_adjustments().unwrap();
            let (parameters, _) = copy_parameters(active, &copy, &fresh_active).unwrap();
            assert_eq!(parameters["exposure"], json!(1.25));
            assert_eq!(parameters["baselineExposure"], json!(baseline));
            assert_eq!(parameters["cameraExposureCompensation"], json!(camera));
            for selected in [&saved, &parameters] {
                let original = stage_adjustments(&json!({"stage":"original"}), selected).unwrap();
                assert_eq!(original["exposure"], json!(0));
                assert_eq!(original["baselineExposure"], json!(baseline));
                assert_eq!(original["cameraExposureCompensation"], json!(camera));
                assert_eq!(geometry(&original), geometry(selected));
                assert_eq!(original["toneMapper"], selected["toneMapper"]);
            }
            assert_eq!(std::fs::read(&sidecar).unwrap(), bytes);
            assert_eq!(sidecar.metadata().unwrap().modified().unwrap(), modified);
        }
        assert_eq!(std::fs::read(&source).unwrap(), source_bytes);
        assert_eq!(
            source.metadata().unwrap().modified().unwrap(),
            source_modified
        );
    }

    #[test]
    fn incompressible_image_payload_is_refused_at_the_byte_limit() {
        let noise = RgbImage::from_fn(2048, 2048, |x, y| {
            let mut n = (y * 2048 + x).wrapping_add(0x9e3779b9);
            n = (n ^ (n >> 16)).wrapping_mul(0x85ebca6b);
            n = (n ^ (n >> 13)).wrapping_mul(0xc2b2ae35);
            n ^= n >> 16;
            Rgb([n as u8, (n >> 8) as u8, (n >> 16) as u8])
        });
        assert!(
            content(&[DynamicImage::ImageRgb8(noise)])
                .unwrap_err()
                .contains("8 MiB")
        );
    }

    #[test]
    fn known_black_and_white_pixels_have_exact_clipping_histograms_and_even_medians() {
        let image = DynamicImage::ImageRgb8(RgbImage::from_fn(2, 1, |x, _| {
            if x == 0 {
                Rgb([0, 0, 0])
            } else {
                Rgb([255, 255, 255])
            }
        }));
        let value = statistics(&image, true).unwrap();
        assert_eq!(value["meanRGB"], json!([127.5, 127.5, 127.5]));
        assert_eq!(value["medianRGB"], json!([127.5, 127.5, 127.5]));
        assert_eq!(value["meanLuminance"], json!(0.5));
        assert_eq!(value["medianLuminance"], json!(0.5));
        for channel in ["red", "green", "blue"] {
            assert_eq!(value["clipping"][channel]["shadowPercent"], json!(50.0));
            assert_eq!(value["clipping"][channel]["highlightPercent"], json!(50.0));
            assert_eq!(value["histogram"][channel][0], json!(1));
            assert_eq!(value["histogram"][channel][255], json!(1));
        }
    }

    #[test]
    fn luminance_uses_the_srgb_transfer_and_neutral_suggestion_never_applies() {
        let image = DynamicImage::ImageRgb8(RgbImage::from_pixel(1, 1, Rgb([128, 128, 128])));
        let value = statistics(&image, true).unwrap();
        assert!((value["meanLuminance"].as_f64().unwrap() - 0.21586050011389926).abs() < 1e-12);
        assert_eq!(value["meanLuminance"], value["medianLuminance"]);
        assert_eq!(
            white_balance(&value)["neutralRGBGainSuggestion"],
            json!([1.0, 1.0, 1.0])
        );
        assert_eq!(white_balance(&value)["applied"], json!(false));
        let black = DynamicImage::ImageRgb8(RgbImage::from_pixel(1, 1, Rgb([0, 0, 0])));
        assert_eq!(
            white_balance(&statistics(&black, true).unwrap())["available"],
            json!(false)
        );
    }

    #[test]
    fn native_regions_refuse_overflow_empty_fractional_and_excessive_requests() {
        for value in [
            json!({"x":0,"y":0,"width":0,"height":1}),
            json!({"x":0,"y":0,"width":2049,"height":1}),
            json!({"x":4294967295_u32,"y":0,"width":1,"height":1}),
            json!({"x":0.5,"y":0,"width":1,"height":1}),
        ] {
            assert!(pixel_region(&value).is_err());
        }
    }

    #[test]
    fn contact_labels_are_real_pixels_and_encoded_output_is_stable_and_bounded() {
        let images =
            vec![DynamicImage::ImageRgb8(RgbImage::from_pixel(16, 12, Rgb([90, 30, 40]))); 6];
        let labels = ["Warm", "Cool", "Muted", "Bright", "Dark", "Neutral"].map(String::from);
        let first = contact_sheet(&images, &labels, 512).unwrap();
        let second = contact_sheet(&images, &labels, 512).unwrap();
        assert_eq!(png(&first).unwrap(), png(&second).unwrap());
        assert!(first.width() <= 512 && first.height() <= 512);
        assert!(
            first
                .to_rgb8()
                .pixels()
                .any(|p| p[0] > 200 && p[1] > 200 && p[2] > 200)
        );
        assert!(contact_sheet(&images, &vec!["東京".into(); 6], 512).is_err());
    }
}
