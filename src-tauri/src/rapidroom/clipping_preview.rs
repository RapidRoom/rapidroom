//! Display-only Alt-drag clipping preview (issue #800), inspired by Lightroom Classic and
//! RAWmakase v0.12 (`pch/rawmakase@0170c9c99395265da27c0d0ca5f93db7d367b9aa`, MIT).
//!
//! Applied strictly in `display.wgsl` when presenting the existing preview texture, so edits,
//! history, sidecars, thumbnails, exports, and analytics stay untouched.

pub const HIGHLIGHT_CLIP_THRESHOLD: f32 = 0.998;
pub const SHADOW_CLIP_THRESHOLD: f32 = 0.002;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ClippingPreviewMode {
    #[default]
    Off,
    Highlights,
    Shadows,
}

/// Encodes `[mode, highlight_threshold, shadow_threshold, 0.0]` for `DisplayTransform::clipping`.
pub fn clipping_uniform(mode: ClippingPreviewMode, peak: f32) -> [f32; 4] {
    let encoded_mode = match mode {
        ClippingPreviewMode::Off => return [0.0; 4],
        ClippingPreviewMode::Highlights => 1.0,
        ClippingPreviewMode::Shadows => 2.0,
    };
    [
        encoded_mode,
        HIGHLIGHT_CLIP_THRESHOLD * peak.max(1.0),
        SHADOW_CLIP_THRESHOLD,
        0.0,
    ]
}

/// "Visualize Spots" shares the slot as mode 3 with its limit in the last value; clipping wins.
pub fn with_spots_view(clipping: [f32; 4], limit: Option<f32>) -> [f32; 4] {
    match limit {
        Some(limit) if clipping[0] == 0.0 && limit > 0.0 => [3.0, 0.0, 0.0, limit],
        _ => clipping,
    }
}

/// Pure CPU mirror of the per-channel threshold in `display.wgsl`.
#[cfg(test)]
pub fn threshold_rgb(rgb: [f32; 3], mode: ClippingPreviewMode, peak: f32) -> [f32; 3] {
    let uniform = clipping_uniform(mode, peak);
    match mode {
        ClippingPreviewMode::Off => rgb,
        ClippingPreviewMode::Highlights => rgb.map(|c| if c >= uniform[1] { 1.0 } else { 0.0 }),
        ClippingPreviewMode::Shadows => rgb.map(|c| if c > uniform[2] { 1.0 } else { 0.0 }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::gpu::display::DisplayTransform;

    #[test]
    fn uniform_encodes_modes_and_hdr_peak() {
        assert_eq!(clipping_uniform(ClippingPreviewMode::Off, 1.0), [0.0; 4]);
        assert_eq!(
            clipping_uniform(ClippingPreviewMode::Highlights, 1.0),
            [1.0, HIGHLIGHT_CLIP_THRESHOLD, SHADOW_CLIP_THRESHOLD, 0.0]
        );
        assert_eq!(
            clipping_uniform(ClippingPreviewMode::Shadows, 1.0),
            [2.0, HIGHLIGHT_CLIP_THRESHOLD, SHADOW_CLIP_THRESHOLD, 0.0]
        );
        assert_eq!(
            clipping_uniform(ClippingPreviewMode::Highlights, 2.0),
            [
                1.0,
                HIGHLIGHT_CLIP_THRESHOLD * 2.0,
                SHADOW_CLIP_THRESHOLD,
                0.0
            ]
        );
    }

    #[test]
    fn threshold_marks_each_channel_independently() {
        let mid = [0.5, 0.5, 0.5];
        let red_hi_blue_lo = [1.0, 0.5, 0.0];
        let all_hi = [1.0, 1.0, 1.0];
        let all_lo = [0.0, 0.0, 0.0];
        let inside_bounds = [0.997, 0.003, 0.5];

        assert_eq!(
            threshold_rgb(mid, ClippingPreviewMode::Highlights, 1.0),
            [0.0, 0.0, 0.0]
        );
        assert_eq!(
            threshold_rgb(red_hi_blue_lo, ClippingPreviewMode::Highlights, 1.0),
            [1.0, 0.0, 0.0]
        );
        assert_eq!(
            threshold_rgb(all_hi, ClippingPreviewMode::Highlights, 1.0),
            [1.0, 1.0, 1.0]
        );
        assert_eq!(
            threshold_rgb(all_lo, ClippingPreviewMode::Highlights, 1.0),
            [0.0, 0.0, 0.0]
        );
        assert_eq!(
            threshold_rgb(inside_bounds, ClippingPreviewMode::Highlights, 1.0),
            [0.0, 0.0, 0.0]
        );

        assert_eq!(
            threshold_rgb(mid, ClippingPreviewMode::Shadows, 1.0),
            [1.0, 1.0, 1.0]
        );
        assert_eq!(
            threshold_rgb(red_hi_blue_lo, ClippingPreviewMode::Shadows, 1.0),
            [1.0, 1.0, 0.0]
        );
        assert_eq!(
            threshold_rgb(all_hi, ClippingPreviewMode::Shadows, 1.0),
            [1.0, 1.0, 1.0]
        );
        assert_eq!(
            threshold_rgb(all_lo, ClippingPreviewMode::Shadows, 1.0),
            [0.0, 0.0, 0.0]
        );
        assert_eq!(
            threshold_rgb(inside_bounds, ClippingPreviewMode::Shadows, 1.0),
            [1.0, 1.0, 1.0]
        );
    }

    #[test]
    fn spots_view_never_replaces_the_clipping_view() {
        let off = clipping_uniform(ClippingPreviewMode::Off, 1.0);
        let shadows = clipping_uniform(ClippingPreviewMode::Shadows, 1.0);
        assert_eq!(with_spots_view(off, None), off);
        assert_eq!(with_spots_view(off, Some(0.02)), [3.0, 0.0, 0.0, 0.02]);
        assert_eq!(with_spots_view(shadows, Some(0.02)), shadows);
    }

    #[test]
    fn display_transform_clipping_slot_aligns_with_shader_uniform() {
        assert_eq!(std::mem::size_of::<DisplayTransform>(), 320);
        assert_eq!(std::mem::offset_of!(DisplayTransform, clipping), 304);
    }
}
