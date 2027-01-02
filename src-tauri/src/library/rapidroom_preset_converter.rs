use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum XmpImageKind {
    Raw,
    RenderedJpeg,
    Rendered,
}

pub fn has_supported_photo_default_process_version(attrs: &HashMap<String, String>) -> bool {
    get_attr_as_f64(attrs, "ProcessVersion").is_some_and(|version| (5.0..16.0).contains(&version))
}

pub fn extract_namespaced_scalar(content: &str, prefix: &str, key: &str) -> Option<String> {
    let prefix = regex::escape(prefix);
    let key = regex::escape(key);
    let attr_pattern = format!(r#"{}:{}="([^"]*)""#, prefix, key);
    let attr_re = Regex::new(&attr_pattern).ok()?;
    if let Some(captures) = attr_re.captures(content) {
        return captures
            .get(1)
            .map(|value| value.as_str().trim().to_string());
    }

    let element_pattern = format!(
        r#"(?s)<{}:{}>\s*([^<]+?)\s*</{}:{}>"#,
        prefix, key, prefix, key
    );
    Regex::new(&element_pattern)
        .ok()?
        .captures(content)
        .and_then(|captures| {
            captures
                .get(1)
                .map(|value| value.as_str().trim().to_string())
        })
}

pub fn get_namespaced_f64(content: &str, prefix: &str, key: &str) -> Option<f64> {
    extract_namespaced_scalar(content, prefix, key)?
        .trim_start_matches('+')
        .parse::<f64>()
        .ok()
}

pub fn is_xmp_true(value: Option<&String>) -> bool {
    value.is_some_and(|value| value.eq_ignore_ascii_case("true") || value == "1")
}

pub fn orient_crop_bounds(
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
    orientation: u16,
) -> (f64, f64, f64, f64) {
    let (x1, y1) = orient_normalized_point(left, top, orientation);
    let (x2, y2) = orient_normalized_point(right, bottom, orientation);
    (x1.min(x2), y1.min(y2), x1.max(x2), y1.max(y2))
}

pub fn orient_normalized_point(x: f64, y: f64, orientation: u16) -> (f64, f64) {
    let (transpose, flip_x, flip_y) = rawler::decoders::Orientation::from_u16(orientation)
        .unwrap_or(rawler::decoders::Orientation::Normal)
        .to_flips();
    let x = if flip_x { 1.0 - x } else { x };
    let y = if flip_y { 1.0 - y } else { y };
    if transpose { (y, x) } else { (x, y) }
}

pub fn rotate_point_clockwise(
    x: f64,
    y: f64,
    center_x: f64,
    center_y: f64,
    angle_degrees: f64,
) -> (f64, f64) {
    let angle = angle_degrees.to_radians();
    let (sin, cos) = angle.sin_cos();
    let translated_x = x - center_x;
    let translated_y = y - center_y;
    (
        center_x + cos * translated_x - sin * translated_y,
        center_y + sin * translated_x + cos * translated_y,
    )
}

/// Unoriented image size in pixels, from the sidecar or the image itself.
pub fn xmp_image_dimensions(
    xmp_content: &str,
    fallback_image_dimensions: Option<(f64, f64)>,
) -> Option<(f64, f64)> {
    let image_width = get_namespaced_f64(xmp_content, "tiff", "ImageWidth")
        .or_else(|| get_namespaced_f64(xmp_content, "exif", "PixelXDimension"))
        .or_else(|| fallback_image_dimensions.map(|dimensions| dimensions.0))?;
    let image_height = get_namespaced_f64(xmp_content, "tiff", "ImageLength")
        .or_else(|| get_namespaced_f64(xmp_content, "exif", "PixelYDimension"))
        .or_else(|| fallback_image_dimensions.map(|dimensions| dimensions.1))?;
    (image_width >= 1.0 && image_height >= 1.0).then_some((image_width, image_height))
}

pub fn xmp_orientation(xmp_content: &str) -> u16 {
    extract_namespaced_scalar(xmp_content, "tiff", "Orientation")
        .and_then(|value| value.parse::<u16>().ok())
        .unwrap_or(1)
}

pub fn import_xmp_crop(
    xmp_content: &str,
    attrs: &HashMap<String, String>,
    adjustments: &mut Map<String, Value>,
    fallback_image_dimensions: Option<(f64, f64)>,
) {
    if !is_xmp_true(attrs.get("HasCrop")) || is_xmp_true(attrs.get("AlreadyApplied")) {
        return;
    }

    let Some(left) = get_attr_as_f64(attrs, "CropLeft") else {
        return;
    };
    let Some(top) = get_attr_as_f64(attrs, "CropTop") else {
        return;
    };
    let Some(right) = get_attr_as_f64(attrs, "CropRight") else {
        return;
    };
    let Some(bottom) = get_attr_as_f64(attrs, "CropBottom") else {
        return;
    };

    if ![left, top, right, bottom]
        .iter()
        .all(|value| value.is_finite() && (0.0..=1.0).contains(value))
        || right <= left
        || bottom <= top
    {
        return;
    }

    let Some((image_width, image_height)) =
        xmp_image_dimensions(xmp_content, fallback_image_dimensions)
    else {
        return;
    };

    let orientation = xmp_orientation(xmp_content);
    let (oriented_width, oriented_height) = if (5..=8).contains(&orientation) {
        (image_height, image_width)
    } else {
        (image_width, image_height)
    };

    let crop_angle = get_attr_as_f64(attrs, "CropAngle")
        .filter(|angle| angle.is_finite())
        .unwrap_or(0.0);
    let (x, y, width, height) = if crop_angle.abs() > f64::EPSILON {
        // Keep the original opposing corners through EXIF orientation and
        // fine rotation. Rebuilding their bounding box before rotating loses
        // the corner pairing for rotated or reflected images.
        let (first_x, first_y) = orient_normalized_point(left, top, orientation);
        let (second_x, second_y) = orient_normalized_point(right, bottom, orientation);
        let center_x = oriented_width / 2.0;
        let center_y = oriented_height / 2.0;
        let first = rotate_point_clockwise(
            first_x * oriented_width,
            first_y * oriented_height,
            center_x,
            center_y,
            -crop_angle,
        );
        let second = rotate_point_clockwise(
            second_x * oriented_width,
            second_y * oriented_height,
            center_x,
            center_y,
            -crop_angle,
        );
        let x = first.0.min(second.0).round().clamp(0.0, oriented_width);
        let y = first.1.min(second.1).round().clamp(0.0, oriented_height);
        let width = (first.0 - second.0).abs().round().min(oriented_width - x);
        let height = (first.1 - second.1).abs().round().min(oriented_height - y);
        (x, y, width, height)
    } else {
        let (left, top, right, bottom) = orient_crop_bounds(left, top, right, bottom, orientation);
        let x = (left * oriented_width).ceil();
        let y = (top * oriented_height).ceil();
        let width = ((right - left) * oriented_width)
            .floor()
            .min(oriented_width - x);
        let height = ((bottom - top) * oriented_height)
            .floor()
            .min(oriented_height - y);
        (x, y, width, height)
    };
    if width < 1.0 || height < 1.0 {
        return;
    }

    adjustments.insert(
        "crop".to_string(),
        json!({
            "x": x,
            "y": y,
            "width": width,
            "height": height,
        }),
    );
    adjustments.insert("aspectRatio".to_string(), json!(width / height));

    if crop_angle.abs() > f64::EPSILON {
        // Lightroom stores CropAngle with the opposite sign from RapidRAW's
        // clockwise-positive rotation control.
        adjustments.insert("rotation".to_string(), json!(-crop_angle));
    }
}

pub fn import_lens_profile(attrs: &HashMap<String, String>, adjustments: &mut Map<String, Value>) {
    if !is_xmp_true(attrs.get("LensProfileEnable")) {
        return;
    }

    // The lens itself is resolved from EXIF after conversion, the same way as
    // RapidRAW's own automatic lens correction.
    adjustments.insert("lensCorrectionMode".to_string(), json!("auto"));
    adjustments.insert("lensDistortionEnabled".to_string(), json!(true));
    adjustments.insert("lensVignetteEnabled".to_string(), json!(true));
    adjustments.insert(
        "lensTcaEnabled".to_string(),
        json!(is_xmp_true(attrs.get("AutoLateralCA"))),
    );
    for (xmp_key, rapidraw_key) in [
        ("LensProfileDistortionScale", "lensDistortionAmount"),
        ("LensProfileVignettingScale", "lensVignetteAmount"),
    ] {
        if let Some(value) = get_attr_as_f64(attrs, xmp_key).filter(|value| value.is_finite()) {
            adjustments.insert(rapidraw_key.to_string(), json!(value.clamp(0.0, 200.0)));
        }
    }
}

pub fn probe_xmp_crop_image_dimensions(image_path: &Path) -> Option<(f64, f64)> {
    if crate::decode::formats::is_raw_file(image_path) {
        let bytes = fs::read(image_path).ok()?;
        let source = RawSource::new_from_slice(&bytes);
        let decoder = crate::decode::rapidroom_raw_size::get_decoder(&source).ok()?;
        // Dummy decoding retains the RAW active/default crop metadata without
        // allocating and developing the full pixel buffer.
        let raw_image = decoder
            .raw_image(&source, &RawDecodeParams::default(), true)
            .ok()?;
        let dimensions = raw_image
            .default_crop_area
            .or(raw_image.crop_area)
            .or(raw_image.active_area)
            .map(|crop| (crop.d.w, crop.d.h))
            .unwrap_or((raw_image.width, raw_image.height));
        let (width, height) = if raw_image
            .orientation
            .unwrap_or(rawler::decoders::Orientation::Normal)
            .to_flips()
            .0
        {
            (dimensions.1, dimensions.0)
        } else {
            dimensions
        };
        return Some((width as f64, height as f64));
    }

    image::image_dimensions(image_path)
        .ok()
        .map(|(width, height)| (width as f64, height as f64))
}

/// RapidRAW's exposure slider moves 1.25 EV per unit, so a 1:1 copy of
/// Lightroom's EV value overshoots (+1.23 EV becomes +1.54 EV). Since the
/// upstream tone rework (RapidRAW 38903c11) the default raw render's midtones
/// sit close to Lightroom's, and on the calibration set (3 raws, Exposure
/// -2/-1/+1/+2) the best match is 0.80x on every photo. Global exposure from
/// raw sidecars is therefore scaled. Rendered sources keep their own policy,
/// and masks stay 1:1 until local exposure is calibrated.
pub const SCALE_LIGHTROOM_MASK_EXPOSURE_TO_RAPIDRAW_UNITS: bool = false;

pub const RAPIDRAW_EV_PER_EXPOSURE_UNIT: f64 = 1.25;

pub fn scale_lightroom_exposure(adjustments: &mut Map<String, Value>, enabled: bool) {
    if !enabled {
        return;
    }
    if let Some(ev) = adjustments.get("exposure").and_then(Value::as_f64) {
        adjustments.insert(
            "exposure".to_string(),
            json!(ev / RAPIDRAW_EV_PER_EXPOSURE_UNIT),
        );
    }
}

pub fn import_legacy_basic_adjustments(
    attrs: &HashMap<String, String>,
    adjustments: &mut Map<String, Value>,
    image_kind: Option<XmpImageKind>,
) {
    // Process Version 2003/2010 uses a different Basic panel from PV2012.
    // Only use these fields as fallbacks so a sidecar containing both process
    // representations always prefers the newer PV2012 values.
    if !attrs.contains_key("Exposure2012")
        && let Some(value) = get_attr_as_f64(attrs, "Exposure")
    {
        adjustments.insert("exposure".to_string(), json!(value.clamp(-5.0, 5.0)));
    }

    if !attrs.contains_key("Highlights2012")
        && let Some(value) = get_attr_as_f64(attrs, "HighlightRecovery")
    {
        adjustments.insert("highlights".to_string(), json!((-value).clamp(-100.0, 0.0)));
    }

    if !attrs.contains_key("Shadows2012")
        && let Some(value) = get_attr_as_f64(attrs, "FillLight")
    {
        adjustments.insert("shadows".to_string(), json!(value.clamp(0.0, 100.0)));
    }

    if !attrs.contains_key("Blacks2012")
        && let Some(value) = get_attr_as_f64(attrs, "Shadows")
    {
        const LEGACY_NEUTRAL_BLACKS: f64 = 5.0;
        adjustments.insert(
            "blacks".to_string(),
            json!((LEGACY_NEUTRAL_BLACKS - value).clamp(-100.0, 100.0)),
        );
    }

    if !attrs.contains_key("Exposure2012")
        && let Some(value) = get_attr_as_f64(attrs, "Brightness")
    {
        const LEGACY_NEUTRAL_BRIGHTNESS: f64 = 50.0;
        // Adobe's legacy Brightness control is a broad midtone adjustment, not
        // an exposure value. The former /10 conversion turned the common
        // Brightness=0 value into RapidRAW -5 and made rendered JPEG imports
        // nearly black. A four-image Lightroom holdout found that a ten-times
        // gentler response removes that failure and best matches the three
        // Brightness=0 samples on average. Keep reusable presets and RAW imports
        // unchanged because this experiment only covers already-rendered JPEGs.
        let legacy_brightness_to_rr = if image_kind == Some(XmpImageKind::RenderedJpeg) {
            100.0
        } else {
            10.0
        };
        adjustments.insert(
            "brightness".to_string(),
            json!(((value - LEGACY_NEUTRAL_BRIGHTNESS) / legacy_brightness_to_rr).clamp(-5.0, 5.0)),
        );
    }

    if !attrs.contains_key("Contrast2012")
        && let Some(value) = get_attr_as_f64(attrs, "Contrast")
    {
        const LEGACY_NEUTRAL_CONTRAST: f64 = 25.0;
        adjustments.insert(
            "contrast".to_string(),
            json!((value - LEGACY_NEUTRAL_CONTRAST).clamp(-100.0, 100.0)),
        );
    }

    if !attrs.contains_key("Clarity2012")
        && let Some(value) = get_attr_as_f64(attrs, "Clarity")
    {
        adjustments.insert("clarity".to_string(), json!(value.clamp(-100.0, 100.0)));
    }
}

pub fn interpolate_piecewise(value: f64, knots: &[(f64, f64)]) -> f64 {
    debug_assert!(!knots.is_empty());
    if value <= knots[0].0 {
        return knots[0].1;
    }
    for pair in knots.windows(2) {
        let (left_x, left_y) = pair[0];
        let (right_x, right_y) = pair[1];
        if value <= right_x {
            let fraction = (value - left_x) / (right_x - left_x);
            return left_y + fraction * (right_y - left_y);
        }
    }
    knots[knots.len() - 1].1
}

pub fn map_rendered_pv5_value(value: f64, knots: &[(f64, f64)]) -> Option<f64> {
    let (minimum, maximum) = (knots.first()?.0, knots.last()?.0);
    (value.is_finite() && (minimum..=maximum).contains(&value))
        .then(|| interpolate_piecewise(value, knots))
}

pub fn map_rendered_pv5_color_response(
    saturation: Option<f64>,
    vibrance: Option<f64>,
) -> (Option<f64>, Option<f64>) {
    const SATURATION_KNOTS: [(f64, f64); 12] = [
        (-100.0, -100.0),
        (-75.0, -74.0),
        (-50.0, -52.0),
        (-25.0, -28.0),
        (0.0, 0.0),
        (2.0, 2.0),
        (18.0, 18.0),
        (25.0, 22.0),
        (50.0, 36.0),
        (68.0, 50.0),
        (75.0, 64.0),
        (100.0, 80.0),
    ];
    const VIBRANCE_KNOTS: [(f64, f64); 11] = [
        (-100.0, -98.0),
        (-75.0, -98.0),
        (-50.0, -98.0),
        (-25.0, -72.0),
        (0.0, 0.0),
        (25.0, 20.0),
        (33.0, 20.0),
        (50.0, 46.0),
        (58.0, 60.0),
        (75.0, 84.0),
        (100.0, 98.0),
    ];
    // Each interaction knot stores the additional RapidRAW Saturation and
    // Vibrance response per point of positive Adobe Vibrance. The coefficients
    // come from joint target matching after the independent axes were fitted.
    const SATURATION_TRANSFER_KNOTS: [(f64, f64); 7] = [
        (0.0, 0.0),
        (2.0, 11.0 / 33.0),
        (25.0, 5.0 / 25.0),
        (50.0, 32.0 / 50.0),
        (68.0, 30.0 / 58.0),
        (75.0, 22.0 / 75.0),
        (100.0, 14.0 / 100.0),
    ];
    const VIBRANCE_TRANSFER_KNOTS: [(f64, f64); 7] = [
        (0.0, 0.0),
        (2.0, -11.0 / 33.0),
        (25.0, -10.0 / 25.0),
        (50.0, -32.0 / 50.0),
        (68.0, -30.0 / 58.0),
        (75.0, -29.0 / 75.0),
        (100.0, 2.0 / 100.0),
    ];

    let mut mapped_saturation =
        saturation.and_then(|value| map_rendered_pv5_value(value, &SATURATION_KNOTS));
    let mut mapped_vibrance =
        vibrance.and_then(|value| map_rendered_pv5_value(value, &VIBRANCE_KNOTS));
    if let (Some(adobe_saturation), Some(adobe_vibrance)) = (saturation, vibrance)
        && adobe_saturation > 0.0
        && adobe_vibrance > 0.0
        && adobe_saturation <= 100.0
        && adobe_vibrance <= 100.0
    {
        let saturation_transfer =
            interpolate_piecewise(adobe_saturation, &SATURATION_TRANSFER_KNOTS);
        let vibrance_transfer = interpolate_piecewise(adobe_saturation, &VIBRANCE_TRANSFER_KNOTS);
        mapped_saturation = mapped_saturation
            .map(|value| (value + saturation_transfer * adobe_vibrance).clamp(-100.0, 100.0));
        mapped_vibrance = mapped_vibrance
            .map(|value| (value + vibrance_transfer * adobe_vibrance).clamp(-100.0, 100.0));
    }
    (mapped_saturation, mapped_vibrance)
}

pub fn apply_rendered_pv5_policy(
    attrs: &HashMap<String, String>,
    adjustments: &mut Map<String, Value>,
    image_kind: Option<XmpImageKind>,
) {
    const EXPOSURE_KNOTS: [(f64, f64); 5] = [
        (-1.0, -0.4),
        (-0.5, -0.2),
        (0.0, 0.0),
        (0.5, 0.25),
        (1.0, 0.65),
    ];
    const BRIGHTNESS_KNOTS: [(f64, f64); 5] = [
        (0.0, -0.55),
        (25.0, -0.2),
        (50.0, 0.0),
        (75.0, 0.25),
        (100.0, 0.75),
    ];
    const CONTRAST_KNOTS: [(f64, f64); 5] = [
        (0.0, -10.0),
        (25.0, 0.0),
        (50.0, 10.0),
        (68.0, 14.0),
        (100.0, 24.0),
    ];
    const BLACKS_KNOTS: [(f64, f64); 8] = [
        (0.0, 48.0),
        (2.0, 20.0),
        (5.0, 0.0),
        (8.0, -16.0),
        (25.0, -94.0),
        (50.0, -100.0),
        (75.0, -100.0),
        (100.0, -100.0),
    ];
    const CLARITY_KNOTS: [(f64, f64); 10] = [
        (-100.0, -96.0),
        (-50.0, -96.0),
        (-25.0, -96.0),
        (0.0, 0.0),
        (25.0, 42.0),
        (31.0, 42.0),
        (50.0, 42.0),
        (52.0, 42.0),
        (75.0, 42.0),
        (100.0, 42.0),
    ];

    let process_version = get_attr_as_f64(attrs, "ProcessVersion");
    if image_kind != Some(XmpImageKind::RenderedJpeg)
        || !process_version.is_some_and(|version| (5.0..6.0).contains(&version))
        || attrs.contains_key("Exposure2012")
    {
        return;
    }

    // Lightroom's Process Version 5 Basic controls have materially different
    // response curves from RapidRAW's controls. These piecewise mappings were
    // measured on three color/luminance targets and then validated on natural
    // PV5 JPEG holdouts. Values outside a calibrated axis retain the established
    // legacy fallback imported above.
    adjustments.insert("toneMapper".to_string(), json!("basic"));
    for (xmp_key, rapidraw_key, knots) in [
        ("Exposure", "exposure", EXPOSURE_KNOTS.as_slice()),
        ("Brightness", "brightness", BRIGHTNESS_KNOTS.as_slice()),
        ("Contrast", "contrast", CONTRAST_KNOTS.as_slice()),
        ("Shadows", "blacks", BLACKS_KNOTS.as_slice()),
        ("Clarity", "clarity", CLARITY_KNOTS.as_slice()),
    ] {
        if let Some(mapped) =
            get_attr_as_f64(attrs, xmp_key).and_then(|value| map_rendered_pv5_value(value, knots))
        {
            adjustments.insert(rapidraw_key.to_string(), json!(mapped));
        }
    }

    // Two independent natural PV5 holdouts with the same legacy combination
    // (Brightness=0, Shadows=0, positive Clarity) both need less midtone
    // reduction than the isolated chart axis: IMG_8172 peaks at -0.15 and the
    // independent IMG_0151 legacy holdout peaks at -0.10. Use the slightly
    // better two-image average while keeping the residual narrowly guarded.
    let use_positive_clarity_brightness_residual = get_attr_as_f64(attrs, "Brightness")
        .is_some_and(|value| value.abs() < f64::EPSILON)
        && get_attr_as_f64(attrs, "Shadows").is_some_and(|value| value.abs() < f64::EPSILON)
        && get_attr_as_f64(attrs, "Clarity").is_some_and(|value| value >= 25.0);
    if use_positive_clarity_brightness_residual {
        adjustments.insert("brightness".to_string(), json!(-0.15));
    }

    let saturation = get_attr_as_f64(attrs, "Saturation").filter(|value| value.is_finite());
    let vibrance = get_attr_as_f64(attrs, "Vibrance").filter(|value| value.is_finite());
    let (mapped_saturation, mapped_vibrance) =
        map_rendered_pv5_color_response(saturation, vibrance);
    if let Some(value) = mapped_saturation {
        adjustments.insert("saturation".to_string(), json!(value));
    }
    if let Some(value) = mapped_vibrance {
        adjustments.insert("vibrance".to_string(), json!(value));
    }
}

#[allow(clippy::too_many_arguments)]
pub fn insert_bounded_affine_adjustment(
    attrs: &HashMap<String, String>,
    adjustments: &mut Map<String, Value>,
    xmp_key: &str,
    rapidraw_key: &str,
    slope: f64,
    intercept: f64,
    minimum: f64,
    maximum: f64,
) {
    if let Some(value) = get_attr_as_f64(attrs, xmp_key).filter(|value| value.is_finite()) {
        adjustments.insert(
            rapidraw_key.to_string(),
            json!((intercept + slope * value).clamp(minimum, maximum)),
        );
    }
}

pub fn interpolate_rendered_pv2012_blacks_tail_residual(value: f64) -> (f64, f64) {
    // (Adobe Blacks2012, RapidRAW Shadows residual, RapidRAW Contrast residual)
    const KNOTS: [(f64, f64, f64); 3] = [
        (-100.0, -100.0, 87.0),
        (-75.0, -100.0, 5.0),
        (-50.0, -20.0, -4.0),
    ];
    let value = value.clamp(-100.0, -50.0);
    for index in 0..KNOTS.len() - 1 {
        let (left_x, left_shadows, left_contrast) = KNOTS[index];
        let (right_x, right_shadows, right_contrast) = KNOTS[index + 1];
        if value <= right_x {
            let fraction = (value - left_x) / (right_x - left_x);
            return (
                left_shadows + fraction * (right_shadows - left_shadows),
                left_contrast + fraction * (right_contrast - left_contrast),
            );
        }
    }
    (KNOTS[KNOTS.len() - 1].1, KNOTS[KNOTS.len() - 1].2)
}

pub fn map_rendered_pv2012_blacks_tail(value: f64) -> (f64, f64, f64) {
    const CURRENT_SLOPE: f64 = 0.482_411_120_021_384_6;
    const CURRENT_INTERCEPT: f64 = -21.201_603_849_238_17;
    const TAIL_START: f64 = -50.0;
    const TAIL_FULL_STRENGTH: f64 = -75.0;
    const SHADOWS_RESIDUAL_SCALE: f64 = 0.75;
    const CONTRAST_RESIDUAL_SCALE: f64 = 0.60;

    let value = value.clamp(-100.0, 100.0);
    let current = (CURRENT_INTERCEPT + CURRENT_SLOPE * value).clamp(-100.0, 100.0);
    if value >= TAIL_START {
        return (current, 0.0, 0.0);
    }

    // Controlled chart response calibration proved that Adobe's negative tail
    // is stronger than RapidRAW Blacks=-100. Preserve the existing renderer
    // baseline compensation through -50, blend continuously to the calibrated
    // combination by -75, then use Shadows/Contrast for the residual response.
    let tail_strength = ((TAIL_START - value) / (TAIL_START - TAIL_FULL_STRENGTH)).clamp(0.0, 1.0);
    let (shadows_residual, contrast_residual) =
        interpolate_rendered_pv2012_blacks_tail_residual(value);
    (
        (current + tail_strength * (-100.0 - current)).clamp(-100.0, 100.0),
        tail_strength * SHADOWS_RESIDUAL_SCALE * shadows_residual,
        tail_strength * CONTRAST_RESIDUAL_SCALE * contrast_residual,
    )
}

pub fn map_rendered_pv2012_blacks_clarity_contrast_residual(blacks: f64, clarity: f64) -> f64 {
    if clarity <= 0.0 || blacks >= 0.0 || blacks <= -55.0 {
        return 0.0;
    }
    let gate = if blacks >= -50.0 {
        0.25 + 0.95 * ((-blacks - 25.0) / 25.0).clamp(0.0, 1.0)
    } else {
        (blacks + 55.0) / 5.0 * 1.2
    };
    (clarity * gate).clamp(0.0, 60.0)
}

pub fn map_rendered_pv2012_saturation(value: f64) -> f64 {
    const POSITIVE_SATURATION_SCALE: f64 = 0.866_666_666_666_666_7;
    if value > 0.0 {
        value * POSITIVE_SATURATION_SCALE
    } else {
        value
    }
    .clamp(-100.0, 100.0)
}

pub fn map_rendered_pv2012_vibrance(value: f64) -> f64 {
    // Renderer-relative OKLab response matching on the color-response-v1
    // calibration batch. RapidRAW's positive Vibrance response is stronger and
    // differently curved than Lightroom's. Negative Vibrance is completed by
    // map_rendered_pv2012_color_response, which also contributes Saturation.
    const VIBRANCE_KNOTS: [(f64, f64); 9] = [
        (-100.0, 5.0),
        (-75.0, 16.0),
        (-50.0, 10.0),
        (-25.0, -4.0),
        (0.0, 0.0),
        (25.0, 20.0),
        (50.0, 42.0),
        (75.0, 70.0),
        (100.0, 100.0),
    ];

    let value = value.clamp(-100.0, 100.0);
    for index in 0..VIBRANCE_KNOTS.len() - 1 {
        let (left_x, left_y) = VIBRANCE_KNOTS[index];
        let (right_x, right_y) = VIBRANCE_KNOTS[index + 1];
        if value <= right_x {
            let fraction = (value - left_x) / (right_x - left_x);
            return left_y + fraction * (right_y - left_y);
        }
    }
    VIBRANCE_KNOTS[VIBRANCE_KNOTS.len() - 1].1
}

pub fn map_rendered_pv2012_negative_vibrance_saturation(value: f64) -> f64 {
    const KNOTS: [(f64, f64); 5] = [
        (-100.0, -71.0),
        (-75.0, -68.0),
        (-50.0, -51.0),
        (-25.0, -25.0),
        (0.0, 0.0),
    ];
    let value = value.clamp(-100.0, 0.0);
    for index in 0..KNOTS.len() - 1 {
        let (left_x, left_y) = KNOTS[index];
        let (right_x, right_y) = KNOTS[index + 1];
        if value <= right_x {
            let fraction = (value - left_x) / (right_x - left_x);
            return left_y + fraction * (right_y - left_y);
        }
    }
    0.0
}

pub fn map_rendered_pv2012_color_response(
    saturation: Option<f64>,
    vibrance: Option<f64>,
) -> (Option<f64>, Option<f64>) {
    const POSITIVE_INTERACTION_TRANSFER: f64 = 0.407_555_555_555_555_5;
    // The chart interaction samples begin at Adobe Saturation +25, where the
    // transfer is already fully active. A current-process natural-image holdout
    // (IMG_0151, Saturation +14 / Vibrance +38) showed that extending the
    // linear gate all the way to +25 leaves too much selective Vibrance. Reach
    // full strength at the lowest validated natural-image saturation instead.
    const FULL_INTERACTION_AT_SATURATION: f64 = 14.0;
    const NEGATIVE_SATURATION_OVERLAP: f64 = 1.053_223_320_337_292_5;
    const NEGATIVE_SATURATION_VIBRANCE_SCALE: f64 = 0.94;
    const POSITIVE_SATURATION_VIBRANCE_SCALE: f64 = 1.292_307_692_307_692_4;

    let mut mapped_saturation = saturation.map(map_rendered_pv2012_saturation);
    let mut mapped_vibrance = vibrance.map(map_rendered_pv2012_vibrance);
    if let Some(adobe_vibrance) = vibrance
        && adobe_vibrance < 0.0
    {
        let adobe_saturation = saturation.unwrap_or(0.0);
        let standard_saturation = map_rendered_pv2012_saturation(adobe_saturation);
        let negative_saturation = map_rendered_pv2012_negative_vibrance_saturation(adobe_vibrance);
        let mut combined_saturation = standard_saturation + negative_saturation;
        let mut combined_vibrance = map_rendered_pv2012_vibrance(adobe_vibrance);
        if adobe_saturation < 0.0 {
            combined_saturation +=
                NEGATIVE_SATURATION_OVERLAP * standard_saturation * negative_saturation / 100.0;
            combined_vibrance += NEGATIVE_SATURATION_VIBRANCE_SCALE
                * standard_saturation
                * (25.0 / adobe_vibrance.abs()).min(1.0);
        } else if adobe_saturation > 0.0 {
            combined_vibrance -= POSITIVE_SATURATION_VIBRANCE_SCALE
                * standard_saturation
                * (50.0 / adobe_vibrance.abs()).min(1.0);
        }
        return (
            Some(combined_saturation.clamp(-100.0, 100.0)),
            Some(combined_vibrance.clamp(-100.0, 100.0)),
        );
    }
    if saturation.unwrap_or(0.0) == 0.0
        && let Some(adobe_vibrance) = vibrance
        && adobe_vibrance > 0.0
        && adobe_vibrance < 18.0
    {
        // Six natural-photo holdouts with Adobe Vibrance +6…+17 and no
        // Saturation all benefited from a small global-Saturation assist while
        // retaining the calibrated selective-Vibrance response. Ramp in by +6
        // and taper to zero at the first independently validated higher-value
        // group so the established mid/high Vibrance mapping stays unchanged.
        let low_gate = (adobe_vibrance / 6.0).clamp(0.0, 1.0);
        let high_gate = (18.0 - adobe_vibrance).clamp(0.0, 1.0);
        mapped_saturation = Some(4.0 * low_gate * high_gate);
    }
    if let (Some(adobe_saturation), Some(adobe_vibrance)) = (saturation, vibrance)
        && adobe_saturation > 0.0
        && adobe_vibrance > 0.0
    {
        let gate = (adobe_saturation / FULL_INTERACTION_AT_SATURATION).clamp(0.0, 1.0);
        let transfer = POSITIVE_INTERACTION_TRANSFER * adobe_vibrance * gate;
        mapped_saturation = mapped_saturation.map(|value| (value + transfer).clamp(-100.0, 100.0));
        mapped_vibrance = mapped_vibrance.map(|value| (value - transfer).clamp(-100.0, 100.0));
    }
    (mapped_saturation, mapped_vibrance)
}

pub fn apply_rendered_pv2012_policy(
    attrs: &HashMap<String, String>,
    adjustments: &mut Map<String, Value>,
    image_kind: Option<XmpImageKind>,
) {
    // (Adobe key, RapidRAW key, slope, intercept, minimum, maximum)
    const RENDERED_PV2012_BASIC_POLICY_V1: [(&str, &str, f64, f64, f64, f64); 5] = [
        ("Exposure2012", "brightness", 1.0, 0.0, -5.0, 5.0),
        ("Contrast2012", "contrast", 1.0, 0.0, -100.0, 100.0),
        (
            "Highlights2012",
            "highlights",
            0.473_377_978_459_916_9,
            -3.844_543_841_733_09,
            -100.0,
            100.0,
        ),
        ("Shadows2012", "shadows", 1.0, 0.0, -100.0, 100.0),
        ("Whites2012", "whites", 1.0, 0.0, -100.0, 100.0),
    ];

    if image_kind != Some(XmpImageKind::RenderedJpeg)
        || (!attrs.contains_key("Blacks2012")
            && !RENDERED_PV2012_BASIC_POLICY_V1
                .iter()
                .any(|(xmp_key, ..)| attrs.contains_key(*xmp_key)))
    {
        return;
    }

    // Adobe PV2012 rendered-JPEG policy with the validated continuous Blacks
    // tail. Highlights retains its grouped-CV affine mapping; the other Basic
    // controls are bounded identities. Exposure is routed through RapidRAW
    // brightness because that produced the closest calibrated response.
    adjustments.insert("toneMapper".to_string(), json!("basic"));
    if attrs.contains_key("Exposure2012") {
        adjustments.insert("exposure".to_string(), json!(0.0));
    }
    for (xmp_key, rapidraw_key, slope, intercept, minimum, maximum) in
        RENDERED_PV2012_BASIC_POLICY_V1
    {
        insert_bounded_affine_adjustment(
            attrs,
            adjustments,
            xmp_key,
            rapidraw_key,
            slope,
            intercept,
            minimum,
            maximum,
        );
    }
    if let Some(adobe_blacks) =
        get_attr_as_f64(attrs, "Blacks2012").filter(|value| value.is_finite())
    {
        let (mapped_blacks, shadows_delta, contrast_delta) =
            map_rendered_pv2012_blacks_tail(adobe_blacks);
        adjustments.insert("blacks".to_string(), json!(mapped_blacks));
        for (key, delta) in [("shadows", shadows_delta), ("contrast", contrast_delta)] {
            if delta.abs() > f64::EPSILON {
                let base = adjustments.get(key).and_then(Value::as_f64).unwrap_or(0.0);
                adjustments.insert(key.to_string(), json!((base + delta).clamp(-100.0, 100.0)));
            }
        }
    }
    if let (Some(adobe_blacks), Some(adobe_clarity)) = (
        get_attr_as_f64(attrs, "Blacks2012").filter(|value| value.is_finite()),
        get_attr_as_f64(attrs, "Clarity2012").filter(|value| value.is_finite()),
    ) {
        let residual =
            map_rendered_pv2012_blacks_clarity_contrast_residual(adobe_blacks, adobe_clarity);
        if residual > 0.0 {
            let base = adjustments
                .get("contrast")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            adjustments.insert(
                "contrast".to_string(),
                json!((base + residual).clamp(-100.0, 100.0)),
            );
        }
    }
    let adobe_saturation = get_attr_as_f64(attrs, "Saturation").filter(|value| value.is_finite());
    let adobe_vibrance = get_attr_as_f64(attrs, "Vibrance").filter(|value| value.is_finite());
    let (mapped_saturation, mapped_vibrance) =
        map_rendered_pv2012_color_response(adobe_saturation, adobe_vibrance);
    if let Some(value) = mapped_saturation {
        adjustments.insert("saturation".to_string(), json!(value));
    }
    if let Some(value) = mapped_vibrance {
        adjustments.insert("vibrance".to_string(), json!(value));
    }

    // Rendered JPEGs store relative white-balance edits separately from RAW
    // absolute Temperature/Tint. Joint target matching on IMG_0151 selected
    // 0.8 Temperature / 0.6 Tint when both positive controls interact. For
    // Temperature-only edits, a broader natural-photo holdout selected 1.3x for
    // modest values, tapering continuously to 1.0x by Adobe +21; that avoids the
    // cool bias of the joint-control scale without over-warming larger edits.
    // Preserve the half-scale Temperature mapping when Tint is negative, and
    // keep negative controls neutral until those quadrants have an independent
    // calibration.
    let incremental_tint =
        get_attr_as_f64(attrs, "IncrementalTint").filter(|value| value.is_finite());
    if let Some(value) = get_attr_as_f64(attrs, "IncrementalTemperature")
        .filter(|value| value.is_finite() && *value > 0.0)
    {
        let scale = match incremental_tint {
            Some(tint) if tint < 0.0 => 0.5,
            Some(tint) if tint > 0.0 => 0.8,
            _ => 1.3 - 0.3 * ((value - 12.0) / 9.0).clamp(0.0, 1.0),
        };
        adjustments.insert(
            "temperature".to_string(),
            json!((scale * value).clamp(0.0, 100.0)),
        );
        let adobe_vibrance = get_attr_as_f64(attrs, "Vibrance").unwrap_or(0.0);
        let adobe_saturation = get_attr_as_f64(attrs, "Saturation").unwrap_or(0.0);
        if incremental_tint.unwrap_or(0.0) == 0.0
            && adobe_saturation == 0.0
            && adobe_vibrance > 0.0
            && adobe_vibrance < 18.0
        {
            // Both eligible natural-photo holdouts retained a green residual
            // after their Temperature-only and low-Vibrance mappings. A small
            // magenta assist improved both, while applying it to the broader
            // Temperature-only set regressed several Vibrance >=18 images.
            adjustments.insert("tint".to_string(), json!(4.5));
        }
    }
    if let Some(value) = incremental_tint.filter(|value| *value > 0.0) {
        adjustments.insert("tint".to_string(), json!((0.6 * value).clamp(0.0, 100.0)));
    }
}

pub fn parse_tone_curve_points(items: &[String]) -> Option<Vec<Value>> {
    let points: Vec<_> = items
        .iter()
        .map(|item| {
            let (x, y) = item.split_once(',')?;
            let (x, y) = (x.trim().parse::<u32>().ok()?, y.trim().parse::<u32>().ok()?);
            Some(json!({"x": x, "y": y}))
        })
        .collect::<Option<_>>()?;
    (!points.is_empty()).then_some(points)
}

pub const MAX_RAPIDRAW_CURVE_POINTS: usize = 16;

pub fn curve_points_as_f64(points: &[Value]) -> Vec<(f64, f64)> {
    points
        .iter()
        .filter_map(|point| Some((point["x"].as_f64()?, point["y"].as_f64()?)))
        .collect()
}

// Port of apply_curve in shader.wgsl (monotone cubic Hermite on 0-255), so a
// composed curve matches what RapidRAW renders for the source curves.
pub fn evaluate_rapidraw_curve(points: &[(f64, f64)], x: f64) -> f64 {
    let count = points.len();
    if count < 2 {
        return x;
    }
    if x <= points[0].0 {
        return points[0].1;
    }
    if x >= points[count - 1].0 {
        return points[count - 1].1;
    }
    for i in 0..count - 1 {
        let (p1, p2) = (points[i], points[i + 1]);
        if x > p2.0 {
            continue;
        }
        let p0 = points[i.max(1) - 1];
        let p3 = points[(i + 2).min(count - 1)];
        let delta_before = (p1.1 - p0.1) / (p1.0 - p0.0).max(0.001);
        let delta_current = (p2.1 - p1.1) / (p2.0 - p1.0).max(0.001);
        let delta_after = (p3.1 - p2.1) / (p3.0 - p2.0).max(0.001);
        let mut tangent_at_p1 = if i == 0 {
            delta_current
        } else if delta_before * delta_current <= 0.0 {
            0.0
        } else {
            (delta_before + delta_current) / 2.0
        };
        let mut tangent_at_p2 = if i + 1 == count - 1 {
            delta_current
        } else if delta_current * delta_after <= 0.0 {
            0.0
        } else {
            (delta_current + delta_after) / 2.0
        };
        if delta_current != 0.0 {
            let alpha = tangent_at_p1 / delta_current;
            let beta = tangent_at_p2 / delta_current;
            if alpha * alpha + beta * beta > 9.0 {
                let tau = 3.0 / (alpha * alpha + beta * beta).sqrt();
                tangent_at_p1 *= tau;
                tangent_at_p2 *= tau;
            }
        }
        let dx = p2.0 - p1.0;
        if dx <= 0.0 {
            return p1.1;
        }
        let t = (x - p1.0) / dx;
        let (t2, t3) = (t * t, t * t * t);
        let y = (2.0 * t3 - 3.0 * t2 + 1.0) * p1.1
            + (t3 - 2.0 * t2 + t) * tangent_at_p1 * dx
            + (-2.0 * t3 + 3.0 * t2) * p2.1
            + (t3 - t2) * tangent_at_p2 * dx;
        return y.clamp(0.0, 255.0);
    }
    points[count - 1].1
}

/// Tone curves of nested looks (the Adobe Color profile look, creative
/// profiles), each scaled by its crs:Amount, in the order Lightroom applies them.
pub fn extract_nested_look_luma_curves(xmp_content: &str) -> Vec<(f64, Vec<(f64, f64)>)> {
    crate::metadata::xmp_dom::photo_looks(xmp_content)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|look| {
            let amount = look.amount;
            let points = curve_points_as_f64(&parse_tone_curve_points(&look.curve?)?);
            let is_identity = points.iter().all(|(x, y)| x == y);
            (amount > 0.0 && !is_identity).then_some((amount, points))
        })
        .collect()
}

/// Lightroom applies the profile look, then the parametric curve, then the
/// user's point curve. RapidRoom has one luma curve, so sample that composition
/// at evenly spaced inputs. `parametric` is omitted for an identity region curve.
pub fn compose_luma_curve_with_looks(
    looks: &[(f64, Vec<(f64, f64)>)],
    parametric: Option<&[(f64, f64)]>,
    outer: Option<&[(f64, f64)]>,
) -> Vec<Value> {
    let step = 255.0 / (MAX_RAPIDRAW_CURVE_POINTS - 1) as f64;
    (0..MAX_RAPIDRAW_CURVE_POINTS)
        .map(|index| {
            let x = (index as f64 * step).round();
            let mut y = x;
            for (amount, points) in looks {
                y += amount * (evaluate_rapidraw_curve(points, y) - y);
            }
            if let Some(parametric) = parametric {
                y = evaluate_rapidraw_curve(parametric, y);
            }
            if let Some(outer) = outer {
                y = evaluate_rapidraw_curve(outer, y);
            }
            json!({ "x": x as u32, "y": y.round().clamp(0.0, 255.0) as u32 })
        })
        .collect()
}

#[cfg(test)]
pub fn convert_xmp_sidecar_to_preset(xmp_content: &str) -> Result<Preset, String> {
    convert_xmp_sidecar_to_preset_with_as_shot_temperature(xmp_content, None)
}

pub fn xmp_image_kind_for_path(image_path: &Path) -> XmpImageKind {
    let extension = image_path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase);
    if extension.as_deref() == Some("dng") || crate::decode::formats::is_raw_file(image_path) {
        XmpImageKind::Raw
    } else if matches!(extension.as_deref(), Some("jpg" | "jpeg")) {
        XmpImageKind::RenderedJpeg
    } else {
        XmpImageKind::Rendered
    }
}

/// Whether a sidecar import for this image converts global Lightroom exposure
/// from EV to RapidRoom units (raw and DNG photos; see
/// `RAPIDRAW_EV_PER_EXPOSURE_UNIT`).
pub fn scales_lightroom_exposure_for_image(image_path: &Path) -> bool {
    xmp_image_kind_for_path(image_path) == XmpImageKind::Raw
}

pub fn convert_xmp_sidecar_to_preset_for_image(
    xmp_content: &str,
    image_path: &Path,
) -> Result<Preset, String> {
    convert_xmp_sidecar_to_preset_for_image_with_mask_report(xmp_content, image_path)
        .map(|(preset, _)| preset)
}

pub fn convert_xmp_sidecar_to_preset_for_image_with_mask_report(
    xmp_content: &str,
    image_path: &Path,
) -> Result<
    (
        Preset,
        crate::integrations::lightroom_masks::MaskImportSummary,
    ),
    String,
> {
    let image_kind = xmp_image_kind_for_path(image_path);
    let geometry_needs_image_dimensions = !adobe_camera_raw_already_applied(xmp_content)?
        && (parse_xmp_attributes(xmp_content)
            .ok()
            .is_some_and(|attrs| is_xmp_true(attrs.get("HasCrop")))
            || crate::integrations::lightroom_masks::has_mask_group_corrections(xmp_content))
        && (get_namespaced_f64(xmp_content, "tiff", "ImageWidth")
            .or_else(|| get_namespaced_f64(xmp_content, "exif", "PixelXDimension"))
            .is_none()
            || get_namespaced_f64(xmp_content, "tiff", "ImageLength")
                .or_else(|| get_namespaced_f64(xmp_content, "exif", "PixelYDimension"))
                .is_none());
    let fallback_image_dimensions = geometry_needs_image_dimensions
        .then(|| probe_xmp_crop_image_dimensions(image_path))
        .flatten();
    let mut summary = crate::integrations::lightroom_masks::MaskImportSummary::default();
    let preset = convert_xmp_to_preset_with_crop(
        xmp_content,
        true,
        None,
        Some(image_kind),
        fallback_image_dimensions,
        Some(image_path),
        Some(&mut summary),
    )?;
    Ok((preset, summary))
}

#[cfg(test)]
pub fn convert_adobe_camera_raw_xmp_to_preset(
    xmp_content: &str,
    image_kind: XmpImageKind,
) -> Result<Preset, String> {
    convert_xmp_to_preset_with_crop(xmp_content, true, None, Some(image_kind), None, None, None)
}

pub fn adobe_camera_raw_already_applied(xmp_content: &str) -> Result<bool, String> {
    Ok(is_xmp_true(
        parse_xmp_attributes(xmp_content)?.get("AlreadyApplied"),
    ))
}

#[cfg(test)]
pub fn convert_xmp_sidecar_to_preset_with_as_shot_temperature(
    xmp_content: &str,
    as_shot_temperature: Option<f64>,
) -> Result<Preset, String> {
    convert_xmp_to_preset_with_crop(
        xmp_content,
        true,
        as_shot_temperature,
        None,
        None,
        None,
        None,
    )
}

/// Lightroom settings in a sidecar that the import could not carry over, as
/// stable keys for the import report.
pub fn lightroom_settings_not_transferred(xmp_content: &str, preset: &Preset) -> Vec<&'static str> {
    let (_, summary) =
        crate::integrations::lightroom_masks::import_lightroom_masks(xmp_content, None, |_| {});
    lightroom_settings_not_transferred_with_mask_summary(xmp_content, preset, &summary)
}

pub fn lightroom_settings_not_transferred_with_mask_summary(
    xmp_content: &str,
    preset: &Preset,
    masks: &crate::integrations::lightroom_masks::MaskImportSummary,
) -> Vec<&'static str> {
    let Ok(properties) =
        crate::metadata::xmp_dom::photo_properties(xmp_content, crate::metadata::xmp_dom::CRS)
    else {
        return Vec::new();
    };
    let attrs = scalar_attributes(&properties);
    let active_property = |key: &str| match properties.get(key) {
        Some(crate::metadata::xmp_dom::PhotoProperty::Scalar(value)) => !value.is_empty(),
        Some(crate::metadata::xmp_dom::PhotoProperty::List(items)) => !items.is_empty(),
        Some(crate::metadata::xmp_dom::PhotoProperty::Structured) => true,
        None => false,
    };
    if preset.include_crop_transform == Some(true) && is_xmp_true(attrs.get("AlreadyApplied")) {
        return Vec::new();
    }
    let mut items = Vec::new();

    if preset.include_crop_transform == Some(true)
        && attrs
            .get("HasSettings")
            .is_some_and(|value| value.eq_ignore_ascii_case("true") || value == "1")
        && !has_supported_photo_default_process_version(&attrs)
    {
        items.push("unsupportedProcessVersion");
    }

    let custom_white_balance = attrs
        .get("WhiteBalance")
        .is_some_and(|value| !value.is_empty() && !value.eq_ignore_ascii_case("As Shot"));
    let absolute_white_balance = preset
        .adjustments
        .get("whiteBalance")
        .is_some_and(|value| !value.is_null());
    let temperature_transferred = absolute_white_balance
        || preset
            .adjustments
            .get("temperature")
            .is_some_and(|value| !value.is_null());
    let tint_transferred = absolute_white_balance
        || preset
            .adjustments
            .get("tint")
            .is_some_and(|value| !value.is_null());
    let missing_temperature = active_property("Temperature") && !temperature_transferred;
    let missing_tint = active_property("Tint") && !tint_transferred;
    let missing_custom_values = !active_property("Temperature")
        && !active_property("Tint")
        && !temperature_transferred
        && !tint_transferred;
    if custom_white_balance && (missing_temperature || missing_tint || missing_custom_values) {
        items.push("whiteBalance");
    }

    // Only a look's tone curve is imported, never its colour table.
    let has_profile_look = crate::metadata::xmp_dom::photo_looks(xmp_content)
        .unwrap_or_default()
        .iter()
        .any(|look| look.amount > 0.0);
    if has_profile_look {
        items.push("profileLook");
    }

    // An already applied AI Denoise lives in the enhanced DNG's pixels.
    if attrs.keys().any(|key| key.starts_with("EnhanceDenoise"))
        && !is_xmp_true(attrs.get("EnhanceDenoiseAlreadyApplied"))
    {
        items.push("aiDenoise");
    }

    // Only crs:MaskGroupBasedCorrections are imported; the older per-tool
    // lists are reported as they are.

    let imported_masks = preset
        .adjustments
        .get("masks")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    if masks.skipped_unsupported > 0
        || imported_masks < masks.convertible
        || (active_property("MaskGroupBasedCorrections")
            && imported_masks == 0
            && masks.convertible == 0
            && masks.skipped_ai == 0
            && masks.skipped_unsupported == 0)
        || [
            "PaintBasedCorrections",
            "GradientBasedCorrections",
            "CircularGradientBasedCorrections",
        ]
        .iter()
        .any(|key| active_property(key))
    {
        items.push("masks");
    }
    if masks.skipped_ai > 0 {
        items.push("aiMasks");
    }
    if masks.with_brush_tables > 0 {
        items.push("maskBrushTable");
    }
    if masks.with_unmapped_adjustments > 0 && imported_masks > 0 {
        items.push("localAdjustments");
    }

    if active_property("PointColors") {
        items.push("pointColor");
    }

    // These global Camera Raw controls have observed defaults but no native
    // RapidRoom field. Report active, non-default values instead of inventing
    // settings that the renderer would silently ignore.
    let unsupported_non_default = [
        ("SharpenRadius", 1.0),
        ("SharpenDetail", 25.0),
        ("LuminanceSmoothingDetail", 50.0),
        ("LuminanceSmoothingSmoothness", 50.0),
        ("ColorNoiseReductionDetail", 50.0),
        ("ColorNoiseReductionSmoothness", 50.0),
        ("CurveRefineSaturation", 100.0),
    ]
    .iter()
    .any(|(key, default)| {
        attrs
            .get(*key)
            .is_some_and(|value| match value.parse::<f64>() {
                Ok(value) => !value.is_finite() || (value - default).abs() > f64::EPSILON,
                Err(_) => true,
            })
    }) || attrs.get("PostCropVignetteStyle").is_some_and(|value| {
        match value.parse::<f64>() {
            Ok(value) => !value.is_finite() || value != 0.0 && value != 1.0,
            Err(_) => true,
        }
    });
    if unsupported_non_default {
        items.push("unsupportedDevelopSettings");
    }

    items
}

pub fn scalar_attributes(
    properties: &HashMap<String, crate::metadata::xmp_dom::PhotoProperty>,
) -> HashMap<String, String> {
    properties
        .iter()
        .filter_map(|(key, value)| match value {
            crate::metadata::xmp_dom::PhotoProperty::Scalar(value) => {
                Some((key.clone(), value.clone()))
            }
            crate::metadata::xmp_dom::PhotoProperty::List(_)
            | crate::metadata::xmp_dom::PhotoProperty::Structured => None,
        })
        .collect()
}

pub fn parse_xmp_attributes(xmp_content: &str) -> Result<HashMap<String, String>, String> {
    let properties =
        crate::metadata::xmp_dom::photo_properties(xmp_content, crate::metadata::xmp_dom::CRS)
            .map_err(|e| e.to_string())?;
    Ok(scalar_attributes(&properties))
}

pub const RAW_NEGATIVE_DEHAZE_TO_RAPIDRAW: f64 = 0.25;

pub const BASIC_MAPPINGS: &[(&str, &str)] = &[
    ("Exposure2012", "exposure"),
    ("Contrast2012", "contrast"),
    ("Highlights2012", "highlights"),
    ("Shadows2012", "shadows"),
    ("Whites2012", "whites"),
    ("Blacks2012", "blacks"),
    ("Clarity2012", "clarity"),
    ("Dehaze", "dehaze"),
    ("Vibrance", "vibrance"),
    ("Saturation", "saturation"),
    ("Texture", "structure"),
    ("LuminanceSmoothing", "lumaNoiseReduction"),
    ("ColorNoiseReduction", "colorNoiseReduction"),
    ("ChromaticAberrationRedCyan", "chromaticAberrationRedCyan"),
    (
        "ChromaticAberrationBlueYellow",
        "chromaticAberrationBlueYellow",
    ),
    ("DefringePurpleAmount", "defringePurpleAmount"),
    ("DefringePurpleHueLo", "defringePurpleHueLo"),
    ("DefringePurpleHueHi", "defringePurpleHueHi"),
    ("DefringeGreenAmount", "defringeGreenAmount"),
    ("DefringeGreenHueLo", "defringeGreenHueLo"),
    ("DefringeGreenHueHi", "defringeGreenHueHi"),
    ("PostCropVignetteAmount", "vignetteAmount"),
    ("PostCropVignetteMidpoint", "vignetteMidpoint"),
    ("PostCropVignetteFeather", "vignetteFeather"),
    ("PostCropVignetteRoundness", "vignetteRoundness"),
    ("GrainAmount", "grainAmount"),
    ("GrainSize", "grainSize"),
    ("GrainFrequency", "grainRoughness"),
    ("ColorGradeBlending", "blending"),
];

/// Lightroom's Post-Crop Vignette Roundness 0 follows the frame and +100 is a circle. RapidRoom's 0
/// is the circle and +100 follows the frame, so values from 0 up run the other way. Negative values
/// square the shape in both programs (Lightroom squares the frame oval, RapidRoom the circle) and
/// pass through, so the mapping stays a bijection on -100..100 and a round trip is exact.
pub fn lightroom_roundness_to_rapidroom(roundness: f64) -> f64 {
    let roundness = roundness.clamp(-100.0, 100.0);
    round_to_micro(if roundness >= 0.0 {
        100.0 - roundness
    } else {
        roundness
    })
}

pub fn rapidroom_roundness_to_lightroom(roundness: f64) -> f64 {
    let roundness = roundness.clamp(-100.0, 100.0);
    round_to_micro(if roundness >= 0.0 {
        100.0 - roundness
    } else {
        roundness
    })
}

fn round_to_micro(value: f64) -> f64 {
    // Keeps decimal values such as 12.3 from picking up 1e-14 of float noise on the way through.
    let rounded = (value * 1e6).round() / 1e6;
    if rounded == 0.0 { 0.0 } else { rounded }
}

/// Whether leaving out this camera profile is worth a word. RapidRoom's own colors stand in for
/// "Adobe Standard", which Lightroom writes for every photo without another choice.
pub fn is_lost_camera_profile(name: &str) -> bool {
    !name.is_empty() && name != "Adobe Standard"
}

pub fn is_mapped_xmp_scalar(key: &str) -> bool {
    if BASIC_MAPPINGS.iter().any(|(name, _)| *name == key) {
        return true;
    }
    for prefix in [
        "HueAdjustment",
        "SaturationAdjustment",
        "LuminanceAdjustment",
        "GrayMixer",
    ] {
        if let Some(color) = key.strip_prefix(prefix)
            && [
                "Red", "Orange", "Yellow", "Green", "Aqua", "Blue", "Purple", "Magenta",
            ]
            .contains(&color)
        {
            return true;
        }
    }
    matches!(
        key,
        "Sharpness"
            | "SharpenEdgeMasking"
            | "Exposure"
            | "Brightness"
            | "Contrast"
            | "HighlightRecovery"
            | "FillLight"
            | "Shadows"
            | "Clarity"
            | "Temperature"
            | "Tint"
            | "AsShotTemperature"
            | "AsShotTint"
            | "WhiteBalance"
            | "IncrementalTemperature"
            | "IncrementalTint"
            | "ConvertToGrayscale"
            | "HasCrop"
            | "CropLeft"
            | "CropRight"
            | "CropTop"
            | "CropBottom"
            | "CropAngle"
            | "CropConstrainAspectRatio"
            | "LensProfileEnable"
            | "LensProfileDistortionScale"
            | "LensProfileVignettingScale"
            | "AutoLateralCA"
            | "SplitToningShadowHue"
            | "SplitToningShadowSaturation"
            | "SplitToningHighlightHue"
            | "SplitToningHighlightSaturation"
            | "SplitToningBalance"
            | "ColorGradeMidtoneHue"
            | "ColorGradeMidtoneSat"
            | "ColorGradeShadowLum"
            | "ColorGradeMidtoneLum"
            | "ColorGradeHighlightLum"
            | "ColorGradeGlobalHue"
            | "ColorGradeGlobalSat"
            | "ColorGradeGlobalLum"
            | "Version"
            | "ProcessVersion"
            | "HasSettings"
            | "AlreadyApplied"
            | "CameraProfile"
            | "ToneCurveName"
            | "ToneCurveName2012"
    )
}

/// The values that depend on the kind of photo: the tone and color sliders and the white balance.
/// `adjustments` holds Lightroom's numbers as they are in the file. The import of a photo's edit and
/// the presets from Lightroom (`rapidroom_lightroom_numbers.rs`) both get their values here.
pub fn convert_for_photo(
    attrs: &HashMap<String, String>,
    adjustments: &mut Map<String, Value>,
    image_kind: Option<XmpImageKind>,
    as_shot_temperature: Option<f64>,
    include_crop_transform: bool,
) {
    if image_kind == Some(XmpImageKind::Raw)
        && let Some(dehaze) = adjustments
            .get("dehaze")
            .and_then(Value::as_f64)
            .filter(|value| *value < 0.0)
    {
        adjustments.insert(
            "dehaze".to_string(),
            json!(dehaze * RAW_NEGATIVE_DEHAZE_TO_RAPIDRAW),
        );
    }

    import_legacy_basic_adjustments(attrs, adjustments, image_kind);
    scale_lightroom_exposure(adjustments, image_kind == Some(XmpImageKind::Raw));
    apply_rendered_pv5_policy(attrs, adjustments, image_kind);
    apply_rendered_pv2012_policy(attrs, adjustments, image_kind);

    let white_balance_is_as_shot = attrs
        .get("WhiteBalance")
        .is_some_and(|value| value.eq_ignore_ascii_case("As Shot"));

    // Camera Raw temperature and tint for rendered sources do not have the RAW
    // as-shot baseline needed by RapidRAW's relative controls. Omit them rather
    // than guessing. Preset imports keep their established neutral baseline.
    let can_convert_white_balance = !matches!(
        image_kind,
        Some(XmpImageKind::RenderedJpeg | XmpImageKind::Rendered)
    );

    if can_convert_white_balance
        && !white_balance_is_as_shot
        && let Some(adjusted_k) = get_attr_as_f64(attrs, "Temperature")
        && let Some(as_shot_k) = get_attr_as_f64(attrs, "AsShotTemperature")
            .or(as_shot_temperature)
            .filter(|temperature| *temperature > 0.0)
        && adjusted_k > 0.0
    {
        let mired_adjusted = 1_000_000.0 / adjusted_k;
        let mired_as_shot = 1_000_000.0 / as_shot_k;
        let mired_delta = mired_adjusted - mired_as_shot;
        let temp_value = -mired_delta / MIRED_PER_RELATIVE_UNIT;
        adjustments.insert(
            "temperature".to_string(),
            json!(temp_value.clamp(-100.0, 100.0)),
        );
    }

    if can_convert_white_balance
        && !white_balance_is_as_shot
        && let Some(tint_val) = get_attr_as_f64(attrs, "Tint")
    {
        // Prefer the established relative conversion when an as-shot baseline
        // exists. Reusable presets retain their direct conversion behavior.
        let tint_delta = get_attr_as_f64(attrs, "AsShotTint")
            .map(|as_shot_tint| tint_val - as_shot_tint)
            .or((!include_crop_transform).then_some(tint_val));
        if let Some(tint_delta) = tint_delta {
            let scaled_tint = tint_delta / TINT_PER_RELATIVE_UNIT;
            adjustments.insert("tint".to_string(), json!(scaled_tint.clamp(-100.0, 100.0)));
        }
    }

    if can_convert_white_balance
        && !white_balance_is_as_shot
        && include_crop_transform
        && adjustments.get("temperature").is_none()
        && adjustments.get("tint").is_none()
        && let Some(adjusted_k) = get_attr_as_f64(attrs, "Temperature")
            .filter(|temperature| temperature.is_finite() && *temperature > 0.0)
        && let Some(tint_val) = get_attr_as_f64(attrs, "Tint").filter(|tint| tint.is_finite())
    {
        adjustments.insert("temperature".to_string(), json!(0.0));
        adjustments.insert("tint".to_string(), json!(0.0));
        adjustments.insert(
            "whiteBalance".to_string(),
            json!({
                "temperature": adjusted_k.clamp(MIN_TEMPERATURE, MAX_TEMPERATURE),
                "tint": tint_val.clamp(-MAX_TINT, MAX_TINT),
            }),
        );
    } else if can_convert_white_balance
        && !white_balance_is_as_shot
        && include_crop_transform
        && (adjustments.get("temperature").is_some() || adjustments.get("tint").is_some())
    {
        adjustments.insert("whiteBalance".to_string(), Value::Null);
    }

    if white_balance_is_as_shot && include_crop_transform {
        adjustments.insert("temperature".to_string(), json!(0.0));
        adjustments.insert("tint".to_string(), json!(0.0));
        adjustments.insert("whiteBalance".to_string(), Value::Null);
    }
}

pub fn convert_xmp_to_preset_with_crop(
    xmp_content: &str,
    include_crop_transform: bool,
    as_shot_temperature: Option<f64>,
    image_kind: Option<XmpImageKind>,
    fallback_image_dimensions: Option<(f64, f64)>,
    image_path: Option<&Path>,
    mask_report: Option<&mut crate::integrations::lightroom_masks::MaskImportSummary>,
) -> Result<Preset, String> {
    let properties =
        crate::metadata::xmp_dom::photo_properties(xmp_content, crate::metadata::xmp_dom::CRS)
            .map_err(|e| e.to_string())?;
    let attrs = scalar_attributes(&properties);
    if include_crop_transform && is_xmp_true(attrs.get("AlreadyApplied")) {
        return Ok(preset_from_xmp_fields(
            &attrs,
            Map::new(),
            include_crop_transform,
        ));
    }

    let mut adjustments = Map::new();
    let mut hsl_map = Map::new();
    let mut color_grading_map = Map::new();
    let mut curves_map = Map::new();

    for &(xmp_key, rr_key) in BASIC_MAPPINGS {
        if let Some(raw_val) = attrs.get(xmp_key)
            && let Some(num) = parse_num(raw_val.trim_start_matches('+'))
            && let Some(json_val) = num_to_json(num)
        {
            if rr_key == "blending" {
                color_grading_map.insert(rr_key.to_string(), json_val);
            } else if rr_key == "vignetteRoundness" {
                let lightroom = match num {
                    Num::I(i) => i as f64,
                    Num::F(f) => f,
                };
                let mapped = lightroom_roundness_to_rapidroom(lightroom);
                let mapped = if mapped.fract() == 0.0 {
                    Num::I(mapped as i64)
                } else {
                    Num::F(mapped)
                };
                if let Some(mapped) = num_to_json(mapped) {
                    adjustments.insert(rr_key.to_string(), mapped);
                }
            } else {
                adjustments.insert(rr_key.to_string(), json_val);
            }
        }
    }

    convert_for_photo(
        &attrs,
        &mut adjustments,
        image_kind,
        as_shot_temperature,
        include_crop_transform,
    );

    if let Some(sharpness_val) = get_attr_as_f64(&attrs, "Sharpness") {
        let scaled_sharpness = (sharpness_val / 150.0) * 100.0;
        adjustments.insert(
            "sharpness".to_string(),
            json!(scaled_sharpness.clamp(0.0, 100.0)),
        );
    }

    if let Some(masking) = get_attr_as_f64(&attrs, "SharpenEdgeMasking").filter(|v| v.is_finite()) {
        // Lightroom's Masking runs 0-100 and RapidRAW's sharpening threshold
        // slider 0-80; both leave flat areas unsharpened as they rise.
        adjustments.insert(
            "sharpnessThreshold".to_string(),
            json!((masking * 0.8).clamp(0.0, 80.0)),
        );
    }

    let colors = [
        ("Red", "reds"),
        ("Orange", "oranges"),
        ("Yellow", "yellows"),
        ("Green", "greens"),
        ("Aqua", "aquas"),
        ("Blue", "blues"),
        ("Purple", "purples"),
        ("Magenta", "magentas"),
    ];
    for (src, dst) in colors {
        let mut color_map = Map::new();
        if let Some(raw) = attrs.get(&format!("HueAdjustment{}", src))
            && let Some(num) = parse_num(raw.trim_start_matches('+'))
            && let Some(Value::Number(number)) = num_to_json(num)
            && let Some(value) = number.as_f64()
        {
            color_map.insert("hue".to_string(), json!(value * 0.75));
        }
        if let Some(raw) = attrs.get(&format!("SaturationAdjustment{}", src))
            && let Some(num) = parse_num(raw.trim_start_matches('+'))
            && let Some(json_val) = num_to_json(num)
        {
            color_map.insert("saturation".to_string(), json_val);
        }
        if let Some(raw) = attrs.get(&format!("LuminanceAdjustment{}", src))
            && let Some(num) = parse_num(raw.trim_start_matches('+'))
            && let Some(json_val) = num_to_json(num)
        {
            color_map.insert("luminance".to_string(), json_val);
        }
        if !color_map.is_empty() {
            hsl_map.insert(dst.to_string(), Value::Object(color_map));
        }
    }
    if !hsl_map.is_empty() {
        adjustments.insert("hsl".to_string(), Value::Object(hsl_map));
    }

    let grayscale = attrs
        .get("ConvertToGrayscale")
        .map(|v| is_xmp_true(Some(v)));
    if let Some(is_monochrome) = grayscale {
        adjustments.insert("monochromeEnabled".to_string(), json!(is_monochrome));
    }
    if grayscale == Some(true) {
        let mut mix_map = Map::new();
        for (src, dst) in colors {
            if let Some(val) = get_attr_as_f64(&attrs, &format!("GrayMixer{}", src)) {
                mix_map.insert(dst.to_string(), json!(val.clamp(-100.0, 100.0)));
            }
        }
        if !mix_map.is_empty() {
            adjustments.insert("monochromeMix".to_string(), Value::Object(mix_map));
        }

        let mut toning_map = Map::new();
        for (xmp_key, rr_key) in [
            ("SplitToningShadowHue", "shadowHue"),
            ("SplitToningShadowSaturation", "shadowSaturation"),
            ("SplitToningHighlightHue", "highlightHue"),
            ("SplitToningHighlightSaturation", "highlightSaturation"),
            ("SplitToningBalance", "balance"),
        ] {
            if let Some(val) = get_attr_as_f64(&attrs, xmp_key) {
                toning_map.insert(rr_key.to_string(), json!(val));
            }
        }
        if !toning_map.is_empty() {
            adjustments.insert("monochromeToning".to_string(), Value::Object(toning_map));
        }
    }

    let mut shadows_map = Map::new();
    let mut midtones_map = Map::new();
    let mut highlights_map = Map::new();
    let mut global_map = Map::new();
    if let Some(raw) = attrs.get("SplitToningShadowHue")
        && let Some(num) = parse_num(raw)
        && let Some(json_val) = num_to_json(num)
    {
        shadows_map.insert("hue".to_string(), json_val);
    }
    if let Some(raw) = attrs.get("ColorGradeMidtoneHue")
        && let Some(num) = parse_num(raw)
        && let Some(json_val) = num_to_json(num)
    {
        midtones_map.insert("hue".to_string(), json_val);
    }
    if let Some(raw) = attrs.get("SplitToningHighlightHue")
        && let Some(num) = parse_num(raw)
        && let Some(json_val) = num_to_json(num)
    {
        highlights_map.insert("hue".to_string(), json_val);
    }
    if let Some(raw) = attrs.get("SplitToningShadowSaturation")
        && let Some(num) = parse_num(raw)
        && let Some(json_val) = num_to_json(num)
    {
        shadows_map.insert("saturation".to_string(), json_val);
    }
    if let Some(raw) = attrs.get("ColorGradeMidtoneSat")
        && let Some(num) = parse_num(raw)
        && let Some(json_val) = num_to_json(num)
    {
        midtones_map.insert("saturation".to_string(), json_val);
    }
    if let Some(raw) = attrs.get("SplitToningHighlightSaturation")
        && let Some(num) = parse_num(raw)
        && let Some(json_val) = num_to_json(num)
    {
        highlights_map.insert("saturation".to_string(), json_val);
    }
    if let Some(raw) = attrs.get("ColorGradeShadowLum")
        && let Some(num) = parse_num(raw)
        && let Some(json_val) = num_to_json(num)
    {
        shadows_map.insert("luminance".to_string(), json_val);
    }
    if let Some(raw) = attrs.get("ColorGradeMidtoneLum")
        && let Some(num) = parse_num(raw)
        && let Some(json_val) = num_to_json(num)
    {
        midtones_map.insert("luminance".to_string(), json_val);
    }
    if let Some(raw) = attrs.get("ColorGradeHighlightLum")
        && let Some(num) = parse_num(raw)
        && let Some(json_val) = num_to_json(num)
    {
        highlights_map.insert("luminance".to_string(), json_val);
    }
    if let Some(raw) = attrs.get("ColorGradeGlobalHue")
        && let Some(num) = parse_num(raw)
        && let Some(json_val) = num_to_json(num)
    {
        global_map.insert("hue".to_string(), json_val);
    }
    if let Some(raw) = attrs.get("ColorGradeGlobalSat")
        && let Some(num) = parse_num(raw)
        && let Some(json_val) = num_to_json(num)
    {
        global_map.insert("saturation".to_string(), json_val);
    }
    if let Some(raw) = attrs.get("ColorGradeGlobalLum")
        && let Some(num) = parse_num(raw)
        && let Some(json_val) = num_to_json(num)
    {
        global_map.insert("luminance".to_string(), json_val);
    }
    if let Some(raw) = attrs.get("SplitToningBalance")
        && let Some(num) = parse_num(raw)
        && let Some(json_val) = num_to_json(num)
    {
        color_grading_map.insert("balance".to_string(), json_val);
    }
    if !shadows_map.is_empty() {
        color_grading_map.insert("shadows".to_string(), Value::Object(shadows_map));
    }
    if !midtones_map.is_empty() {
        color_grading_map.insert("midtones".to_string(), Value::Object(midtones_map));
    }
    if !highlights_map.is_empty() {
        color_grading_map.insert("highlights".to_string(), Value::Object(highlights_map));
    }
    if !global_map.is_empty() {
        color_grading_map.insert("global".to_string(), Value::Object(global_map));
    }
    if !color_grading_map.is_empty() {
        adjustments.insert("colorGrading".to_string(), Value::Object(color_grading_map));
    }

    let curve_mappings = [
        (["ToneCurvePV2012", "ToneCurve"], "luma"),
        (["ToneCurvePV2012Red", "ToneCurveRed"], "red"),
        (["ToneCurvePV2012Green", "ToneCurveGreen"], "green"),
        (["ToneCurvePV2012Blue", "ToneCurveBlue"], "blue"),
    ];
    for (xmp_curves, rr_curve) in curve_mappings {
        for xmp_curve in xmp_curves {
            if let Some(crate::metadata::xmp_dom::PhotoProperty::List(items)) =
                properties.get(xmp_curve)
                && let Some(points) = parse_tone_curve_points(items)
            {
                curves_map.insert(rr_curve.to_string(), Value::Array(points));
                break;
            }
        }
    }
    let look_curves = extract_nested_look_luma_curves(xmp_content);
    crate::library::rapidroom_lightroom_curves::apply_imported_curves(
        &mut adjustments,
        &attrs,
        &look_curves,
        &mut curves_map,
        include_crop_transform,
    );
    if !curves_map.is_empty() {
        adjustments.insert("curves".to_string(), Value::Object(curves_map));
    }

    if include_crop_transform && let Some(image_kind) = image_kind {
        apply_missing_photo_defaults(&attrs, &properties, &mut adjustments, image_kind);
    }

    if is_xmp_true(attrs.get("AutoLateralCA")) {
        adjustments.insert("autoLateralCa".to_string(), json!(true));
    }
    if include_crop_transform {
        import_xmp_crop(
            xmp_content,
            &attrs,
            &mut adjustments,
            fallback_image_dimensions,
        );
        import_lens_profile(&attrs, &mut adjustments);

        // Masks live in the same space as the crop: oriented and rotated by
        // the imported rotation, before cropping.
        let frame =
            xmp_image_dimensions(xmp_content, fallback_image_dimensions).map(|(width, height)| {
                crate::integrations::lightroom_masks::ImageFrame {
                    width,
                    height,
                    orientation: xmp_orientation(xmp_content),
                    rotation: adjustments
                        .get("rotation")
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0),
                }
            });
        let (masks, summary) =
            crate::integrations::lightroom_masks::import_lightroom_masks_for_image(
                xmp_content,
                frame.as_ref(),
                image_path,
                |mask| {
                    scale_lightroom_exposure(mask, SCALE_LIGHTROOM_MASK_EXPOSURE_TO_RAPIDRAW_UNITS)
                },
            );
        if let Some(report) = mask_report {
            *report = summary;
        }
        if !masks.is_empty() {
            adjustments.insert("masks".to_string(), Value::Array(masks));
        }
    }

    Ok(preset_from_xmp_fields(
        &attrs,
        adjustments,
        include_crop_transform,
    ))
}

pub const UNNAMED_PRESET: &str = "Imported Preset";

pub fn preset_from_xmp_fields(
    attrs: &HashMap<String, String>,
    adjustments: Map<String, Value>,
    include_crop_transform: bool,
) -> Preset {
    let preset_name = attrs
        .get("Name")
        .filter(|v| !v.is_empty())
        .cloned()
        .unwrap_or_else(|| UNNAMED_PRESET.to_string());

    Preset {
        id: Uuid::new_v4().to_string(),
        name: preset_name,
        description: None,
        adjustments: Value::Object(adjustments),
        include_masks: Some(false),
        include_crop_transform: Some(include_crop_transform),
        preset_type: Some("style".to_string()),
        curve_preset: None,
        favorite: None,
        camera_model_restriction: attrs
            .get("CameraModelRestriction")
            .cloned()
            .filter(|v| !v.is_empty()),
        unavailable_reason: None,
        left_out: Vec::new(),
    }
}

/// Lightroom omits controls at their defaults from photo XMP, but preset XMP
/// is a sparse patch. Fill only the native controls we can represent, and only
/// when this is a photo development record rather than metadata or a preset.
pub fn apply_missing_photo_defaults(
    attrs: &HashMap<String, String>,
    properties: &HashMap<String, crate::metadata::xmp_dom::PhotoProperty>,
    adjustments: &mut Map<String, Value>,
    image_kind: XmpImageKind,
) {
    if attrs
        .get("HasSettings")
        .is_some_and(|value| value.eq_ignore_ascii_case("false") || value == "0")
    {
        return;
    }
    // Importer history and Lightroom sidecars in the source audit cover PV 5
    // through 15. Values outside this range (or a missing/unparseable PV) keep
    // explicit fields, but are too uncertain for us to infer omitted defaults.
    if !has_supported_photo_default_process_version(attrs) {
        return;
    }

    // HasSettings is Lightroom's explicit signal for an otherwise-default
    // photo edit. Older/third-party sidecars may omit it, so accept a concrete
    // develop control as evidence while ignoring metadata-only fields.
    let has_develop_settings = attrs
        .get("HasSettings")
        .is_some_and(|value| value.eq_ignore_ascii_case("true") || value == "1")
        || properties.keys().any(|key| {
            is_mapped_xmp_scalar(key)
                && !matches!(
                    key.as_str(),
                    "Version"
                        | "ProcessVersion"
                        | "HasSettings"
                        | "AlreadyApplied"
                        | "CameraProfile"
                        | "ToneCurveName"
                        | "ToneCurveName2012"
                )
                || matches!(
                    key.as_str(),
                    "SharpenRadius"
                        | "SharpenDetail"
                        | "LuminanceSmoothingDetail"
                        | "LuminanceSmoothingSmoothness"
                        | "ColorNoiseReductionDetail"
                        | "ColorNoiseReductionSmoothness"
                        | "PostCropVignetteStyle"
                        | "CurveRefineSaturation"
                )
                || (key.starts_with("ToneCurve") && !key.starts_with("ToneCurveName"))
                || key.starts_with("Parametric")
        });
    if !has_develop_settings {
        return;
    }

    let raw = image_kind == XmpImageKind::Raw;
    let defaults = [
        ("Sharpness", "sharpness", if raw { 40.0 } else { 0.0 }),
        (
            "ColorNoiseReduction",
            "colorNoiseReduction",
            if raw { 25.0 } else { 0.0 },
        ),
        ("GrainSize", "grainSize", 25.0),
        ("GrainFrequency", "grainRoughness", 50.0),
        ("PostCropVignetteMidpoint", "vignetteMidpoint", 50.0),
        ("PostCropVignetteFeather", "vignetteFeather", 50.0),
    ];
    for (xmp_key, rapidroom_key, value) in defaults {
        if !attrs.contains_key(xmp_key) && !adjustments.contains_key(rapidroom_key) {
            let value = if xmp_key == "Sharpness" {
                (value / 150.0) * 100.0
            } else {
                value
            };
            adjustments.insert(rapidroom_key.to_string(), json!(value));
        }
    }

    // Lightroom's roundness default is 0, the frame-shaped oval, which is +100 here.
    if attrs.contains_key("PostCropVignetteAmount")
        && !attrs.contains_key("PostCropVignetteRoundness")
        && !adjustments.contains_key("vignetteRoundness")
    {
        adjustments.insert("vignetteRoundness".to_string(), json!(100));
    }

    if !attrs.contains_key("ColorGradeBlending")
        && let Some(Value::Object(color_grading)) = adjustments.get_mut("colorGrading")
    {
        color_grading.insert("blending".to_string(), json!(50.0));
    }
}
