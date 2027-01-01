//! A denoiser that works on the developed picture (BM3D) gives back linear working colours. Saved
//! as a linear DNG in the camera's own colours, its copy is developed like the raw it came from,
//! so Exposure, Highlights and the camera look work as on the original (#1186).
use super::*;
use crate::ai::okeinla_denoise::linear_raw;
use crate::ai::tree_denoise::{Area, write_dng_with};
use crate::decode::baseline_exposure;
use glam::Mat3;

/// What a linear copy of a raw needs from it, read before the picture is decoded.
pub(crate) struct LinearCopy {
    raw: RawImage,
    metadata: RawMetadata,
    note: Option<Vec<u8>>,
    orientation: Orientation,
    to_camera: Mat3,
    compression: [Option<GamutCompression>; 3],
    crop: Rect,
}

impl LinearCopy {
    /// `None` for a raw whose colours can't be taken back to the camera: black and white, four
    /// colours, merged photos, and raws the camera has already white-balanced.
    pub(crate) fn of(source: &[u8]) -> Option<Self> {
        let raw_source = RawSource::new_from_slice(source);
        let decoder = rawler::get_decoder(&raw_source).ok()?;
        let params = RawDecodeParams::default();
        let mut raw = decoder.raw_image(&raw_source, &params, true).ok()?;
        let balance =
            crate::decode::multi_exposure::neutralize_wb_if_multiexposure(raw.wb_coeffs, source);
        if !matches!(raw.cpp, 1 | 3) || balance[0].is_nan() || balance[..3] == [1.0; 3] {
            return None;
        }
        let camera = CameraToWorking::new(&raw)?;
        let to_working = Mat3::from_cols_array_2d(&camera.matrix.map(|r| [r[0], r[1], r[2]]));
        if camera.matrix.iter().any(|row| row[3] != 0.0)
            || to_working.determinant().abs() < 1e-6
            || to_working.abs_diff_eq(Mat3::IDENTITY, 0.01)
        {
            return None;
        }
        // The decoder keeps the full recommended frame.
        if let Some(default_area) = raw.default_crop_area {
            raw.crop_area = Some(default_area);
        }
        Some(Self {
            crop: developed_crop(&raw)?,
            metadata: decoder.raw_metadata(&raw_source, &params).ok()?,
            note: baseline_exposure::note_for_copy(read_as_shot(source)?.exposure),
            orientation: metadata_orientation(decoder.as_ref(), &raw_source).ok()?,
            to_camera: to_working.transpose().inverse(),
            compression: camera.compression,
            raw,
        })
    }

    /// `denoised` was made from `decoded`, the developed raw. BM3D stops at white; what the raw
    /// holds above it is put back.
    pub(crate) fn write(
        mut self,
        mut denoised: Rgb32FImage,
        decoded: &Rgb32FImage,
    ) -> Result<Vec<u8>> {
        denoised
            .par_iter_mut()
            .zip(decoded.par_iter())
            .for_each(|(value, before)| *value += (before - 1.0).max(0.0));
        let back = match self.orientation {
            Orientation::Rotate90 => Orientation::Rotate270,
            Orientation::Rotate270 => Orientation::Rotate90,
            other => other,
        };
        let sensor = apply_orientation(DynamicImage::ImageRgb32F(denoised), back).into_rgb32f();
        let crop = self.crop;
        if (sensor.width() as usize, sensor.height() as usize) != (crop.d.w, crop.d.h) {
            return Err(anyhow!("The denoised picture does not fit its raw"));
        }
        // The whole active area, so that the lens corrections of a DNG keep their centre.
        let stage = self
            .raw
            .active_area
            .filter(|area| area.intersect(&crop) == Some(crop))
            .unwrap_or(Rect::new(Point::zero(), self.raw.dim()));
        let (left, top) = (crop.p.x - stage.p.x, crop.p.y - stage.p.y);
        let mut camera = vec![0.0f32; stage.d.w * stage.d.h * 3];
        camera
            .par_chunks_exact_mut(stage.d.w * 3)
            .skip(top)
            .zip(sensor.as_raw().par_chunks_exact(crop.d.w * 3))
            .for_each(|(row, pixels)| {
                let row = row[left * 3..].as_chunks_mut::<3>().0;
                for (out, rgb) in row.iter_mut().zip(pixels.as_chunks::<3>().0) {
                    let rgb = unfit_gamut(*rgb, &self.compression);
                    *out = (self.to_camera * Vec3::from(rgb)).to_array();
                }
            });
        self.raw.crop_area = Some(crop);
        let area = Area {
            x: stage.p.x,
            y: stage.p.y,
            w: stage.d.w,
            h: stage.d.h,
        };
        let linear = linear_raw(self.raw, area, camera)?;
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("linear.dng");
        // Half floats, like Okeinla's: an error under 0.05 %.
        let compression = rawler::dng::DngCompression::Deflate;
        write_dng_with(&path, &linear, &self.metadata, compression, self.note)?;
        Ok(std::fs::read(path)?)
    }
}

/// Undoes `fit_gamut`.
fn unfit_gamut(rgb: [f32; 3], compression: &[Option<GamutCompression>; 3]) -> [f32; 3] {
    let peak = rgb[0].max(rgb[1]).max(rgb[2]);
    if peak <= 0.0 {
        return rgb;
    }
    std::array::from_fn(|c| {
        let distance = (peak - rgb[c]) / peak;
        peak - compression[c].map_or(distance, |fit| fit.expand(distance)) * peak
    })
}
