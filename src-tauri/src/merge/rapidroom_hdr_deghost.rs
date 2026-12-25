//! Deghost strength, reference photo and ghost overlay of an HDR merge. The
//! session keeps the small aligned sources, so a change never reads the raws again.
use super::*;
use image::RgbImage;
use serde::Serialize;

const OVERLAY_COLOR: [f32; 3] = [255.0, 40.0, 40.0];
const OVERLAY_OPACITY: f32 = 0.6;

/// How readily a photo is left out where it differs from the reference photo.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Deghost {
    Off,
    Low,
    /// Upstream's automatic result.
    #[default]
    Medium,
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

/// A photo that can be the reference, darkest first, with its exposure relative
/// to the automatic reference.
#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct BracketPhoto {
    pub path: String,
    pub ev: f64,
}

/// What the masks are computed from.
pub(super) struct Retune {
    sources: Vec<Source>,
    /// EXIF exposure and position of every photo, relative to `automatic`.
    poses: Vec<(f64, Matrix3<f64>)>,
    automatic: usize,
    tuning: Option<GhostTuning>,
    /// The local movement of each photo towards the current reference photo. It
    /// is the slow part and the same for every strength.
    flows: Vec<Option<Arc<FlowField>>>,
}

impl Retune {
    pub fn new(frames: &[Frame], sources: Vec<Source>, automatic: usize) -> Self {
        Retune {
            sources,
            poses: frames.iter().map(|f| (f.exposure, f.transform)).collect(),
            automatic,
            tuning: Deghost::default().tuning(),
            flows: Vec::new(),
        }
    }

    /// The brightness always follows the automatic reference, so another
    /// reference photo changes the moving parts and the framing only.
    pub fn merge(
        &mut self,
        frames: &mut [Frame],
        reference: usize,
        width: usize,
        tuning: Option<GhostTuning>,
    ) -> (Merge, Raster) {
        merge_radiance(
            frames,
            &self.sources,
            reference,
            self.automatic,
            width,
            tuning,
            &mut self.flows,
        )
    }

    /// The frames as they were after the alignment, seen from `reference`.
    fn aligned(&self, frames: &[Frame], reference: usize, width: usize) -> Option<Vec<Frame>> {
        let back = self.poses[reference].1.try_inverse()?;
        Some(
            frames
                .par_iter()
                .zip(&self.sources)
                .zip(&self.poses)
                .enumerate()
                .map(|(index, ((frame, source), &(exposure, transform)))| {
                    let transform = if index == reference {
                        Matrix3::identity()
                    } else {
                        transform * back
                    };
                    let scale = width as f64 / source.preview.width as f64;
                    let (preview, valid) = align(
                        source.preview.clone(),
                        &scaled(&transform, scale),
                        None,
                        Interpolation::Bilinear,
                    );
                    Frame {
                        path: frame.path.clone(),
                        exposure,
                        transform,
                        flow: None,
                        preview,
                        valid,
                    }
                })
                .collect(),
        )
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
    /// Merges the preview again if the deghosting or the reference photo changed.
    pub(super) fn retune(&mut self, settings: &HdrSettings) {
        let reference = settings
            .reference
            .as_ref()
            .and_then(|path| self.frames.iter().position(|f| f.path == *path))
            .unwrap_or(self.retune.automatic);
        self.retune_with(reference, settings.deghost.tuning());
    }

    pub(super) fn retune_with(&mut self, reference: usize, tuning: Option<GhostTuning>) {
        if matches!(self.merge, Merge::Fusion)
            || (reference == self.reference && tuning == self.retune.tuning)
        {
            return;
        }
        let Some(mut frames) = self.retune.aligned(&self.frames, reference, self.width) else {
            return;
        };
        if reference != self.reference {
            self.retune.flows.clear();
        }
        let (merge, merged_preview) = self
            .retune
            .merge(&mut frames, reference, self.width, tuning);
        self.frames = frames;
        self.reference = reference;
        self.merge = merge;
        self.merged_preview = merged_preview;
        self.retune.tuning = tuning;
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

    /// Empty when the photos aren't raws: those are blended without ghost masks.
    pub(super) fn bracket(&self) -> Vec<BracketPhoto> {
        if matches!(self.merge, Merge::Fusion) {
            return Vec::new();
        }
        self.frames
            .iter()
            .zip(&self.retune.poses)
            .map(|(frame, (exposure, _))| BracketPhoto {
                path: frame.path.clone(),
                ev: (exposure.log2() * 10.0).round() / 10.0,
            })
            .collect()
    }
}

#[cfg(test)]
#[path = "rapidroom_hdr_deghost_tests.rs"]
mod tests;
