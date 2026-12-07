//! Affected-area preview. Adapted from tybiboune/RapidRAW@77872db12e.
//! The value rides on one render request. It is not stored in the adjustments.

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum InfluenceKind {
    /// Colour Mixer slider: index = band * 3 + slider (0 hue, 1 saturation, 2 luminance).
    Hsl,
    /// 0 highlights, 1 shadows, 2 whites, 3 blacks.
    Tone,
    /// Colour Grading zone: 0 shadows, 1 midtones, 2 highlights.
    Grading,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
pub struct Influence {
    pub kind: InfluenceKind,
    pub index: u32,
}

impl Influence {
    /// Shader `(kind, index)`, or `None` when the index is not one of that control's.
    pub fn uniform(self) -> Option<(u32, u32)> {
        let (kind, count) = match self.kind {
            InfluenceKind::Hsl => (1, 24),
            InfluenceKind::Tone => (2, 4),
            InfluenceKind::Grading => (3, 3),
        };
        (self.index < count).then_some((kind, self.index))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uniform_accepts_only_the_controls_sliders() {
        let slot = |kind, index| Influence { kind, index }.uniform();
        assert_eq!(slot(InfluenceKind::Hsl, 0), Some((1, 0)));
        assert_eq!(slot(InfluenceKind::Hsl, 23), Some((1, 23)));
        assert_eq!(slot(InfluenceKind::Hsl, 24), None);
        assert_eq!(slot(InfluenceKind::Tone, 3), Some((2, 3)));
        assert_eq!(slot(InfluenceKind::Tone, 4), None);
        assert_eq!(slot(InfluenceKind::Grading, 2), Some((3, 2)));
        assert_eq!(slot(InfluenceKind::Grading, 3), None);
    }
}
