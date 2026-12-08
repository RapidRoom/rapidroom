//! Sony ARW radial tables. Formulae and knot coordinates are reimplemented
//! from darktable's src/iop/lens.cc (_init_coeffs_md_v1) and src/common/exif.cc.
//! Copyright (C) 2019-2026 darktable developers, GPL-3.0-or-later.
//! https://github.com/darktable-org/darktable/blob/master/src/iop/lens.cc
//!
//! These are native radial samples, not Lensfun polynomial coefficients.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::collections::VecDeque;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::SystemTime;

pub const SONY_KNOTS: usize = 16;

type SourceKey = (PathBuf, u64, SystemTime);
type SourceCache = VecDeque<(SourceKey, Option<SonyCameraData>)>;
static SOURCE_CACHE: once_cell::sync::Lazy<Mutex<SourceCache>> =
    once_cell::sync::Lazy::new(|| Mutex::new(VecDeque::new()));

fn source_key(path: &Path) -> Option<SourceKey> {
    let metadata = std::fs::metadata(path).ok()?;
    Some((
        path.to_path_buf(),
        metadata.len(),
        metadata.modified().ok()?,
    ))
}

/// The table of a Sony ARW already read in this session, for the price of one `stat`.
fn cached_source_data(path: &Path) -> Option<Option<SonyCameraData>> {
    let key = source_key(path)?;
    SOURCE_CACHE
        .lock()
        .unwrap()
        .iter()
        .find(|(stamp, _)| *stamp == key)
        .map(|(_, data)| data.clone())
}

fn source_data(path: &Path, exif: &HashMap<String, String>) -> Option<SonyCameraData> {
    if !path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("arw"))
        || !exif
            .get("Make")
            .is_some_and(|maker| maker.trim().eq_ignore_ascii_case("sony"))
    {
        return None;
    }
    let key = source_key(path)?;
    if let Some((_, data)) = SOURCE_CACHE
        .lock()
        .unwrap()
        .iter()
        .find(|(stamp, _)| *stamp == key)
    {
        return data.clone();
    }
    // Old .rrexif/.rrdata caches may predate retention of Sony's tables.
    // Read the bounded source TIFF tags, not possibly stale sidecar strings.
    let data = crate::decode::rapidroom_image_loader::RawFile::open(path)
        .ok()
        .and_then(|file| {
            let mut fields = HashMap::from([("Make".into(), "SONY".into())]);
            for (tag, values) in
                crate::metadata::exif_processing::sony_correction_metadata_in(&file)
            {
                fields.insert(
                    tag.to_string(),
                    values
                        .iter()
                        .map(i16::to_string)
                        .collect::<Vec<_>>()
                        .join(" "),
                );
            }
            SonyCameraData::from_exif(path, &fields)
        });
    let mut cache = SOURCE_CACHE.lock().unwrap();
    cache.retain(|(stamp, _)| stamp.0 != key.0);
    if cache.len() == 64 {
        cache.pop_front();
    }
    cache.push_back((key, data.clone()));
    data
}

fn is_camera_recipe(adjustments: &Value) -> bool {
    adjustments["lensCorrectionMode"].as_str() == Some("auto")
        && adjustments["cameraLensCorrectionVersion"].as_u64() == Some(1)
}

/// Select the production-validated component from the physical source.
pub(crate) fn distortion_for_source(path: &str, adjustments: &Value) -> Option<[i16; SONY_KNOTS]> {
    if !is_camera_recipe(adjustments) {
        return None;
    }
    let (source, sidecar) = crate::library::sidecars::parse_virtual_path(path);
    if !source
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("arw"))
    {
        return None;
    }
    // Only Sony files get an entry, so a hit answers without reading the sidecar.
    if let Some(data) = cached_source_data(&source) {
        return data?.distortion;
    }
    let exif = crate::metadata::exif_processing::read_exif_for_query(&sidecar, &source)?;
    validated_distortion(&source, &exif)
}

pub(crate) fn validated_distortion(
    source: &Path,
    exif: &HashMap<String, String>,
) -> Option<[i16; SONY_KNOTS]> {
    source_data(source, exif)?.distortion
}

#[derive(Clone, Copy)]
pub(crate) struct SonyDistortion {
    samples: [i16; SONY_KNOTS],
    amount: f64,
}

impl SonyDistortion {
    pub(crate) fn new(samples: [i16; SONY_KNOTS], amount: f32) -> Self {
        Self {
            samples,
            amount: f64::from(amount),
        }
    }

    pub(crate) fn gpu_knots(self) -> [[f32; 4]; 4] {
        std::array::from_fn(|row| {
            std::array::from_fn(|column| {
                (f64::from(self.samples[row * 4 + column]) * self.amount / 16384.0) as f32
            })
        })
    }

    fn factor(self, radius: f64) -> f64 {
        1.0 + self.amount * interpolate(&self.samples, radius).0 / 16384.0
    }

    pub(crate) fn radial_factor(self, radius: f64, crop: f64, manual: f64) -> f64 {
        let factor = self.factor(radius) / crop;
        let mapped = radius * factor;
        factor * (1.0 + manual * mapped * mapped)
    }

    pub(crate) fn auto_crop(self, cx: f64, cy: f64, manual: f64) -> f64 {
        if manual.abs() <= 1e-5 {
            // Metadata-v1 fits the maximum factor over the outer half.
            return (0..200)
                .map(|i| self.factor(0.5 + 0.5 * f64::from(i) / 199.0))
                .fold(f64::EPSILON, f64::max);
        }
        let diagonal = cx.hypot(cy);
        let scale = [cx / diagonal, cy / diagonal, 1.0]
            .into_iter()
            .map(|radius| self.radial_factor(radius, 1.0, manual))
            .fold(1.0, f64::max);
        if scale > 1.0 { scale * 1.002 } else { scale }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct SonyCameraData {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub distortion: Option<[i16; SONY_KNOTS]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vignetting: Option<[i16; SONY_KNOTS]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tca: Option<[[i16; SONY_KNOTS]; 2]>,
}

impl SonyCameraData {
    pub fn from_exif(path: &Path, exif: &HashMap<String, String>) -> Option<Self> {
        if !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("arw"))
            || !exif
                .get("Make")
                .is_some_and(|maker| maker.trim().eq_ignore_ascii_case("sony"))
        {
            return None;
        }
        let table = |key: &str, count: usize| -> Option<Vec<i16>> {
            let values: Vec<i16> = exif
                .get(key)?
                .split_whitespace()
                .take(2 * SONY_KNOTS + 2)
                .map(str::parse)
                .collect::<Result<_, _>>()
                .ok()?;
            (values.len() == count * SONY_KNOTS + 1 && values[0] == (count * SONY_KNOTS) as i16)
                .then(|| values[1..].to_vec())
        };
        let data = Self {
            distortion: table("SonyDistortionCorrParams", 1)
                .and_then(|v| v.try_into().ok())
                .filter(valid_distortion),
            vignetting: table("SonyVignettingCorrParams", 1).and_then(|v| v.try_into().ok()),
            tca: table("SonyChromaticAberrationCorrParams", 2).map(|v| {
                [
                    v[..SONY_KNOTS].try_into().expect("validated table length"),
                    v[SONY_KNOTS..].try_into().expect("validated table length"),
                ]
            }),
        };
        (data.distortion.is_some() || data.vignetting.is_some() || data.tca.is_some())
            .then_some(data)
    }

    /// Distorted/source radius factor and derivative of the source radius.
    /// Input radius is normalized to the half diagonal of the active image.
    pub fn distortion_factor_and_slope(samples: &[i16; SONY_KNOTS], radius: f64) -> (f64, f64) {
        let (value, derivative) = interpolate(samples, radius);
        let factor = 1.0 + value / 16384.0;
        (factor, factor + radius * derivative / 16384.0)
    }

    /// darktable's metadata-v1 attenuation, before geometric resampling.
    /// It is divided out of the linear source pixels. Shipping this component
    /// additionally requires independent same-shot validation.
    pub fn vignette_attenuation(samples: &[i16; SONY_KNOTS], radius: f64, amount: f64) -> f64 {
        // Interpolate the decoded attenuation samples, not their encoded EVs.
        interpolate_with(radius, |i| {
            2.0_f64.powf(1.0 - 2.0_f64.powf(amount * f64::from(samples[i]) / 8192.0))
        })
        .0
    }
}

fn valid_distortion(samples: &[i16; SONY_KNOTS]) -> bool {
    // A correction must remain a positive, invertible radial map. Each
    // piecewise-linear segment's derivative is linear, so check both ends.
    samples.iter().all(|v| 1.0 + f64::from(*v) / 16384.0 > 0.0)
        && (0..SONY_KNOTS - 1).all(|i| {
            let derivative = (f64::from(samples[i + 1]) - f64::from(samples[i]))
                * (SONY_KNOTS - 1) as f64
                / 16384.0;
            [i, i + 1].into_iter().all(|j| {
                1.0 + f64::from(samples[j]) / 16384.0
                    + (j as f64 + 0.5) / (SONY_KNOTS - 1) as f64 * derivative
                    > 0.0
            })
        })
}

fn interpolate(samples: &[i16; SONY_KNOTS], radius: f64) -> (f64, f64) {
    interpolate_with(radius, |i| f64::from(samples[i]))
}

fn interpolate_with(radius: f64, sample: impl Fn(usize) -> f64) -> (f64, f64) {
    let position = radius * (SONY_KNOTS - 1) as f64 - 0.5;
    if position <= 0.0 {
        return (sample(0), 0.0);
    }
    if position >= (SONY_KNOTS - 1) as f64 {
        return (sample(SONY_KNOTS - 1), 0.0);
    }
    let left = position.floor() as usize;
    let low = sample(left);
    let delta = sample(left + 1) - low;
    (
        low + (position - left as f64) * delta,
        delta * (SONY_KNOTS - 1) as f64,
    )
}

pub(crate) fn interpolate_camera_pixel(
    texels: &impl crate::render::geometry::Texels,
    width: usize,
    height: usize,
    x: f32,
    y: f32,
    pixel: &mut [f32],
) {
    if width == 0 || height == 0 || !x.is_finite() || !y.is_finite() {
        return;
    }
    let x = x.clamp(0.0, (width - 1) as f32);
    let y = y.clamp(0.0, (height - 1) as f32);
    let x0 = x.floor() as usize;
    let y0 = y.floor() as usize;
    let x1 = (x0 + 1).min(width - 1);
    let y1 = (y0 + 1).min(height - 1);
    let fx = x - x0 as f32;
    let fy = y - y0 as f32;
    for (channel, value) in pixel.iter_mut().enumerate().take(3) {
        let top =
            texels.channel(x0, y0, channel) * (1.0 - fx) + texels.channel(x1, y0, channel) * fx;
        let bottom =
            texels.channel(x0, y1, channel) * (1.0 - fx) + texels.channel(x1, y1, channel) * fx;
        *value = top * (1.0 - fy) + bottom * fy;
    }
}

const SONY_A058_EXIF_ALIAS: &str = "E 35-150mm F2.0-F2.8 A058";
const A058_CANONICAL_MODEL: &str = "Tamron E 35-150mm f/2-2.8 2.0-2.8 Di III VXD A058Z";

/// Resolve identity independently of calibration. The bundled A058 measurements
/// were taken on a Nikon Z8, so Sony Auto may only use the physical ARW table.
pub(crate) fn automatic_lens<'a>(
    db: &'a crate::adjustments::lens_correction::LensDatabase,
    make: &str,
    model: &str,
    lens_model: &str,
    detect: impl FnOnce() -> Option<&'a crate::adjustments::lens_correction::Lens>,
) -> Option<(&'a crate::adjustments::lens_correction::Lens, bool)> {
    use crate::adjustments::lens_correction::any_name_matches;

    let is_a058 = |lens: &crate::adjustments::lens_correction::Lens| {
        lens.get_maker().eq_ignore_ascii_case("Tamron")
            && lens.get_canonical_model_name() == A058_CANONICAL_MODEL
    };
    let sony = make.eq_ignore_ascii_case("Sony");
    if lens_model.trim().eq_ignore_ascii_case(SONY_A058_EXIF_ALIAS) {
        if !sony
            || !db.cameras.iter().any(|camera| {
                any_name_matches(&camera.maker, make)
                    && any_name_matches(&camera.model, model)
                    && camera.mount.trim().eq_ignore_ascii_case("Sony E")
            })
        {
            return None;
        }
        let mut candidates = db.lenses.iter().filter(|lens| {
            is_a058(lens)
                && lens
                    .mount
                    .iter()
                    .any(|mount| mount.trim().eq_ignore_ascii_case("Sony E"))
        });
        let lens = candidates.next()?;
        return candidates.next().is_none().then_some((lens, false));
    }

    let lens = detect()?;
    // RapidRoom's measured adaptations share the canonical model with the
    // bundled Lensfun entry. Prefer the measured one so it wins the tie.
    let lens = db
        .lenses
        .iter()
        .find(|candidate| {
            candidate.get_maker() == lens.get_maker()
                && candidate.get_canonical_model_name() == lens.get_canonical_model_name()
                && candidate.get_full_model_name().contains("TCA not included")
        })
        .unwrap_or(lens);
    Some((lens, !(sony && is_a058(lens))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::geometry::{
        apply_geometry_warp, get_geometry_params_from_json, is_geometry_identity,
    };
    use image::{DynamicImage, ImageBuffer, Rgb};
    use serde_json::json;

    fn raw(table: [i16; SONY_KNOTS]) -> Vec<u8> {
        let mut bytes = b"II\x2a\0\x08\0\0\0".to_vec();
        bytes.extend(2_u16.to_le_bytes());
        bytes.extend(0x7037_u16.to_le_bytes());
        bytes.extend(8_u16.to_le_bytes());
        bytes.extend(17_u32.to_le_bytes());
        bytes.extend(38_u32.to_le_bytes());
        bytes.extend(0x7035_u16.to_le_bytes());
        bytes.extend(8_u16.to_le_bytes());
        bytes.extend(33_u32.to_le_bytes());
        bytes.extend(72_u32.to_le_bytes());
        bytes.extend(0_u32.to_le_bytes());
        bytes.extend(16_i16.to_le_bytes());
        for value in table {
            bytes.extend(value.to_le_bytes());
        }
        // Sony/darktable: CA's count is twice the radial knot count. The
        // signed payload has sixteen red and sixteen blue samples.
        bytes.extend(32_i16.to_le_bytes());
        for value in [128_i16; SONY_KNOTS]
            .into_iter()
            .chain([-128_i16; SONY_KNOTS])
        {
            bytes.extend(value.to_le_bytes());
        }
        bytes
    }

    #[test]
    fn a058_identity_keeps_auto_on_physical_camera_data_and_leaves_nikon_shading_unavailable() {
        let (dir, path) = sony_fixture([1024; SONY_KNOTS]);
        let db = crate::adjustments::lens_correction::load_bundled_db();
        let mut exif = HashMap::from([
            ("Make".into(), "SONY".into()),
            ("Model".into(), "ILCE-7RM5".into()),
            ("LensModel".into(), "E 35-150mm F2.0-F2.8 A058".into()),
            ("FocalLength".into(), "35 mm".into()),
            ("FNumber".into(), "2".into()),
        ]);
        std::fs::write(
            crate::metadata::exif_processing::get_rrexif_path(Path::new(&path)),
            serde_json::to_vec(&exif).unwrap(),
        )
        .unwrap();
        let (maker, model) =
            crate::adjustments::lens_correction::lens_identity_from_exif(&db, &exif).unwrap();
        assert_eq!(maker, "Tamron");
        assert!(model.contains("35-150mm"));
        let profile =
            crate::adjustments::lens_correction::profile_from_exif(&db, &exif, None).unwrap();
        assert!(
            profile.distortion.is_none() && profile.vignetting.is_none() && profile.tca.is_none()
        );
        let status =
            crate::adjustments::lens_correction::lens_correction_info(path.clone(), camera_auto())
                .unwrap();
        assert!(
            serde_json::to_value(status).unwrap()["distortion"]
                .as_bool()
                .unwrap()
        );
        assert_eq!(
            get_geometry_params_from_json(&path, &camera_auto()).sony_distortion,
            Some([1024; SONY_KNOTS])
        );
        let manual = crate::adjustments::lens_correction::profile_from_exif(
            &db,
            &exif,
            Some((maker, model)),
        )
        .unwrap();
        assert!(manual.distortion.is_some() || manual.vignetting.is_some());
        for (make, model) in [
            ("SONY", "Unknown Camera"),
            ("NIKON CORPORATION", "NIKON Z 8"),
        ] {
            exif.insert("Make".into(), make.into());
            exif.insert("Model".into(), model.into());
            assert!(
                crate::adjustments::lens_correction::lens_identity_from_exif(&db, &exif).is_none()
            );
        }
        std::fs::remove_file(&path).unwrap();
        assert!(
            get_geometry_params_from_json(&path, &camera_auto())
                .sony_distortion
                .is_none()
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn sony_fixture(samples: [i16; SONY_KNOTS]) -> (PathBuf, String) {
        let dir =
            std::env::temp_dir().join(format!("rapidroom-camera-lens-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("source.ARW");
        std::fs::write(&path, raw(samples)).unwrap();
        // Simulate a cached EXIF entry that predates retention of the Sony tags.
        std::fs::write(
            crate::metadata::exif_processing::get_rrexif_path(&path),
            br#"{"Make":"SONY"}"#,
        )
        .unwrap();
        (dir, path.to_str().unwrap().to_owned())
    }

    fn camera_auto() -> Value {
        json!({"lensCorrectionMode":"auto","cameraLensCorrectionVersion":1})
    }

    #[test]
    fn a_table_read_once_is_served_without_the_sidecar() {
        let (dir, path) = sony_fixture([1024; SONY_KNOTS]);
        let first = get_geometry_params_from_json(&path, &camera_auto());
        assert_eq!(first.sony_distortion, Some([1024; SONY_KNOTS]));
        // Only the raw stays: a repeat lookup must not need the cached EXIF or any sidecar.
        std::fs::remove_file(crate::metadata::exif_processing::get_rrexif_path(
            Path::new(&path),
        ))
        .unwrap();
        let again = get_geometry_params_from_json(&path, &camera_auto());
        assert_eq!(again.sony_distortion, Some([1024; SONY_KNOTS]));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn source_tables_replace_old_metadata_cache_and_bind_real_geometry_cache_payloads() {
        let (dir, path) = sony_fixture([1024; SONY_KNOTS]);
        let image = DynamicImage::default();
        let mut adjustments = camera_auto();
        adjustments["lensDistortionParams"]["camera_data"]["distortion"] =
            json!(vec![768; SONY_KNOTS]);
        let key = |adjustments| {
            crate::render::source::RenderSource::edited(&image, 0, &path, adjustments).key()
        };
        let first = get_geometry_params_from_json(&path, &adjustments);
        assert_eq!(first.sony_distortion, Some([1024; SONY_KNOTS]));
        let first_key = key(&adjustments);
        let mut replacement = raw([512; SONY_KNOTS]);
        replacement.push(0); // Also invalidate coarse filesystem timestamps.
        std::fs::write(&path, replacement).unwrap();
        let second = get_geometry_params_from_json(&path, &adjustments);
        assert_eq!(second.sony_distortion, Some([512; SONY_KNOTS]));
        assert_ne!(first_key, key(&adjustments));
        assert!(
            get_geometry_params_from_json("", &adjustments)
                .sony_distortion
                .is_none()
        );
        for (setting, value) in [
            ("lensCorrectionMode", json!("manual")),
            ("cameraLensCorrectionVersion", json!(0)),
        ] {
            let mut other = adjustments.clone();
            other[setting] = value;
            assert!(
                get_geometry_params_from_json(&path, &other)
                    .sony_distortion
                    .is_none()
            );
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn darktable_md_v1_autoscale_keeps_the_output_radius_for_table_lookup() {
        let image = DynamicImage::ImageRgb32F(ImageBuffer::from_fn(16, 12, |x, y| {
            Rgb([x as f32 / 16.0, y as f32 / 12.0, 0.0])
        }));
        let (dir, path) = sony_fixture(std::array::from_fn(|i| i as i16 * 128));
        let adjustments = camera_auto();
        let corrected = apply_geometry_warp(&image, &path, &adjustments).to_rgb32f();
        // Independent md-v1 reference at (12,6): r=0.4, sample=704,
        // outer-half autoscale=1+1856/16384, source x=8+4*267/285.
        let point = corrected.get_pixel(12, 6);
        assert!((f64::from(point[0]) - 0.734_210_526_315_789_5).abs() < 1e-6);
        assert!((point[1] - 0.5).abs() < 1e-6);
        let source_point = crate::render::geometry::inverse_transform_point(
            12.0,
            6.0,
            16.0,
            12.0,
            &path,
            &adjustments,
        );
        assert!((source_point.0 - 11.747_368_421_052_63).abs() < 1e-6);
        assert!((source_point.1 - 6.0).abs() < 1e-6);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn md_v1_uniform_scale_normalizes_both_signs_and_preserves_border_pixels() {
        let image = DynamicImage::ImageRgb32F(ImageBuffer::from_fn(16, 12, |x, y| {
            Rgb([x as f32 / 16.0, y as f32 / 12.0, 0.25])
        }));
        for value in [-1024, 1024] {
            let (dir, path) = sony_fixture([value; SONY_KNOTS]);
            let corrected = apply_geometry_warp(&image, &path, &camera_auto()).to_rgb32f();
            assert!(
                corrected
                    .as_raw()
                    .iter()
                    .zip(image.to_rgb32f().as_raw())
                    .all(|(actual, expected)| (actual - expected).abs() < 1e-6)
            );
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn camera_vignette_only_uses_linear_source_gain_and_is_not_skipped() {
        // darktable md-v1's attenuation for 8192 is 1/2, so a linear 0.25
        // sample would be corrected to 0.5. The component is still unvalidated.
        let (dir, path) = sony_fixture([0; SONY_KNOTS]);
        let mut bytes = raw([0; SONY_KNOTS]);
        bytes[22..24].copy_from_slice(&0x7032_u16.to_le_bytes());
        bytes[26..30].copy_from_slice(&17_u32.to_le_bytes());
        bytes.truncate(72);
        bytes.extend(16_i16.to_le_bytes());
        for _ in 0..SONY_KNOTS {
            bytes.extend(8192_i16.to_le_bytes());
        }
        std::fs::write(&path, bytes).unwrap();
        let exif = HashMap::from([("Make".into(), "SONY".into())]);
        let table = source_data(Path::new(&path), &exif)
            .unwrap()
            .vignetting
            .unwrap();
        assert_eq!(
            0.25 / SonyCameraData::vignette_attenuation(&table, 0.75, 1.0),
            0.5
        );
        assert!(is_geometry_identity(&get_geometry_params_from_json(
            &path,
            &camera_auto()
        )));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn lensfun_vignette_only_still_runs_the_actual_warp() {
        let image = DynamicImage::ImageRgb32F(ImageBuffer::from_pixel(17, 13, Rgb([0.25; 3])));
        let db: crate::adjustments::lens_correction::LensDatabase = quick_xml::de::from_str(
            r#"<lensdatabase>
            <lens><maker>Fixture</maker><model>Vignette</model><cropfactor>1</cropfactor>
            <calibration><vignetting model="pa" focal="35" aperture="2" distance="10"
                k1="-0.25" k2="0" k3="0"/></calibration></lens>
            </lensdatabase>"#,
        )
        .unwrap();
        let lens = crate::adjustments::lens_correction::profile_from_exif(
            &db,
            &HashMap::from([
                ("FocalLength".into(), "35".into()),
                ("FNumber".into(), "2".into()),
                ("SubjectDistance".into(), "10".into()),
            ]),
            Some(("Fixture".into(), "Vignette".into())),
        )
        .unwrap();
        assert!(lens.distortion.is_none() && lens.tca.is_none());
        let params = crate::render::geometry::GeometryParams {
            lens: Some(lens),
            ..Default::default()
        };
        assert!(!is_geometry_identity(&params));
        let corrected = crate::render::geometry::warp_image_geometry(&image, params).to_rgb32f();
        assert!((corrected.get_pixel(0, 0)[0] - 1.0 / 3.0).abs() < 1e-6);
    }
}
