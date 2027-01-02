use super::*;

#[cfg(test)]
thread_local! {
    /// Header lookups this test thread has made.
    pub(crate) static HEADER_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Stands in for the in-camera crop of every ARW this test thread asks about.
    pub(crate) static CAMERA_CROP: std::cell::Cell<Option<Crop>> = const { std::cell::Cell::new(None) };
}

/// A rawler header lookup (dimensions, as-shot, camera crop) by path. A local
/// file is mapped whole, as before. On a network share only a prefix is read:
/// see `read_raw_header_from`.
pub fn read_raw_header<T: std::fmt::Debug>(
    path: &std::path::Path,
    read: impl Fn(&[u8]) -> Option<T>,
) -> Option<T> {
    try_read_raw_header(path, read).ok().flatten()
}
/// `read_raw_header`, but an error when the file could not be read this time: the answer must
/// not be remembered then.
pub(crate) fn try_read_raw_header<T: std::fmt::Debug>(
    path: &std::path::Path,
    read: impl Fn(&[u8]) -> Option<T>,
) -> std::io::Result<Option<T>> {
    use crate::decode::rapidroom_image_loader::{RawBytes, RawFile};
    #[cfg(test)]
    HEADER_READS.with(|reads| reads.set(reads.get() + 1));
    let file = RawFile::open(path)?;
    let header = read_raw_header_from(&file, read);
    if header.is_none() && file.read_failed() {
        return Err(std::io::Error::other("file read failed"));
    }
    Ok(header)
}
/// On a network share, rawler parses a file-sized buffer holding the first
/// 256 KB (then 1, 4, 16 MB) followed by filler, so header lookups do not
/// pull the raw data over the network. Rawler checks that the raw data lies
/// inside the file even when it does not decode it, which a bare prefix
/// fails. The answer counts only when both parses log no rawler warning and
/// agree with zero and with 0xFF filler. The warning check is what catches
/// most lookups that reach the filler: an IFD read from zeros is a valid empty
/// IFD, and an invalid AsShotNeutral or DefaultCrop is dropped with a warning
/// whatever the filler holds. So when warnings cannot be seen (no logger), or
/// no prefix gives a clean answer, the whole file is read. Bytes already read
/// are kept, so the whole file is read only once.
pub(crate) fn read_raw_header_from<T: std::fmt::Debug>(
    file: &crate::decode::rapidroom_image_loader::RawFile,
    read: impl Fn(&[u8]) -> Option<T>,
) -> Option<T> {
    use crate::decode::rapidroom_image_loader::{RawBytes, RawFile};
    if let RawFile::Whole(bytes) = file {
        return read(bytes);
    }
    let total = usize::try_from(file.len()).ok()?;
    let mut bytes = Vec::new();
    if prefix_warnings_seen() {
        let attempt = |bytes: &[u8]| {
            READING_PREFIX.with(|reading| reading.set(true));
            PREFIX_WARNED.with(|warned| warned.set(false));
            let found = catch_unwind(AssertUnwindSafe(|| read(bytes)));
            READING_PREFIX.with(|reading| reading.set(false));
            found
                .ok()
                .flatten()
                .filter(|_| !PREFIX_WARNED.with(Cell::get))
        };
        let mut len = 256 * 1024;
        while len < total && len <= 16 * 1024 * 1024 {
            bytes.extend_from_slice(&file.range(bytes.len() as u64, (len - bytes.len()) as u64)?);
            let mut padded = bytes.clone();
            padded.resize(total, 0);
            if let Some(found) = attempt(&padded) {
                padded[len..].fill(0xFF);
                if attempt(&padded)
                    .is_some_and(|other| format!("{other:?}") == format!("{found:?}"))
                {
                    return Some(found);
                }
            }
            len *= 4;
        }
    }
    bytes.extend_from_slice(&file.range(bytes.len() as u64, (total - bytes.len()) as u64)?);
    read(&bytes).filter(|_| !file.read_failed())
}
/// Whether a rawler warning logged during a prefix read reaches
/// `swallow_prefix_log`, which needs the app logger.
pub(super) fn prefix_warnings_seen() -> bool {
    READING_PREFIX.with(|reading| reading.set(true));
    PREFIX_WARNED.with(|warned| warned.set(false));
    log::warn!(target: "rawler::prefix_check", "prefix read check");
    READING_PREFIX.with(|reading| reading.set(false));
    PREFIX_WARNED.with(Cell::get)
}
/// Daylight matrix the renderer uses, then the camera-database matrix.
pub(crate) fn daylight_color_matrix(raw_image: &RawImage) -> Option<&FlatMatrix> {
    illuminant_color_matrix(raw_image, Illuminant::D65)
        .or_else(|| illuminant_color_matrix(raw_image, Illuminant::D50))
        .or_else(|| primary_color_matrix(raw_image))
        .or_else(|| {
            raw_image
                .camera
                .color_matrix
                .get(&Illuminant::D65)
                .or_else(|| raw_image.camera.color_matrix.get(&Illuminant::D50))
        })
}
pub(super) enum DevelopAlignment {
    Apply(Option<LateralCa>),
    Measure,
}
pub fn develop_for_ca(file_bytes: &[u8]) -> Result<Rgb32FImage> {
    let developed = develop_raw(
        file_bytes,
        false,
        0.0,
        true,
        DevelopAlignment::Measure,
        false,
        None,
    )?;
    Ok(developed.image.into_rgb32f())
}
pub(super) fn develop_raw(
    file_bytes: &[u8],
    fast_demosaic: bool,
    denoise: f32,
    remove_hot_pixels: bool,
    alignment: DevelopAlignment,
    match_camera: bool,
    cancel_token: Option<(Arc<AtomicUsize>, usize)>,
) -> Result<Developed> {
    let check_cancel = || -> Result<()> {
        if let Some((tracker, generation)) = &cancel_token
            && tracker.load(Ordering::SeqCst) != *generation
        {
            return Err(anyhow!("Load cancelled"));
        }
        Ok(())
    };

    check_cancel()?;

    let source = RawSource::new_from_slice(file_bytes);
    let decoder = crate::decode::rapidroom_raw_size::get_decoder(&source)?;

    check_cancel()?;
    let mut raw_image: RawImage = decoder.raw_image(&source, &RawDecodeParams::default(), false)?;
    let is_floating_point = matches!(raw_image.data, RawImageData::Float(_));
    apply_opcodes(&mut raw_image, OpcodeStage::List1);
    linearize_samples(&mut raw_image);
    if remove_hot_pixels {
        check_cancel()?;
        repair_hot_pixels(&mut raw_image);
    }

    // Retain the full recommended sensor image for editable camera aspect crops.
    if let Some(default_area) = raw_image.default_crop_area {
        raw_image.crop_area = Some(default_area);
    }

    let (measure, lateral_ca) = match alignment {
        DevelopAlignment::Apply(ca) => {
            (false, ca.filter(|ca| ca.measurement != Some(AutoCa::NONE)))
        }
        DevelopAlignment::Measure => (true, None),
    };
    let orientation = if measure {
        Orientation::Normal
    } else {
        metadata_orientation(decoder.as_ref(), &source)?
    };

    raw_image.wb_coeffs = crate::decode::multi_exposure::neutralize_wb_if_multiexposure(
        raw_image.wb_coeffs,
        file_bytes,
    );
    let sony_balance = restore_sony_white_balance(&mut raw_image, decoder.as_ref(), &source);

    let camera_to_working = CameraToWorking::new(&raw_image);
    let cfa_balance = camera_to_working
        .is_some()
        .then(|| cfa_white_balance(&raw_image))
        .flatten();
    let (clamp_limit, denoise) = if fast_demosaic {
        (1.0, 0.0)
    } else {
        (HIGHLIGHT_HEADROOM, denoise)
    };
    let finish = |camera: Option<Camera>, floor: [f32; 3]| Finish {
        camera: if measure { None } else { camera },
        orientation,
        denoise,
        floor: if measure { [0.0; 3] } else { floor },
        lateral_ca,
    };
    let fit_camera = |size: Dim2, camera: &(dyn Fn(usize, usize) -> [f32; 3] + Sync)| {
        let to_working = camera_to_working.as_ref().filter(|_| match_camera)?;
        catch_unwind(AssertUnwindSafe(|| {
            let preview = embedded_raw_preview(file_bytes, "", MATCH_PREVIEW_SIZE)?;
            let scene =
                camera_match::scene_proxy((size.w, size.h), camera, |p| to_working.pixel(&p));
            camera_match::fit(&scene, &preview, orientation)
        }))
        .ok()
        .flatten()
    };

    if cfa_balance.is_some() {
        check_cancel()?;
        scale_mosaic(&mut raw_image)?;
    }
    if let (Some(wb), Some(camera_to_working)) = (cfa_balance, &camera_to_working)
        && let Some(mosaic) = Mosaic::new(&raw_image, wb)
    {
        check_cancel()?;
        let camera = camera_to_working.camera(wb, clamp_limit);
        let finish = finish(Some(camera), mosaic.floor());
        let binned = || {
            let (data, dim) = mosaic.bin();
            let crop = default_crop(
                raw_image.crop_area,
                raw_image.active_area,
                raw_image.dim(),
                dim,
            );
            (data, dim.w, crop)
        };
        let fit_binned = |data: &[[f32; 3]], stride: usize, crop: Rect| {
            fit_camera(crop.d, &|x, y| {
                let p = data[(crop.p.y + y) * stride + crop.p.x + x];
                std::array::from_fn(|c| p[c] / wb[c])
            })
        };
        let mut camera_match = None;
        let (radius, image) = if fast_demosaic {
            let (data, stride, crop) = binned();
            check_cancel()?;
            let image = rayon::in_place_scope(|scope| {
                scope.spawn(|_| camera_match = fit_binned(&data, stride, crop));
                develop::finish_rgb(
                    &crop_rows(&data, stride, crop),
                    crop.d.w as u32,
                    crop.d.h as u32,
                    &finish,
                )
            });
            (None, image)
        } else {
            let mut radius = None;
            let image = rayon::in_place_scope(|scope| {
                scope.spawn(|_| radius = mosaic.blur_radius());
                if match_camera {
                    scope.spawn(|_| {
                        let (data, stride, crop) = binned();
                        camera_match = fit_binned(&data, stride, crop);
                    });
                }
                mosaic.develop(
                    mosaic_crop(&raw_image, mosaic.domain()),
                    &finish,
                    check_cancel,
                )
            });
            (radius, image?)
        };
        let capture = Capture {
            radius,
            camera: Some(camera.matrix),
        };
        return Ok(Developed {
            image: DynamicImage::ImageRgb32F(image),
            capture,
            camera_match,
        });
    }

    check_cancel()?;
    if matches!(raw_image.photometric, RawPhotometricInterpretation::Cfa(_)) {
        raw_image = raw_image.linearize()?;
    } else {
        scale_linear(&mut raw_image)?;
    }
    check_cancel()?;

    let RawImageData::Float(data) = &raw_image.data else {
        return Err(anyhow!("Raw image data was not scaled"));
    };
    let (width, channels) = (raw_image.width, raw_image.cpp);
    let crop = linear_crop(&raw_image);
    let camera_match = (channels == 3)
        .then(|| {
            fit_camera(crop.d, &|x, y| {
                let at = ((crop.p.y + y) * width + crop.p.x + x) * channels;
                std::array::from_fn(|c| data[at + c])
            })
        })
        .flatten();

    if let (Some(wb), Some(camera_to_working), 3) = (cfa_balance, &camera_to_working, channels) {
        let camera = camera_to_working.camera(wb, clamp_limit);
        let data = map_crop(data, width, channels, crop, |p| {
            std::array::from_fn(|c| p[c].max(0.0) * wb[c])
        });
        check_cancel()?;
        let capture = Capture {
            radius: None,
            camera: Some(camera.matrix),
        };
        let image = develop::finish_rgb(
            &data,
            crop.d.w as u32,
            crop.d.h as u32,
            &finish(Some(camera), [0.0; 3]),
        );
        return Ok(Developed {
            image: DynamicImage::ImageRgb32F(image),
            capture,
            camera_match,
        });
    }

    if measure && channels < 3 {
        return Err(anyhow!(
            "No separate colour channels for lateral CA measurement"
        ));
    }
    // This fallback feeds working RGB to develop. The measurement must see
    // the same channels the alignment will sample.
    let data = match (channels, &camera_to_working) {
        (1, _) => map_crop(data, width, channels, crop, |p| {
            [p[0].clamp(0.0, clamp_limit); 3]
        }),
        (3, _) | (4, Some(_)) => {
            let uncalibrated_to_working = camera_to_working.is_none().then(srgb_to_working);
            map_crop(data, width, channels, crop, |p| {
                let blown = sony_balance
                    .as_ref()
                    .map(|balance| balance.neutral_highlight(p));
                let p = blown.as_ref().map_or(p, |p| &p[..]);
                let camera = camera_to_working
                    .as_ref()
                    .map_or([p[0], p[1], p[2]], |camera_to_working| {
                        camera_to_working.pixel(p)
                    });
                let [r, g, b] = camera.map(|c| c.max(0.0));
                let (r, g, b) = if is_floating_point {
                    (r, g, b)
                } else {
                    recover_clipped_pixel(r, g, b)
                };
                let recovered = Vec3::new(r, g, b);
                let rgb = uncalibrated_to_working.map_or(recovered, |matrix| matrix * recovered);
                rgb.clamp(Vec3::ZERO, Vec3::splat(clamp_limit)).to_array()
            })
        }
        _ => return Err(anyhow!("Unsupported raw image with {} channels", channels)),
    };
    drop(raw_image);
    check_cancel()?;

    let image = rgb_pixels_to_rgb(data, crop.d.w as u32, crop.d.h as u32)?;
    Ok(Developed {
        image: develop::enhance_aligned(
            apply_orientation(DynamicImage::ImageRgb32F(image), orientation),
            denoise,
            lateral_ca,
        ),
        capture: Capture::default(),
        camera_match,
    })
}
pub(super) fn as_shot_white_balance_from_raw(raw_image: &RawImage) -> Option<WhiteBalance> {
    if raw_image.cpp == 1 && !matches!(raw_image.photometric, RawPhotometricInterpretation::Cfa(_))
    {
        return None;
    }

    // Sony lossless M/S ARWs contain already white-balanced RGB. Rawler replaces
    // their sensor WB coefficients with unity; these are development gains, not
    // a camera neutral. Inverting the sensor matrices invents an extreme tint,
    // which the first relative edit clamps and turns the whole image magenta.
    // restore_sony_white_balance puts the sensor WB back. Without it in the
    // file, use the reference fallback.
    if raw_image.make.eq_ignore_ascii_case("SONY")
        && raw_image.cpp == 3
        && is_linear_raw_format(raw_image)
        && wb_is_development_gain(raw_image)
        && !is_merge_with_light(raw_image)
    {
        return None;
    }

    as_shot_color(raw_image).map(|(white_balance, _)| white_balance)
}
const SONY_WB_RGGB_LEVELS: u16 = 0x7313;
const SONY_WB_CORRECTION: u16 = 0x7039;
/// Sony's lossless M and S raws hold RGB the camera has already balanced, and
/// rawler drops the gains. The raw IFD still lists the as-shot gains and, as a
/// correction, how they differ from the ones in the samples (an ILCE-7CR set to
/// 5600 K had applied its auto white balance). Put the as-shot gains back and
/// scale the samples to sensor values, so that the file gets the light and the
/// colour matrix an L raw of the same scene gets.
pub(super) fn restore_sony_white_balance(
    raw_image: &mut RawImage,
    decoder: &dyn Decoder,
    source: &RawSource,
) -> Option<SonyBalance> {
    if !raw_image.make.eq_ignore_ascii_case("SONY")
        || raw_image.cpp != 3
        || !is_linear_raw_format(raw_image)
        || !wb_is_development_gain(raw_image)
    {
        return None;
    }
    let (levels, correction) = decoder
        .ifd(source, &RawDecodeParams::default(), WellKnownIFD::Raw)
        .ok()
        .flatten()
        .and_then(|ifd| {
            let number = |tag: u16, index| {
                let value = ifd.get_entry(tag)?.value.get_f32(index).ok().flatten();
                value.filter(|v| v.is_finite() && *v > 0.0)
            };
            let level = |index| number(SONY_WB_RGGB_LEVELS, index);
            let correction = |index| number(SONY_WB_CORRECTION, index).unwrap_or(1.0);
            Some((
                [level(0)?, level(1)?, level(2)?, level(3)?],
                [correction(0), correction(1), correction(2)],
            ))
        })?;
    Some(apply_sony_white_balance(raw_image, levels, correction))
}
pub(super) fn apply_sony_white_balance(
    raw_image: &mut RawImage,
    [r, g1, g2, b]: [f32; 4],
    correction: [f32; 3],
) -> SonyBalance {
    let green = 0.5 * (g1 + g2);
    let gains = [r / green, 1.0, b / green];
    raw_image.wb_coeffs = [gains[0], gains[1], gains[2], f32::NAN];
    // A white level raised by the applied gain divides it out of the samples.
    let black = &raw_image.blacklevel.levels;
    let applied: [f32; 3] = std::array::from_fn(|c| gains[c] / correction[c]);
    for ((white, black), applied) in raw_image.whitelevel.0.iter_mut().zip(black).zip(applied) {
        let black = black.as_f32();
        *white = (black + (*white as f32 - black) * applied).round() as u32;
    }
    SonyBalance {
        applied,
        correction,
    }
}
/// The balance the camera applied to the samples of a Sony M or S raw, and the
/// as-shot one relative to it.
pub(super) struct SonyBalance {
    pub(super) applied: [f32; 3],
    correction: [f32; 3],
}
impl SonyBalance {
    /// The camera clips after its balance, so a blown area is stored neutral and
    /// the correction would tint it. Leave the correction out where all three
    /// channels are clipped, at the level of the brightest one: the light there
    /// was at least that bright, and the area must not end up darker than its rim.
    #[inline]
    pub(super) fn neutral_highlight(&self, p: &[f32]) -> [f32; 3] {
        let stored: [f32; 3] = std::array::from_fn(|c| p[c] * self.applied[c]);
        let blown = smoothstep(1.0, 1.1, stored[0].min(stored[1]).min(stored[2]));
        let [r, g, b] = self.correction;
        let brightest = r.max(g).max(b);
        std::array::from_fn(|c| p[c] * (1.0 + (brightest / self.correction[c] - 1.0) * blown))
    }
}
pub(super) fn wb_is_development_gain(raw_image: &RawImage) -> bool {
    raw_image.wb_coeffs[..3] == [1.0; 3]
}
pub(super) fn borrowed_raw_source(file_bytes: &[u8]) -> RawSource {
    RawSource::new_from_slice(file_bytes)
}
pub fn with_raw_source<T>(file_bytes: &[u8], f: impl FnOnce(&RawSource) -> T) -> T {
    let source = borrowed_raw_source(file_bytes);
    f(&source)
}
/// A DNG we merged holds colors that are already balanced. Since #1370 its color matrix names the light of
/// its sources. Before, it was the same for every merge.
pub(super) fn is_merge_without_light(raw_image: &RawImage) -> bool {
    let fixed = crate::merge::white_balance::color_matrix(None);
    holds_balanced_rgb(raw_image)
        && primary_color_matrix(raw_image).is_some_and(|matrix| {
            matrix.len() == fixed.len()
                && matrix
                    .iter()
                    .zip(fixed)
                    .all(|(value, fixed)| (f64::from(*value) - fixed).abs() < 1e-5)
        })
}
fn is_merge_with_light(raw_image: &RawImage) -> bool {
    let to_working = primary_color_matrix(raw_image)
        .and_then(|matrix| crate::decode::white_balance::camera_to_working(matrix, &[1.0; 3]));
    let is_working = to_working.is_some_and(|columns| {
        columns.iter().enumerate().all(|(channel, column)| {
            (0..3).all(|row| (column[row] - f32::from(row == channel)).abs() < 1e-3)
        })
    });
    holds_balanced_rgb(raw_image) && is_working && !is_merge_without_light(raw_image)
}
fn holds_balanced_rgb(raw_image: &RawImage) -> bool {
    raw_image.cpp == 3 && is_linear_raw_format(raw_image) && wb_is_development_gain(raw_image)
}
pub(super) fn is_linear_raw_format(raw_image: &RawImage) -> bool {
    matches!(
        raw_image.photometric,
        RawPhotometricInterpretation::LinearRaw
    )
}
pub fn get_raw_dimensions(file_bytes: &[u8]) -> Option<(u32, u32, bool)> {
    std::panic::catch_unwind(|| {
        let source = borrowed_raw_source(file_bytes);
        let decoder = crate::decode::rapidroom_raw_size::get_decoder(&source).ok()?;
        let raw_img = decoder
            .raw_image(&source, &RawDecodeParams::default(), true)
            .ok()?;
        let (w, h) = raw_img
            .crop_area
            .map_or((raw_img.width, raw_img.height), |r| (r.d.w, r.d.h));
        Some((w as u32, h as u32, is_linear_raw_format(&raw_img)))
    })
    .ok()
    .flatten()
}
pub(super) fn intersect_rect(
    a: rawler::imgop::Rect,
    b: rawler::imgop::Rect,
) -> rawler::imgop::Rect {
    use rawler::imgop::{Dim2, Point, Rect};
    let x0 = a.p.x.max(b.p.x);
    let y0 = a.p.y.max(b.p.y);
    let x1 = (a.p.x + a.d.w).min(b.p.x + b.d.w);
    let y1 = (a.p.y + a.d.h).min(b.p.y + b.d.h);
    Rect::new(
        Point::new(x0, y0),
        Dim2::new(x1.saturating_sub(x0), y1.saturating_sub(y0)),
    )
}
pub(super) fn oriented_camera_crop(
    crop: rawler::imgop::Rect,
    base: rawler::imgop::Rect,
    orientation: Orientation,
) -> Crop {
    let mut x = crop.p.x - base.p.x;
    let mut y = crop.p.y - base.p.y;
    let (mut width, mut height) = (crop.d.w, crop.d.h);
    let (transpose, flip_x, flip_y) = orientation.to_flips();
    if flip_x {
        x = base.d.w - x - width;
    }
    if flip_y {
        y = base.d.h - y - height;
    }
    if transpose {
        std::mem::swap(&mut x, &mut y);
        std::mem::swap(&mut width, &mut height);
    }
    Crop {
        x: x as f64,
        y: y as f64,
        width: width as f64,
        height: height as f64,
    }
}
/// Camera aspect crop in the full developed image's oriented pixel coordinates.
/// The pin's `default_crop_area` is the full recommended frame; `crop_area` is the
/// in-camera aspect rect. Only tests need the whole-file form now.
#[cfg(test)]
pub fn camera_crop_from_bytes(file_bytes: &[u8]) -> Option<Crop> {
    camera_crop_parsed(file_bytes).flatten()
}
/// `Some(None)` when the raw parses but has no in-camera crop, so a header
/// lookup on a prefix can tell that answer from a parse that needs more bytes.
pub(super) fn camera_crop_parsed(file_bytes: &[u8]) -> Option<Option<Crop>> {
    let source = borrowed_raw_source(file_bytes);
    let decoder = crate::decode::rapidroom_raw_size::get_decoder(&source).ok()?;
    let raw_image = decoder
        .raw_image(&source, &RawDecodeParams::default(), true)
        .ok()?;
    let Some(mut base) = raw_image.default_crop_area else {
        return Some(None);
    };
    if let Some(active) = raw_image.active_area {
        base = intersect_rect(base, active);
    }
    let Some(crop) = raw_image.crop_area else {
        return Some(None);
    };
    let orientation = metadata_orientation(decoder.as_ref(), &source).ok()?;
    Some(Some(oriented_camera_crop(crop, base, orientation)))
}
pub fn apply_camera_crop_default(adjustments: &mut serde_json::Value, crop: Option<Crop>) {
    if adjustments.get("crop").is_some() {
        return;
    }
    let Some(crop) = crop else {
        return;
    };
    if adjustments.is_null() {
        *adjustments = serde_json::json!({});
    }
    if let Some(object) = adjustments.as_object_mut() {
        object.insert("crop".into(), serde_json::json!(crop));
        object
            .entry("aspectRatio")
            .or_insert_with(|| serde_json::json!(crop.width / crop.height));
    }
}
pub fn apply_camera_crop_default_from_path(
    adjustments: &mut serde_json::Value,
    source_path: &std::path::Path,
) {
    if adjustments.get("crop").is_some()
        || !source_path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("arw"))
    {
        return;
    }
    #[cfg(test)]
    if let Some(crop) = CAMERA_CROP.get() {
        return apply_camera_crop_default(adjustments, Some(crop));
    }
    let crop = read_raw_header(source_path, |bytes| {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| camera_crop_parsed(bytes)))
            .ok()
            .flatten()
    })
    .flatten();
    apply_camera_crop_default(adjustments, crop);
}
