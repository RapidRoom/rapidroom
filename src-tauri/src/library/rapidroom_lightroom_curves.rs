//! Lightroom CRS parametric tone curves.
//!
//! The region response is an approximation baked into RapidRoom's point curve.
//! Adobe response parity is not claimed. `CurveRefineSaturation` stays unsupported.

use serde_json::{Map, Value, json};
use std::collections::HashMap;

#[derive(Clone, Copy)]
pub(crate) struct LightroomParametricCurve {
    shadows: f64,
    darks: f64,
    lights: f64,
    highlights: f64,
    split1: f64,
    split2: f64,
    split3: f64,
}

impl LightroomParametricCurve {
    pub(crate) fn from_attrs(attrs: &HashMap<String, String>) -> Option<Self> {
        const PARAMETRIC_KEYS: [&str; 7] = [
            "ParametricShadows",
            "ParametricDarks",
            "ParametricLights",
            "ParametricHighlights",
            "ParametricShadowSplit",
            "ParametricMidtoneSplit",
            "ParametricHighlightSplit",
        ];
        if !PARAMETRIC_KEYS.iter().any(|key| attrs.contains_key(*key)) {
            return None;
        }

        let number = |key, default| {
            attr_f64(attrs, key)
                .filter(|value| value.is_finite())
                .unwrap_or(default)
        };
        let slider = |key| number(key, 0.0).clamp(-100.0, 100.0);
        let split = |key, default| number(key, default).clamp(0.0, 100.0);
        Some(Self {
            shadows: slider("ParametricShadows"),
            darks: slider("ParametricDarks"),
            lights: slider("ParametricLights"),
            highlights: slider("ParametricHighlights"),
            split1: split("ParametricShadowSplit", 25.0),
            split2: split("ParametricMidtoneSplit", 50.0),
            split3: split("ParametricHighlightSplit", 75.0),
        })
    }

    pub(crate) fn points(self) -> Vec<(f64, f64)> {
        let v_h = self.highlights / 100.0;
        let v_l = self.lights / 100.0;
        let v_d = self.darks / 100.0;
        let v_s = self.shadows / 100.0;
        let s1 = self.split1 / 100.0;
        let s2 = self.split2 / 100.0;
        let s3 = self.split3 / 100.0;
        let x_h = (s3 + 1.0) / 2.0;
        let x_s = s1 / 2.0;
        let response = |v: f64, x: f64| {
            let headroom = if v >= 0.0 { 1.0 - x } else { x };
            (v * 1.2).tanh() * 0.35 * headroom.sqrt()
        };
        let xs = [0.0, x_s, s1, s2, s3, x_h, 1.0];
        let ys = [
            0.0,
            x_s + response(v_s, x_s),
            s1 + (response(v_s, s1) + response(v_d, s1)) / 2.0,
            s2 + (response(v_d, s2) + response(v_l, s2)) / 2.0,
            s3 + (response(v_l, s3) + response(v_h, s3)) / 2.0,
            x_h + response(v_h, x_h),
            1.0,
        ];
        xs.into_iter()
            .zip(ys)
            .map(|(x, y)| (x * 255.0, y.clamp(0.0, 1.0) * 255.0))
            .collect()
    }

    pub(crate) fn is_identity(self) -> bool {
        self.shadows == 0.0 && self.darks == 0.0 && self.lights == 0.0 && self.highlights == 0.0
    }

    /// Photo sidecars store every channel. Presets stay sparse: only CRS keys
    /// that were present are written, and RGB channels are omitted.
    pub(crate) fn ui_state(self, attrs: &HashMap<String, String>, photo_sidecar: bool) -> Value {
        let mut luma = Map::new();
        for (xmp_key, key, value) in [
            ("ParametricShadows", "shadows", self.shadows),
            ("ParametricDarks", "darks", self.darks),
            ("ParametricLights", "lights", self.lights),
            ("ParametricHighlights", "highlights", self.highlights),
            ("ParametricShadowSplit", "split1", self.split1),
            ("ParametricMidtoneSplit", "split2", self.split2),
            ("ParametricHighlightSplit", "split3", self.split3),
        ] {
            if photo_sidecar || attrs.contains_key(xmp_key) {
                luma.insert(key.to_string(), json!(value));
            }
        }
        if photo_sidecar {
            let channel = json!({
                "shadows": 0,
                "darks": 0,
                "lights": 0,
                "highlights": 0,
                "blackLevel": 0,
                "whiteLevel": 0,
                "split1": self.split1,
                "split2": self.split2,
                "split3": self.split3,
            });
            json!({
                "luma": {
                    "shadows": self.shadows,
                    "darks": self.darks,
                    "lights": self.lights,
                    "highlights": self.highlights,
                    "blackLevel": 0,
                    "whiteLevel": 0,
                    "split1": self.split1,
                    "split2": self.split2,
                    "split3": self.split3,
                },
                "red": channel.clone(),
                "green": channel.clone(),
                "blue": channel,
            })
        } else {
            json!({ "luma": Value::Object(luma) })
        }
    }
}

fn attr_f64(attrs: &HashMap<String, String>, key: &str) -> Option<f64> {
    attrs
        .get(key)
        .and_then(|value| value.trim_start_matches('+').parse::<f64>().ok())
}
