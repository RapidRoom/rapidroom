//! Deghost strength and ghost overlay of an HDR merge. The
//! session keeps the small aligned sources, so a change never reads the raws again.
use super::*;
use image::RgbImage;

const OVERLAY_COLOR: [f32; 3] = [255.0, 40.0, 40.0];
const OVERLAY_OPACITY: f32 = 0.6;

/// How readily a photo is left out where it differs from the reference photo.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Deghost {
    Off,
    Low,
    /// Upstream's automatic result.
    Medium,
    /// The default: no torn edges and no soft fur where something moved.
    #[default]
    High,
}

/// `threshold` is the brightness difference (natural log) that counts as
/// movement, `spread` how far a found area grows in preview pixels. With
/// `follow` the photo is first bent to follow small movements, which keeps more
/// photos in the merge but can leave torn edges on large ones.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GhostTuning {
    pub threshold: f32,
    pub spread: usize,
    pub follow: bool,
}

impl Deghost {
    pub fn tuning(self) -> Option<GhostTuning> {
        let (threshold, spread, follow) = match self {
            Deghost::Off => return None,
            Deghost::Low => (0.5, 3, true),
            Deghost::Medium => (0.25, 4, true),
            Deghost::High => (0.12, 8, false),
        };
        Some(GhostTuning {
            threshold,
            spread,
            follow,
        })
    }
}

/// What the masks are computed from.
pub(super) struct Retune {
    sources: Vec<Source>,
    /// The exposures before the merge refined them.
    exposures: Vec<f64>,
    tuning: Option<GhostTuning>,
    /// The local movement of each photo towards the reference photo. It is the
    /// slow part and the same for every strength.
    flows: Vec<Option<Arc<FlowField>>>,
}

impl Retune {
    pub fn new(frames: &[Frame], sources: Vec<Source>) -> Self {
        Retune {
            sources,
            exposures: frames.iter().map(|f| f.exposure).collect(),
            tuning: Deghost::default().tuning(),
            flows: Vec::new(),
        }
    }

    pub fn merge(
        &mut self,
        frames: &mut [Frame],
        reference: usize,
        width: usize,
    ) -> (Merge, Raster) {
        merge_radiance(
            frames,
            &self.sources,
            reference,
            width,
            self.tuning,
            &mut self.flows,
        )
    }

    /// Takes the frames back to how they were after the alignment.
    fn reset(&self, frames: &mut [Frame], width: usize) {
        frames
            .par_iter_mut()
            .zip(&self.sources)
            .zip(&self.exposures)
            .for_each(|((frame, source), &exposure)| {
                let scale = width as f64 / source.preview.width as f64;
                (frame.preview, frame.valid) = align(
                    source.preview.clone(),
                    &scaled(&frame.transform, scale),
                    None,
                    Interpolation::Bilinear,
                );
                frame.exposure = exposure;
                frame.flow = None;
            });
    }
}

fn tinted(display: &RgbImage, areas: &Raster) -> RgbImage {
    let mut shown = display.clone();
    for (pixel, area) in shown.pixels_mut().zip(&areas.data) {
        let t = OVERLAY_OPACITY * area;
        for (value, color) in pixel.0.iter_mut().zip(OVERLAY_COLOR) {
            *value = (*value as f32 + t * (color - *value as f32)).round() as u8;
        }
    }
    shown
}

impl HdrSession {
    /// Merges the preview again if the deghosting changed.
    pub(super) fn retune(&mut self, deghost: Deghost) {
        let tuning = deghost.tuning();
        if !self.can_deghost() || tuning == self.retune.tuning {
            return;
        }
        self.retune.tuning = tuning;
        self.retune.reset(&mut self.frames, self.width);
        (self.merge, self.merged_preview) =
            self.retune
                .merge(&mut self.frames, self.reference, self.width);
    }

    /// Photos that aren't raws are blended without ghost masks.
    pub(super) fn can_deghost(&self) -> bool {
        matches!(self.merge, Merge::Radiance { .. })
    }

    /// How much is left out of the merge at each preview pixel, over all photos.
    pub(super) fn ghost_areas(&self) -> Option<Raster> {
        let Merge::Radiance { masks, .. } = &self.merge else {
            return None;
        };
        masks.iter().flatten().cloned().reduce(|mut areas, mask| {
            for (a, m) in areas.data.iter_mut().zip(&mask.data) {
                *a = a.max(*m);
            }
            areas
        })
    }

    pub(super) fn ghost_overlay(
        &self,
        display: &RgbImage,
        rect: &Rect,
    ) -> Result<Option<String>, String> {
        let Some(areas) = self.ghost_areas() else {
            return Ok(None);
        };
        encode_jpeg_base64(&tinted(display, &crop(&areas, rect))).map(Some)
    }
}

#[cfg(test)]
#[path = "rapidroom_hdr_deghost_tests.rs"]
mod tests;
