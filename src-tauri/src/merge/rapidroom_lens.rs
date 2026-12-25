use crate::adjustments::rapidroom_lens::{SonyCameraData, SonyDistortion, SonyTable};
use crate::merge::raster::Rect;
use nalgebra::{Matrix3, Vector3};
use rawler::dng::opcodes::{WarpRectilinear, WarpRectilinearCoeffs};
use serde_json::json;

/// The lens centre in the merged picture. The DNG rule wants it inside.
fn optical_center(full: (usize, usize), crop: Rect) -> Option<(f64, f64)> {
    let x = (full.0 as f64 / 2.0 - crop.x as f64) / crop.width as f64;
    let y = (full.1 as f64 / 2.0 - crop.y as f64) / crop.height as f64;
    ((0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y)).then_some((x, y))
}

fn fit(table: SonyTable, full: (usize, usize), crop: Rect) -> Option<WarpRectilinear> {
    let (cx, cy) = optical_center(full, crop)?;
    let auto_crop = SonyDistortion::new(table, 1.0).auto_crop(0.0, 0.0, 0.0);
    let k0 = auto_crop.recip();
    let target =
        |radius: f64| k0 * (SonyCameraData::distortion_factor_and_slope(&table, radius).0 - 1.0);
    // The DNG rule is even powers of the radius. Weighted by the radius, so that the
    // fit is closest in pixels.
    let mut normal = Matrix3::zeros();
    let mut right = Vector3::zeros();
    for index in 0..=256 {
        let radius = index as f64 / 256.0;
        let r2 = radius * radius;
        let row = Vector3::new(r2, r2 * r2, r2 * r2 * r2) * radius;
        normal += row * row.transpose();
        right += row * (target(radius) * radius);
    }
    let k = normal.lu().solve(&right)?;
    let radius = (cx * crop.width as f64)
        .max((1.0 - cx) * crop.width as f64)
        .hypot((cy * crop.height as f64).max((1.0 - cy) * crop.height as f64));
    let scale = radius / (full.0 as f64).hypot(full.1 as f64) * 2.0;
    Some(WarpRectilinear {
        version: 0x0103_0000,
        flags: 0,
        coeffs: vec![WarpRectilinearCoeffs {
            k_r0: k0,
            k_r1: k.x * scale.powi(2),
            k_r2: k.y * scale.powi(4),
            k_r3: k.z * scale.powi(6),
            k_t0: 0.0,
            k_t1: 0.0,
        }],
        c_x: cx,
        c_y: cy,
    })
}

fn for_merge(
    source: &str,
    full: (usize, usize),
    crop: Rect,
    lensfun_distortion: bool,
) -> Option<WarpRectilinear> {
    if lensfun_distortion {
        return None;
    }
    let adjustments = json!({
        "lensCorrectionMode": "auto",
        "cameraLensCorrectionVersion": crate::adjustments::rapidroom_lens::LENS_POLICY_VERSION,
    });
    let table = crate::adjustments::rapidroom_lens::distortion_for_source(source, &adjustments)?;
    fit(table, full, crop)
}

pub fn for_source(source: &str, full: (usize, usize), crop: Rect) -> Option<WarpRectilinear> {
    let adjustments = json!({
        "lensCorrectionMode": "auto",
        "cameraLensCorrectionVersion": crate::adjustments::rapidroom_lens::LENS_POLICY_VERSION,
    });
    // The merged DNG has the same lens name, so Lensfun corrects it there too.
    let lensfun_distortion =
        crate::adjustments::lens_correction::lens_profile(source, &adjustments)
            .is_some_and(|profile| profile.distortion.is_some());
    for_merge(source, full, crop, lensfun_distortion)
}

#[cfg(test)]
#[path = "rapidroom_lens_tests.rs"]
mod tests;
