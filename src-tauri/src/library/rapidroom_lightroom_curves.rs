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

fn curve_points_json(points: &[(f64, f64)]) -> Value {
    Value::Array(
        points
            .iter()
            .map(|(x, y)| json!({ "x": x, "y": y }))
            .collect(),
    )
}

fn outer_luma_points(curves_map: &Map<String, Value>) -> Option<Vec<(f64, f64)>> {
    curves_map
        .get("luma")
        .and_then(Value::as_array)
        .map(|points| crate::library::preset_converter::curve_points_as_f64(points))
}

/// Write the imported curve state. A parametric curve with no look and an
/// identity point curve keeps `buildParametricCurvePoints`' control points.
/// Look, parametric, and point are sampled together only for this import.
pub(crate) fn apply_imported_curves(
    adjustments: &mut Map<String, Value>,
    attrs: &HashMap<String, String>,
    look_curves: &[(f64, Vec<(f64, f64)>)],
    curves_map: &mut Map<String, Value>,
    photo_sidecar: bool,
) {
    let point_curves = (!curves_map.is_empty()).then(|| Value::Object(curves_map.clone()));
    let parametric_curve = LightroomParametricCurve::from_attrs(attrs);
    let parametric_points = parametric_curve
        .filter(|curve| !curve.is_identity())
        .map(LightroomParametricCurve::points);
    if !look_curves.is_empty() {
        adjustments.insert(
            "nestedLookCurves".to_string(),
            Value::Array(
                look_curves
                    .iter()
                    .map(|(amount, points)| {
                        json!({
                            "amount": amount,
                            "points": points
                                .iter()
                                .map(|(x, y)| json!({"x": x, "y": y}))
                                .collect::<Vec<_>>(),
                        })
                    })
                    .collect(),
            ),
        );
    }
    let outer = outer_luma_points(curves_map);
    let outer_identity = outer
        .as_ref()
        .is_none_or(|points| points.iter().all(|(x, y)| x == y));
    if let Some(points) = parametric_points.as_ref()
        && look_curves.is_empty()
        && outer_identity
    {
        curves_map.insert("luma".to_string(), curve_points_json(points));
    } else if !look_curves.is_empty() || parametric_points.is_some() {
        curves_map.insert(
            "luma".to_string(),
            Value::Array(
                crate::library::preset_converter::compose_luma_curve_with_looks(
                    look_curves,
                    parametric_points.as_deref(),
                    outer.as_deref(),
                ),
            ),
        );
    }
    if let Some(parametric_curve) = parametric_curve {
        adjustments.insert(
            "parametricCurve".to_string(),
            parametric_curve.ui_state(attrs, photo_sidecar),
        );
        adjustments.insert("curveMode".to_string(), json!("parametric"));
    }
    if parametric_curve.is_some() || !look_curves.is_empty() {
        adjustments.insert("importedLightroomCurves".to_string(), json!(true));
        adjustments.insert(
            "pointCurves".to_string(),
            point_curves.unwrap_or_else(|| Value::Object(Map::new())),
        );
    }
}

/// Same parse as `preset_converter::get_attr_as_f64`. Kept here so the upstream
/// file does not have to export that private helper.
fn attr_f64(attrs: &HashMap<String, String>, key: &str) -> Option<f64> {
    attrs
        .get(key)
        .and_then(|value| value.trim_start_matches('+').parse::<f64>().ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::preset_converter::{
        MAX_RAPIDRAW_CURVE_POINTS, convert_xmp_sidecar_to_preset, convert_xmp_to_preset,
        curve_points_as_f64, evaluate_rapidraw_curve, lightroom_settings_not_transferred,
        parse_xmp_attributes,
    };
    use serde_json::json;

    #[test]
    fn bakes_parametric_curve_before_point_curve_and_preserves_edit_state() {
        let xmp = r#"<rdf:Description
                crs:ProcessVersion="15.4"
                crs:HasSettings="True"
                crs:ParametricShadows="-50"
                crs:ParametricHighlights="0"
                crs:ParametricShadowSplit="20"
                crs:CurveRefineSaturation="50">
              <crs:ToneCurvePV2012>
                <rdf:Seq>
                  <rdf:li>0, 8</rdf:li>
                  <rdf:li>128, 140</rdf:li>
                  <rdf:li>255, 255</rdf:li>
                </rdf:Seq>
              </crs:ToneCurvePV2012>
              <crs:ToneCurvePV2012Red>
                <rdf:Seq>
                  <rdf:li>0, 0</rdf:li>
                  <rdf:li>128, 132</rdf:li>
                  <rdf:li>255, 255</rdf:li>
                </rdf:Seq>
              </crs:ToneCurvePV2012Red>
            </rdf:Description>"#;
        let preset = convert_xmp_sidecar_to_preset(xmp).unwrap();

        let parametric = &preset.adjustments["parametricCurve"];
        assert_eq!(preset.adjustments["curveMode"], json!("parametric"));
        assert_eq!(preset.adjustments["importedLightroomCurves"], json!(true));
        assert_eq!(parametric["luma"]["shadows"], json!(-50.0));
        assert_eq!(parametric["luma"]["highlights"], json!(0.0));
        assert_eq!(parametric["luma"]["split1"], json!(20.0));
        assert_eq!(parametric["luma"]["split2"], json!(50.0));
        assert_eq!(parametric["luma"]["split3"], json!(75.0));

        let point_luma = &preset.adjustments["pointCurves"]["luma"];
        assert_eq!(
            point_luma,
            &json!([
                { "x": 0, "y": 8 },
                { "x": 128, "y": 140 },
                { "x": 255, "y": 255 }
            ])
        );
        assert_eq!(
            preset.adjustments["curves"]["red"],
            preset.adjustments["pointCurves"]["red"]
        );

        let combined_luma = preset.adjustments["curves"]["luma"].as_array().unwrap();
        assert_eq!(combined_luma.len(), MAX_RAPIDRAW_CURVE_POINTS);
        let parametric_points = LightroomParametricCurve::from_attrs(
            &parse_xmp_attributes(
                r#"<rdf:Description crs:ParametricShadows="-50" crs:ParametricShadowSplit="20" />"#,
            )
            .unwrap(),
        )
        .unwrap()
        .points();
        let original_luma = curve_points_as_f64(point_luma.as_array().unwrap());
        let middle = combined_luma
            .iter()
            .find(|point| point["x"] == json!(136))
            .unwrap();
        let expected = evaluate_rapidraw_curve(
            &original_luma,
            evaluate_rapidraw_curve(&parametric_points, 136.0),
        )
        .round() as u64;
        assert_eq!(middle["y"], json!(expected));
        assert_ne!(preset.adjustments["curves"]["luma"], *point_luma);
        assert!(
            lightroom_settings_not_transferred(xmp, &preset)
                .contains(&"unsupportedDevelopSettings")
        );
    }

    #[test]
    fn keeps_parametric_fields_sparse_when_importing_a_preset() {
        let preset =
            convert_xmp_to_preset(r#"<rdf:Description crs:ParametricShadows="-20" />"#).unwrap();

        assert_eq!(
            preset.adjustments["parametricCurve"]["luma"]["shadows"],
            json!(-20.0)
        );
        assert!(
            preset.adjustments["parametricCurve"]["luma"]
                .get("darks")
                .is_none()
        );
        assert!(
            preset.adjustments["parametricCurve"]["luma"]
                .get("split1")
                .is_none()
        );
        assert!(preset.adjustments["parametricCurve"].get("red").is_none());
        assert_eq!(preset.adjustments["curveMode"], json!("parametric"));
        assert_eq!(preset.adjustments["importedLightroomCurves"], json!(true));
    }

    #[test]
    fn stores_parametric_control_points_when_the_point_curve_is_identity() {
        let shadows = r#"<rdf:Description crs:ParametricShadows="-50" />"#;
        let with_identity = r#"<rdf:Description crs:ParametricShadows="-50">
              <crs:ToneCurvePV2012>
                <rdf:Seq>
                  <rdf:li>0, 0</rdf:li>
                  <rdf:li>255, 255</rdf:li>
                </rdf:Seq>
              </crs:ToneCurvePV2012>
            </rdf:Description>"#;
        for xmp in [shadows, with_identity] {
            let preset = convert_xmp_sidecar_to_preset(xmp).unwrap();
            let curve =
                LightroomParametricCurve::from_attrs(&parse_xmp_attributes(xmp).unwrap()).unwrap();
            let luma = &preset.adjustments["curves"]["luma"];
            assert_eq!(luma, &curve_points_json(&curve.points()));
            assert_eq!(luma.as_array().unwrap().len(), 7);
            assert_ne!(luma.as_array().unwrap().len(), MAX_RAPIDRAW_CURVE_POINTS);
            assert_eq!(preset.adjustments["importedLightroomCurves"], json!(true));
        }
        let preset = convert_xmp_sidecar_to_preset(with_identity).unwrap();
        assert_eq!(
            preset.adjustments["pointCurves"]["luma"],
            json!([{ "x": 0, "y": 0 }, { "x": 255, "y": 255 }])
        );
    }
}
