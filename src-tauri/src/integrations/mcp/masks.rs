use serde_json::{Map, Value, json};

use super::adjustments;

// The keys of `INITIAL_MASK_ADJUSTMENTS` (src/utils/adjustments.ts), plus the legacy
// sectionVisibility; gui_mask_containers_round_trip_through_the_mcp_validator keeps them equal.
pub(super) const LOCAL_ADJUSTMENTS: &[&str] = &[
    "aiDenoiseMix",
    "blacks",
    "brightness",
    "clarity",
    "colorGrading",
    "colorNoiseReduction",
    "contrast",
    "curves",
    "pointCurves",
    "parametricCurve",
    "curveMode",
    "dehaze",
    "exposure",
    "flareAmount",
    "glowAmount",
    "halationAmount",
    "highlights",
    "hsl",
    "pointColor",
    "hue",
    "lumaNoiseReduction",
    "motionBlurAmount",
    "motionBlurAngle",
    "motionBlurDepth",
    "motionBlurDepthEnabled",
    "motionBlurHighlights",
    "motionBlurLayer",
    "motionBlurType",
    "pixelateAmount",
    "saturation",
    "sectionVisibility",
    "activeTools",
    "shadows",
    "sharpness",
    "sharpnessThreshold",
    "strongColors",
    "structure",
    "temperature",
    "tint",
    "vibrance",
    "whites",
];
// Every `Mask` the GUI can add (src/types/masks.ts); a test keeps the two lists equal.
pub(super) const TYPES: &[&str] = &[
    "all",
    "radial",
    "linear",
    "rectangle",
    "pen",
    "polygon",
    "color",
    "luminance",
    "brush",
    "flow",
    "match-brush",
    "ai-subject",
    "ai-foreground",
    "ai-sky",
    "ai-depth",
    "ai-text",
    "ai-face",
    "quick-eraser",
    "clone",
    "heal",
    "liquify",
    "retouch",
];
// `FACE_PARTS` in src/components/panel/right/Masks.tsx and `FacePart::from_id`.
const FACE_PARTS: &[&str] = &[
    "faceSkin",
    "bodySkin",
    "eyebrows",
    "eyeWhites",
    "iris",
    "lips",
    "teeth",
    "nose",
    "hair",
];
const AI_BOX: [&str; 4] = ["startX", "startY", "endX", "endY"];
pub(super) const MAX_VIEW_POINTS: usize = 1000;

fn number(min: f64, max: f64, description: &str) -> Value {
    json!({"type":"number","minimum":min,"maximum":max,"description":description})
}
fn coordinate() -> Value {
    number(
        -1e9,
        1e9,
        "Original-image pixels before crop; may lie outside the image.",
    )
}
pub(super) fn identifier_schema() -> Value {
    json!({"type":"string","minLength":1,"maxLength":128,"pattern":"^[A-Za-z0-9_:.-]+$",
        "description":"Opaque ID: 1–128 ASCII letters, digits, underscore, colon, dot or hyphen."})
}
pub(super) fn validate_id(value: &str) -> Result<(), String> {
    if value.is_empty() || !crate::app::assistant_text::valid_opaque_id(value) {
        return Err(
            "Mask id must contain 1–128 ASCII letters, digits, underscore, colon, dot or hyphen"
                .into(),
        );
    }
    Ok(())
}
fn object(properties: Value, required: &[&str]) -> Value {
    json!({"type":"object","additionalProperties":false,"properties":properties,"required":required})
}

pub(super) fn local_schema(global_properties: &Map<String, Value>) -> Value {
    let mut properties: Map<_, _> = LOCAL_ADJUSTMENTS
        .iter()
        .filter_map(|key| Some((key.to_string(), global_properties.get(*key)?.clone())))
        .collect();
    properties.insert(
        "aiDenoiseMix".into(),
        number(
            -100.0,
            100.0,
            "Added to the photo's aiDenoiseAmount inside the mask; needs aiDenoiseEnabled.",
        ),
    );
    properties.insert(
        "sectionVisibility".into(),
        json!({"type":"object","additionalProperties":{"type":"boolean"}}),
    );
    // Only masks balanced for their own light have these two.
    properties.insert("whiteBalanceMode".into(), json!({
        "type":"string","enum":["relative","absolute"],
        "description":"RAW photos only. absolute: whiteBalance is the light inside this mask, whatever the photo's white balance; set temperature/tint to 0. relative (default): temperature/tint shift the photo's white balance."
    }));
    properties.insert(
        "whiteBalance".into(),
        global_properties["whiteBalance"].clone(),
    );
    properties["whiteBalance"]["description"] =
        json!("The light in Kelvin; used only when whiteBalanceMode is absolute.");
    let mut schema = object(Value::Object(properties), &[]);
    schema["description"] = json!(
        "Sparse local adjustments; omitted nested defaults are filled on load/create. Updates preserve omitted existing values. Parametric split1 < split2 < split3 after defaults 25/50/75 are filled."
    );
    schema
}

pub(super) fn crop_schema() -> Value {
    let mut schema = object(
        json!({
            "x":number(0.0,1e9,"Crop left in original-image pixels."),
            "y":number(0.0,1e9,"Crop top in original-image pixels."),
            "width":{"type":"number","exclusiveMinimum":0,"maximum":1e9},
            "height":{"type":"number","exclusiveMinimum":0,"maximum":1e9},
            "unit":{"type":"string","enum":["px","%"],"default":"px"}
        }),
        &["x", "y", "width", "height"],
    );
    schema["type"] = json!(["object", "null"]);
    schema["description"] = json!(
        "Original-image rectangle, or null to clear. unit is px or % (0–100 percentages of the oriented image); set aspectRatio separately to width divided by height (0.75 for 3:4)."
    );
    schema
}

fn stroke_schema(flow: bool) -> Value {
    let mut schema = object(
        json!({
            "tool":{"type":"string","enum":["brush","eraser"]},
            "brushSize":number(0.0,1e9,"Brush diameter in original-image pixels."),
            "feather":number(0.0,1.0,"0–1 feather, not percent; default 0.5."),
            "points":{"type":"array","items":object(json!({"x":coordinate(),"y":coordinate()}), &["x","y"])}
        }),
        &["tool", "brushSize", "points"],
    );
    if flow {
        schema["properties"]["flow"] = number(0.0, 100.0, "Flow percent; default 10.");
    }
    schema
}

fn extent(description: &str) -> Value {
    number(0.0, 1e9, description)
}
// Shape handles add the pointer's angle change to the stored rotation, so GUI values
// can lie outside ±180 after several turns.
fn shape_rotation() -> Value {
    number(-1e6, 1e6, "Degrees; equivalent modulo 360.")
}
fn geometry_field(key: &str) -> Value {
    match key {
        "radiusX" | "radiusY" => extent("Radius in original-image pixels."),
        "width" | "height" => extent("Size in original-image pixels."),
        _ => coordinate(),
    }
}

/// Both forms of a range mask: the current one, and `tolerance` around one
/// target, which masks saved before keep.
fn range_schema(kind: &str, p: &mut Map<String, Value>) {
    use crate::masks::rapidroom_range::{MAX_SAMPLES, VERSION};
    p.insert(
        "rangeVersion".into(),
        json!({"type":"integer","enum":[VERSION],"description":"Set by the app for the fields described here; masks without it keep targetX/targetY and tolerance."}),
    );
    if kind == "luminance" {
        for (key, text) in [
            (
                "minLuminance",
                "Darkest lightness fully selected, 0 black to 100 white.",
            ),
            ("maxLuminance", "Brightest lightness fully selected."),
            ("minFade", "Width of the fade below minLuminance."),
            ("maxFade", "Width of the fade above maxLuminance."),
        ] {
            p.insert(key.into(), number(0.0, 100.0, text));
        }
    } else {
        p.insert(
            "samples".into(),
            json!({"type":"array","minItems":1,"maxItems":MAX_SAMPLES,
                "items":object(json!({"x":coordinate(),"y":coordinate(),
                    "reference":reference_schema("The picked colour, 8-bit sRGB; omit to read the photo at x, y.")}), &["x","y"]),
                "description":"Points whose colours are selected."}),
        );
        p.insert(
            "refine".into(),
            number(
                0.0,
                100.0,
                "How far from the samples' colours the selection reaches; default 50.",
            ),
        );
    }
    for key in ["targetX", "targetY"] {
        p.insert(key.into(), geometry_field(key));
    }
    p.insert(
        "reference".into(),
        reference_schema("Earlier masks and older versions of the app: the picked colour."),
    );
    p.insert(
        "tolerance".into(),
        number(1.0, 100.0, "Earlier masks only; default 20. With rangeVersion, tolerance, grow and feather do nothing here."),
    );
}
fn reference_schema(description: &str) -> Value {
    json!({"type":["array","null"],"minItems":3,"maxItems":3,"items":{"type":"number","minimum":0,"maximum":255},"description":description})
}

fn parameters_schema(kind: &str) -> Value {
    let mut p = Map::new();
    let mut required = vec![];
    let geometry: &[&str] = match kind {
        "radial" => &["centerX", "centerY", "radiusX", "radiusY"],
        "linear" => &["startX", "startY", "endX", "endY"],
        "rectangle" => &["centerX", "centerY", "width", "height"],
        _ => &[],
    };
    for key in geometry {
        p.insert(key.to_string(), geometry_field(key));
        required.push(*key);
    }
    // Optional geometry: the subject box (all four or none, checked in validate_mask), and
    // the other shape's handles that the GUI keeps on radial and linear masks after the
    // first drag (`initialDrawParameters`). The renderer ignores the latter.
    let optional: &[&str] = match kind {
        "radial" | "ai-subject" | "quick-eraser" => &AI_BOX,
        "linear" => &["centerX", "centerY", "radiusX", "radiusY"],
        _ => &[],
    };
    for key in optional {
        p.insert(key.to_string(), geometry_field(key));
    }
    match kind {
        "radial" => {
            p.insert("rotation".into(), shape_rotation());
            p.insert(
                "feather".into(),
                number(0.0, 1.0, "0–1, not the 0–100 panel percentage."),
            );
            required.extend(["rotation", "feather"]);
        }
        "linear" => {
            p.insert(
                "range".into(),
                number(
                    0.0,
                    1e9,
                    "Feather half-width on each side of the line, in original pixels; default 50. At the line: 50%. Left-to-right affects above; top-to-bottom affects right. Reverse endpoints to swap sides.",
                ),
            );
        }
        "rectangle" => {
            p.insert("rotation".into(), shape_rotation());
            p.insert(
                "roundness".into(),
                number(0.0, 1.0, "Corner roundness 0–1, not percent."),
            );
            p.insert(
                "feather".into(),
                number(0.0, 1.0, "0–1, not percent; default 0.1."),
            );
        }
        "pen" => {
            let mut point = Map::new();
            for key in ["x", "y", "inX", "inY", "outX", "outY"] {
                point.insert(key.into(), coordinate());
            }
            point.insert("id".into(), json!({"type":"string","maxLength":128}));
            p.insert(
                "points".into(),
                json!({"type":"array","items":object(Value::Object(point), &["x","y"]),
                    "description":"Bezier anchors in original-image pixels; in/out are handle offsets from the anchor. New or changed outlines are limited to 10000 points."}),
            );
            p.insert("closed".into(), json!({"type":"boolean"}));
            p.insert(
                "feather".into(),
                number(0.0, 1.0, "0–1, not percent; default 0.02."),
            );
        }
        "polygon" => {
            p.insert(
                "points".into(),
                json!({"type":"array","items":object(json!({"x":coordinate(),"y":coordinate()}), &["x","y"]),
                    "description":"Corners in original-image pixels, in drawing order; the outline closes back to the first. Renders from 3 points; a self-crossing outline fills every loop (non-zero winding). New or changed outlines are limited to 10000 points."}),
            );
            let fraction = number(0.0, 1.0, "Fraction of the cropped view.");
            p.insert(
                "viewPoints".into(),
                json!({"type":"array","minItems":3,"maxItems":MAX_VIEW_POINTS,"items":object(json!({"x":fraction,"y":fraction}), &["x","y"]),
                    "description":"upsert_mask/upsert_masks only, instead of points: corners as 0–1 fractions of the cropped, corrected view (convert_coordinates' view space). Stored as points in original-image pixels."}),
            );
            p.insert(
                "feather".into(),
                number(0.0, 1.0, "0–1, not percent; default 0.02."),
            );
        }
        "color" | "luminance" => range_schema(kind, &mut p),
        "brush" | "flow" | "match-brush" | "clone" | "heal" | "liquify" | "retouch" => {
            p.insert(
                "lines".into(),
                json!({"type":"array","items":stroke_schema(kind=="flow")}),
            );
            if kind == "flow" {
                p.insert("flow".into(), number(0.0, 100.0, "Panel flow percent."));
                // Lightroom imports deposit dabs below one 8-bit step.
                p.insert(
                    "highPrecisionAccumulation".into(),
                    json!({"type":"boolean"}),
                );
            }
            if kind == "match-brush" {
                p.insert(
                    "tolerance".into(),
                    number(1.0, 100.0, "Panel tolerance; default 30."),
                );
            }
        }
        _ => {}
    }
    let capture = matches!(kind, "color" | "luminance" | "match-brush" | "quick-eraser")
        || kind.starts_with("ai-");
    if capture {
        p.insert(
            "rotation".into(),
            number(-180.0, 180.0, "Capture geometry rotation in degrees."),
        );
        for key in ["flipHorizontal", "flipVertical"] {
            p.insert(key.into(), json!({"type":"boolean"}));
        }
        p.insert(
            "orientationSteps".into(),
            json!({"type":"integer","minimum":0,"maximum":3}),
        );
    }
    if capture && kind != "match-brush" {
        // Quick Eraser starts at grow 150 (createSubMask).
        let grow_max = if kind == "quick-eraser" { 200.0 } else { 100.0 };
        p.insert(
            "grow".into(),
            number(-100.0, grow_max, "Panel grow amount."),
        );
        p.insert(
            "feather".into(),
            number(
                0.0,
                100.0,
                "Panel feather percent (radial, rectangle, pen, polygon and brush use 0–1 instead).",
            ),
        );
    }
    if kind.starts_with("ai-") || kind == "quick-eraser" {
        // AI capture transforms are optional in the renderer, including explicit null.
        for key in [
            "rotation",
            "flipHorizontal",
            "flipVertical",
            "orientationSteps",
        ] {
            let field = p.get_mut(key).expect("capture transform field");
            field["type"] = json!([field["type"], "null"]);
        }
        p.insert("maskDataBase64".into(),json!({"type":["string","null"],"description":"Existing generated mask PNG bytes in Base64. This edit does not run a model or make a cloud request."}));
        // Older sidecars spell it in snake case; the AI job journal reads both.
        p.insert("mask_data_base64".into(), json!({"type":["string","null"]}));
        p.insert(
            "sourceWarp".into(),
            json!({"type":"object","description":"Lens/transform geometry the stored result was generated under and the current one; written by the app."}),
        );
        p.insert(
            "aiSource".into(),
            json!({"type":"string","minLength":1,"maxLength":128,
                "description":"Fingerprint of the source file the stored result was generated from (hex); written by the app."}),
        );
    }
    if kind.starts_with("ai-") && kind != "ai-depth" {
        p.insert(
            "edgeFeather".into(),
            json!({"type":"boolean","description":"Set true with a new feather: it fades the edge, mostly inside the object so nothing glows around it, 0.7% of the photo's shorter side at 50 and 4.5% at 100, and keeps thin parts. Without it feather blurs the mask slightly, as older edits need."}),
        );
    }
    if matches!(kind, "ai-subject" | "quick-eraser") {
        for key in ["boxSpaceWidth", "boxSpaceHeight"] {
            p.insert(
                key.into(),
                json!({"type":"integer","minimum":0,"maximum":1_000_000_000u64}),
            );
        }
    }
    if kind == "ai-subject" {
        p.insert(
            "strokes".into(),
            json!({"type":"array","maxItems":64,"description":"Strokes that corrected the stored mask, in original-image pixels; written by the app. They are in the mask already; the next correction in the app takes them as hints.",
                "items":{"type":"object","properties":{"tool":{"type":"string","enum":["brush","eraser"]},"brushSize":{"type":"number","minimum":0},
                    "points":{"type":"array","items":{"type":"object","properties":{"x":{"type":"number"},"y":{"type":"number"}},"required":["x","y"],"additionalProperties":false}}},
                    "required":["tool","brushSize","points"],"additionalProperties":false}}),
        );
    }
    match kind {
        "ai-depth" => {
            for key in ["minDepth", "maxDepth", "minFade", "maxFade"] {
                p.insert(key.into(), number(0.0, 100.0, "Depth/fade percent."));
            }
            p.insert(
                "uniformRange".into(),
                json!({"type":"boolean","description":"Select the whole depth range evenly; new panel masks set it, older masks keep their look without it."}),
            );
            p.insert(
                "maskScale".into(),
                json!({"type":"number","exclusiveMinimum":0,"description":"Size of the stored depth map relative to the photo; written by the app. Leave it as read."}),
            );
        }
        "ai-text" => {
            p.insert(
                "prompt".into(),
                json!({"type":"string","description":"Text describing what to select. New or changed prompts are limited to 1024 characters; unchanged stored prompts are accepted."}),
            );
        }
        "ai-face" => {
            p.insert(
                "parts".into(),
                json!({"type":"array","maxItems":FACE_PARTS.len(),"items":{"type":"string","enum":FACE_PARTS}}),
            );
        }
        _ => {}
    }
    // The GUI retains this flag while drawing an unfinished local mask.
    p.insert("isInitialDraw".into(), json!({"type":"boolean"}));
    // Upstream stamps the geometry a component was drawn or generated under, so it follows later
    // rotation, flips and transforms.
    p.insert(
        "anchor".into(),
        json!({"type":"object","description":"Geometry the component was drawn under; written by the app. Leave it as read."}),
    );
    let mut schema = object(Value::Object(p), &required);
    if kind == "linear" {
        schema["description"] = json!(
            "Directed boundary through start→end, not a ramp between endpoints. Signed perpendicular distance d gives clamp(0.5 - d/(2*max(range,0.01)),0,1); zero-length line is empty."
        );
    }
    schema
}

// Tool schemas are independent JSON Schema documents. Share repeated component
// fields within each document; external refs cannot be assumed to resolve in a client.
pub(super) fn compact_components(full: &Value, definitions: &mut Value) -> Value {
    let variants = full["oneOf"].as_array().expect("static sub-mask variants");
    let mut common = variants[0].clone();
    common["properties"]["type"] = json!({"type":"string"});
    common["properties"]["parameters"] = json!({"type":"object"});
    definitions["subMaskCommon"] = common;
    let mut shared: std::collections::BTreeMap<String, (String, Value, usize)> =
        std::collections::BTreeMap::new();
    for variant in variants {
        for value in variant["properties"]["parameters"]["properties"]
            .as_object()
            .expect("static parameters")
            .values()
        {
            let key = value.to_string();
            if key.len() >= 80 {
                let n = shared.len();
                shared
                    .entry(key)
                    .or_insert_with(|| (format!("maskParameter{n}"), value.clone(), 0))
                    .2 += 1;
            }
        }
    }
    let compact = variants
        .iter()
        .map(|variant| {
            let mut parameters = variant["properties"]["parameters"].clone();
            for value in parameters["properties"]
                .as_object_mut()
                .expect("static parameters")
                .values_mut()
            {
                if let Some((name, schema, _)) = shared
                    .get(&value.to_string())
                    .filter(|(_, _, count)| *count > 1)
                {
                    definitions[name.as_str()] = schema.clone();
                    *value = json!({"$ref":format!("#/$defs/{name}")});
                }
            }
            json!({"properties":{"type":variant["properties"]["type"],"parameters":parameters}})
        })
        .collect::<Vec<_>>();
    json!({"allOf":[{"$ref":"#/$defs/subMaskCommon"},{"oneOf":compact}]})
}

fn sub_mask_schema(kind: &str) -> Value {
    object(
        json!({
            "id":identifier_schema(),"name":{"type":"string"},
            "type":{"type":"string","enum":[kind]},
            "visible":{"type":"boolean","default":true},
            "invert":{"type":"boolean","default":false},
            "opacity":number(0.0,100.0,"Opacity percent; default 100."),
            "mode":{"type":"string","enum":["additive","subtractive","intersect"],"default":"additive"},
            "parameters":parameters_schema(kind)
        }),
        &["id", "type", "parameters"],
    )
}

pub(super) fn mask_schema(local_adjustments: Value, partial: bool) -> Value {
    let variants: Vec<_> = TYPES.iter().map(|kind| sub_mask_schema(kind)).collect();
    let mut schema = object(
        json!({
            "id":identifier_schema(),"name":{"type":"string"},
            "visible":{"type":"boolean","default":true},
            "invert":{"type":"boolean","default":false},
            "opacity":number(0.0,100.0,"Container opacity percent; default 100."),
            "refineEdge":number(0.0,100.0,"Fits the combined mask's edge to the photo's edges (colour guided filter); 0, the default, is off."),
            "adjustments":local_adjustments,
            "subMasks":{"type":"array","items":{"oneOf":variants},"description":"Replaces this container's components, not sibling containers. Components compose in array order."}
        }),
        if partial {
            &["id"]
        } else {
            &["id", "subMasks"]
        },
    );
    schema["description"] = json!(
        "Mask container in original-image coordinates. Full masks arrays replace the entire array; upsert_mask edits one id and preserves siblings."
    );
    schema
}

// Validates this module's own acyclic schemas. No untrusted schemas/references are evaluated.
fn validate(
    value: &Value,
    schema: &Value,
    path: &str,
    baseline: Option<&Value>,
) -> Result<(), String> {
    let types: Vec<&str> = match &schema["type"] {
        Value::String(t) => vec![t.as_str()],
        Value::Array(ts) => ts.iter().filter_map(Value::as_str).collect(),
        _ => vec![],
    };
    if !types.is_empty()
        && !types.iter().any(|t| match *t {
            "object" => value.is_object(),
            "array" => value.is_array(),
            "string" => value.is_string(),
            "number" => value.is_number(),
            "integer" => value.as_i64().is_some() || value.as_u64().is_some(),
            "boolean" => value.is_boolean(),
            "null" => value.is_null(),
            _ => false,
        })
    {
        return Err(format!("{path} must have type {}", types.join(" or ")));
    }
    if let Some(choices) = schema["enum"].as_array()
        && !choices.contains(value)
    {
        return Err(format!("{path} must be one of {choices:?}"));
    }
    if let Some(number) = value.as_f64() {
        for (key, valid) in [
            (
                "minimum",
                schema["minimum"].as_f64().is_none_or(|min| number >= min),
            ),
            (
                "maximum",
                schema["maximum"].as_f64().is_none_or(|max| number <= max),
            ),
            (
                "exclusiveMinimum",
                schema["exclusiveMinimum"]
                    .as_f64()
                    .is_none_or(|min| number > min),
            ),
        ] {
            if !valid {
                return Err(format!("{path} violates {key}: {}", schema[key]));
            }
        }
    }
    if let Some(text) = value.as_str() {
        let len = text.chars().count() as u64;
        if schema["minLength"].as_u64().is_some_and(|min| len < min)
            || (schema["maxLength"].as_u64().is_some_and(|max| len > max)
                && baseline != Some(value))
        {
            return Err(format!("{path} has invalid string length"));
        }
    }
    if let Some(object) = value.as_object() {
        if let Some(required) = schema["required"].as_array() {
            for key in required.iter().filter_map(Value::as_str) {
                if !object.contains_key(key) {
                    return Err(format!("{path}.{key} is required"));
                }
            }
        }
        for (key, child) in object {
            if let Some(rule) = schema["properties"].get(key) {
                validate(
                    child,
                    rule,
                    &format!("{path}.{key}"),
                    baseline.and_then(|b| b.get(key)),
                )?;
            } else if schema["additionalProperties"].is_object() {
                validate(
                    child,
                    &schema["additionalProperties"],
                    &format!("{path}.{key}"),
                    baseline.and_then(|b| b.get(key)),
                )?;
            } else if schema["additionalProperties"] == false {
                return Err(format!("unsupported field {path}.{key}"));
            }
        }
    }
    if let Some(array) = value.as_array() {
        let len = array.len() as u64;
        if schema["minItems"].as_u64().is_some_and(|min| len < min)
            || (schema["maxItems"].as_u64().is_some_and(|max| len > max) && baseline != Some(value))
        {
            return Err(format!("{path} has invalid array length"));
        }
    }
    if let Some(array) = value.as_array()
        && let Some(items) = schema.get("items")
    {
        for (index, child) in array.iter().enumerate() {
            let path = format!("{path}[{index}]");
            if let Some(variants) = items["oneOf"].as_array() {
                let kind = child["type"]
                    .as_str()
                    .ok_or(format!("{path}.type is required"))?;
                let variant = variants
                    .iter()
                    .find(|v| v["properties"]["type"]["enum"][0] == kind)
                    .ok_or(format!("unsupported {path}.type: {kind}"))?;
                validate(child, variant, &path, baseline.and_then(|b| b.get(index)))?;
            } else {
                validate(child, items, &path, baseline.and_then(|b| b.get(index)))?;
            }
        }
    }
    Ok(())
}

pub(super) fn validate_crop(value: &Value) -> Result<(), String> {
    validate(value, &crop_schema(), "crop", None)
}
const MAX_NEW_POINTS: usize = 10_000;
const MAX_NEW_PROMPT: usize = 1024;

fn local_adjustments_schema() -> Value {
    let global = adjustments::adjustments_schema();
    local_schema(
        global["properties"]
            .as_object()
            .expect("static adjustment properties"),
    )
}
pub(super) fn validate_mask(value: &Value, partial: bool) -> Result<(), String> {
    validate_mask_with_baseline(value, partial, None)
}

pub(super) fn validate_mask_with_baseline(
    value: &Value,
    partial: bool,
    baseline: Option<&Value>,
) -> Result<(), String> {
    validate(
        value,
        &mask_schema(local_adjustments_schema(), partial),
        "mask",
        baseline,
    )?;
    validate_id(value["id"].as_str().expect("validated id"))?;
    if let Some(local) = value.get("adjustments") {
        // Reuse individual field bounds and curve ordering from global edits.
        let mut fields = local.clone();
        if let Some(fields) = fields.as_object_mut() {
            // Masks only; the schema has checked them.
            fields.remove("whiteBalanceMode");
            fields.remove("aiDenoiseMix");
        }
        adjustments::validate_adjustments(&fields)?;
        if !partial {
            for channel in ["luma", "red", "green", "blue"] {
                let settings = &local["parametricCurve"][channel];
                let splits = [("split1", 25.0), ("split2", 50.0), ("split3", 75.0)]
                    .map(|(key, default)| settings[key].as_f64().unwrap_or(default));
                if !(splits[0] < splits[1] && splits[1] < splits[2]) {
                    return Err(format!(
                        "mask.adjustments.parametricCurve.{channel} split1 < split2 < split3 is required after filling defaults 25/50/75"
                    ));
                }
            }
        }
    }
    if let Some(sub_masks) = value["subMasks"].as_array() {
        unique_ids(sub_masks, "sub-mask")?;
        for component in sub_masks {
            let params = &component["parameters"];
            // The schema names no limit, because what is already stored may be larger.
            let stored = baseline
                .and_then(|mask| mask["subMasks"].as_array())
                .and_then(|items| items.iter().find(|item| item["id"] == component["id"]))
                .map(|item| &item["parameters"]);
            let new = |key: &str| stored.is_none_or(|stored| stored[key] != params[key]);
            if params["points"]
                .as_array()
                .is_some_and(|points| points.len() > MAX_NEW_POINTS)
                && new("points")
            {
                return Err(format!(
                    "a new or changed outline supports at most {MAX_NEW_POINTS} points"
                ));
            }
            if params["prompt"]
                .as_str()
                .is_some_and(|prompt| prompt.chars().count() > MAX_NEW_PROMPT)
                && new("prompt")
            {
                return Err(format!(
                    "a new or changed prompt supports at most {MAX_NEW_PROMPT} characters"
                ));
            }
            let present = AI_BOX.iter().filter(|key| !params[**key].is_null()).count();
            if matches!(
                component["type"].as_str(),
                Some("ai-subject" | "quick-eraser")
            ) && present != 0
                && present != AI_BOX.len()
            {
                return Err("AI subject box needs all of startX, startY, endX and endY".into());
            }
            if params.get("viewPoints").is_some() {
                return Err(
                    "viewPoints is converted to points only by upsert_mask and upsert_masks".into(),
                );
            }
            if let Some(source) = params["aiSource"].as_str()
                && !source.bytes().all(|byte| byte.is_ascii_hexdigit())
            {
                return Err("aiSource must be hexadecimal".into());
            }
            if let Some(kind @ ("color" | "luminance")) = component["type"].as_str() {
                validate_range(kind, params)?;
            }
            if component["type"] == "ai-depth" {
                let params = &component["parameters"];
                if let (Some(min), Some(max)) =
                    (params["minDepth"].as_f64(), params["maxDepth"].as_f64())
                    && min > max
                {
                    return Err("ai-depth minDepth must not exceed maxDepth".into());
                }
            }
        }
    }
    Ok(())
}
fn validate_range(kind: &str, params: &Value) -> Result<(), String> {
    if crate::masks::rapidroom_range::is_v2(kind, params) {
        if kind == "luminance" {
            let value = |key: &str, default| params[key].as_f64().unwrap_or(default);
            if value("minLuminance", 0.0) > value("maxLuminance", 100.0) {
                return Err("luminance minLuminance must not exceed maxLuminance".into());
            }
        } else if params["samples"].is_null() && params["isInitialDraw"] != true {
            return Err("a color mask needs samples".into());
        }
    } else if params["targetX"].is_null() || params["targetY"].is_null() {
        return Err(match kind {
            "color" => "a color mask needs samples",
            _ => "a luminance mask needs minLuminance or maxLuminance",
        }
        .into());
    }
    Ok(())
}
fn unique_ids(values: &[Value], kind: &str) -> Result<(), String> {
    let mut seen = std::collections::HashSet::new();
    for value in values {
        let id = value["id"]
            .as_str()
            .ok_or(format!("{kind}.id must be a string"))?;
        validate_id(id)?;
        if !seen.insert(id) {
            return Err(format!("duplicate {kind} id: {id}"));
        }
    }
    Ok(())
}
#[cfg(test)]
pub(super) fn validate_masks(value: &Value) -> Result<(), String> {
    validate_masks_with_baseline(value, None)
}

pub(super) fn validate_masks_with_baseline(
    value: &Value,
    baseline: Option<&Value>,
) -> Result<(), String> {
    let masks = value.as_array().ok_or("masks must be an array")?;
    if masks.len() > 256
        && baseline
            .and_then(Value::as_array)
            .is_none_or(|baseline| masks.len() > baseline.len())
    {
        return Err("MCP edits support at most 256 masks".into());
    }
    unique_ids(masks, "mask")?;
    for mask in masks {
        let baseline = baseline
            .and_then(Value::as_array)
            .and_then(|items| items.iter().find(|item| item["id"] == mask["id"]));
        validate_mask_with_baseline(mask, false, baseline)?;
    }
    Ok(())
}

pub(super) fn change_masks(
    current: &Value,
    mask: Option<&Value>,
    remove: Option<&str>,
) -> Result<Value, String> {
    let mut values = current
        .as_array()
        .ok_or("current masks must be an array")?
        .clone();
    unique_ids(&values, "mask")?;
    if let Some(mask) = mask {
        let id = mask["id"].as_str().expect("validated id");
        let baseline = values.iter().find(|value| value["id"] == id);
        validate_mask_with_baseline(mask, true, baseline)?;
        if let Some(index) = values.iter().position(|value| value["id"] == id) {
            let mut merged = adjustments::merge_adjustments(values[index].clone(), mask.clone())?;
            crate::masks::rapidroom_range::complete(&mut merged);
            validate_mask_with_baseline(&merged, false, baseline)?;
            values[index] = merged;
        } else {
            validate_mask(mask, false)?;
            let mut mask = mask.clone();
            crate::masks::rapidroom_range::complete(&mut mask);
            values.push(mask);
        }
    } else if let Some(id) = remove {
        values.retain(|value| value["id"] != id);
    }
    if values.len() > 256
        && current
            .as_array()
            .is_none_or(|current| values.len() > current.len())
    {
        return Err("MCP edits support at most 256 masks".into());
    }
    Ok(Value::Array(values))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn radial(id: &str) -> Value {
        json!({"id":id,"subMasks":[{"id":"component","type":"radial","parameters":
            {"centerX":3250,"centerY":1550,"radiusX":1200,"radiusY":1500,"rotation":-20,"feather":0.8}}],
            "adjustments":{"exposure":0.5,"hsl":{"yellows":{"hue":25,"saturation":-20}}}})
    }
    #[test]
    fn every_typed_parameter_key_survives_exhausted_text_projection() {
        fn fields(schema: &Value) -> Value {
            if let Some(properties) = schema["properties"].as_object() {
                Value::Object(
                    properties
                        .iter()
                        .map(|(key, rule)| (key.clone(), fields(rule)))
                        .collect(),
                )
            } else if let Some(items) = schema.get("items") {
                json!([fields(items)])
            } else {
                json!(false)
            }
        }
        for kind in TYPES {
            let mut parameters = fields(&parameters_schema(kind));
            // Input only: converted to points before anything is stored or read back.
            parameters.as_object_mut().unwrap().remove("viewPoints");
            let mut payload = json!({"mask":{"subMasks":[{"parameters":parameters}]}});
            for i in 0..20 {
                payload[format!("a{i:02}")] = json!("z".repeat(256));
            }
            let projected = crate::app::assistant_text::project(&payload);
            assert_eq!(
                projected["mask"]["subMasks"][0]["parameters"], parameters,
                "{kind} structural fields must survive"
            );
        }
    }
    #[test]
    fn exhausted_projection_echo_keeps_typed_masks_valid_and_siblings_exact() {
        let masks: Vec<_> = (0..20)
            .map(|i| {
                let mut mask = radial(&format!("mask-{i}"));
                mask["name"] = json!("z".repeat(256));
                mask["subMasks"][0]["name"] = json!("x".repeat(256));
                mask["subMasks"][0]["parameters"]["isInitialDraw"] = json!(false);
                mask
            })
            .collect();
        let current = json!({"masks":masks});
        validate_masks(&current["masks"]).unwrap();
        let shown = crate::app::assistant_text::project(&current);
        assert_eq!(shown["masks"][19]["name"], "");
        assert_eq!(
            shown["masks"][19]["subMasks"][0]["parameters"],
            current["masks"][19]["subMasks"][0]["parameters"]
        );
        let mut receipts = crate::app::assistant_text::NameEchoes::default();
        receipts.remember("photo", "revision", &current, &shown);
        let mut args = json!({"mask":shown["masks"][19]});
        receipts.input(&mut args, &current, "photo", "revision");
        let updated = change_masks(&current["masks"], Some(&args["mask"]), None).unwrap();
        assert_eq!(updated, current["masks"]);
    }
    #[test]
    fn typed_fields_round_trip_into_the_renderer() {
        for kind in TYPES {
            let mut parameters = json!({});
            let schema = parameters_schema(kind);
            for key in schema["required"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(Value::as_str)
            {
                parameters[key] = json!(if key == "feather" { 0.8 } else { 100.0 });
            }
            // Range masks take either of two forms, so the schema requires neither.
            match *kind {
                "color" => parameters["samples"] = json!([{"x":20,"y":20}]),
                "luminance" => parameters["maxLuminance"] = json!(40),
                _ => {}
            }
            let value = json!({"id":"container","name":"Typed","visible":true,"invert":false,"opacity":100,
                "adjustments":{"exposure":0.5},"subMasks":[{"id":"component","type":kind,"visible":true,
                    "invert":false,"opacity":100,"mode":"intersect","parameters":parameters}]});
            validate_mask(&value, false).unwrap();
            let parsed: crate::masks::generation::MaskDefinition =
                serde_json::from_value(value).unwrap();
            let encoded = serde_json::to_value(parsed).unwrap();
            assert_eq!(encoded["subMasks"][0]["type"], *kind);
            assert_eq!(encoded["subMasks"][0]["mode"], "intersect");
        }
    }
    #[test]
    fn every_documented_parameter_is_accepted_by_the_renderer() {
        use base64::Engine;
        let png = image::GrayImage::from_pixel(8, 8, image::Luma([128u8]));
        let mut bytes = std::io::Cursor::new(Vec::new());
        png.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        let bitmap = base64::engine::general_purpose::STANDARD.encode(bytes.into_inner());
        let warped = crate::masks::source::MaskSource::full(std::sync::Arc::new(
            image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
                64,
                64,
                image::Rgb([128, 128, 128]),
            )),
        ));
        for kind in TYPES {
            let rules = parameters_schema(kind);
            let mut parameters = json!({});
            for (key, rule) in rules["properties"].as_object().unwrap() {
                // Input only, converted by the upsert tools; validate_mask refuses it.
                if key == "viewPoints" {
                    continue;
                }
                parameters[key] = match key.as_str() {
                    "points" if *kind == "polygon" => {
                        json!([{"x":10,"y":10},{"x":40,"y":20},{"x":20,"y":40}])
                    }
                    "lines" => {
                        json!([{"tool":"brush","brushSize":20,"feather":0.5,"points":[{"x":20,"y":20}]}])
                    }
                    "strokes" => {
                        json!([{"tool":"eraser","brushSize":20,"points":[{"x":20,"y":20}]}])
                    }
                    "maskDataBase64" | "mask_data_base64" => json!(bitmap),
                    "aiSource" => json!("0123456789abcdef0123456789abcdef"),
                    "anchor" | "sourceWarp" => json!({}),
                    "prompt" => json!("red car"),
                    "parts" => json!(["faceSkin", "lips"]),
                    "points" => json!([
                        {"id":"a","x":10,"y":10,"inX":-2,"inY":0,"outX":2,"outY":0},
                        {"id":"b","x":40,"y":20,"inX":0,"inY":-2,"outX":0,"outY":2},
                        {"id":"c","x":20,"y":40,"inX":2,"inY":0,"outX":-2,"outY":0}
                    ]),
                    "roundness" => json!(0.5),
                    "orientationSteps" => json!(0),
                    "rotation" => json!(0),
                    "radiusX" | "radiusY" | "range" => json!(20),
                    "minDepth" | "minFade" | "maxFade" => json!(0),
                    "maxDepth" | "maxLuminance" => json!(100),
                    "rangeVersion" => json!(2),
                    "reference" => json!([128, 128, 128]),
                    "samples" => json!([{"x":20,"y":20,"reference":[128, 128, 128]}]),
                    "feather" => json!(0.5),
                    _ if rule["type"] == "boolean" || key.starts_with("flip") => json!(false),
                    _ => json!(20),
                };
                if *kind == "flow" && key == "lines" {
                    parameters[key][0]["flow"] = json!(25);
                }
            }
            let definition = json!({"id":"container","name":"Typed","visible":true,"invert":false,"opacity":75,
                "adjustments":{"exposure":0.5},"subMasks":[{"id":"component","name":"Component","type":kind,
                    "visible":true,"invert":false,"opacity":80,"mode":"additive","parameters":parameters}]});
            validate_mask(&definition, false).unwrap();
            let parsed: crate::masks::generation::MaskDefinition =
                serde_json::from_value(definition).unwrap();
            let rendered = crate::masks::generation::generate_mask_bitmap(
                &parsed,
                64,
                64,
                1.0,
                (0.0, 0.0),
                crate::masks::generation::MaskContent {
                    image: Some(&warped),
                    ..Default::default()
                },
            );
            assert!(
                rendered.is_some(),
                "{kind} parameters were not parsed by the renderer"
            );
        }
        let nullable = json!({"id":"sky","subMasks":[{"id":"sky-component","type":"ai-sky","parameters":
            {"maskDataBase64":null,"rotation":null,"flipHorizontal":null,"flipVertical":null,"orientationSteps":null}}]});
        validate_mask(&nullable, false).unwrap();
        let duplicate = json!({"id":"a","subMasks":[{"id":"x","type":"all","parameters":{}},{"id":"x","type":"all","parameters":{}}]});
        assert!(validate_mask(&duplicate, false).is_err());
        // A subject mask added in the GUI has no box until it is drawn; a partial box is invalid.
        validate_mask(
            &json!({"id":"a","subMasks":[{"id":"x","type":"ai-subject","parameters":{}}]}),
            false,
        )
        .unwrap();
        assert!(
            validate_mask(
                &json!({"id":"a","subMasks":[{"id":"x","type":"ai-subject","parameters":{"startX":1,"startY":1}}]}),
                false
            )
            .is_err()
        );
        assert!(
            validate_mask(
                &json!({"id":"a","subMasks":[{"id":"x","type":"ai-sky","parameters":{"aiSource":"../x"}}]}),
                false
            )
            .is_err()
        );
        assert!(validate_mask(&json!({"id":"a","subMasks":[{"id":"x","type":"ai-depth","parameters":{"minDepth":80,"maxDepth":20}}]}), false).is_err());
    }

    #[test]
    fn range_masks_are_made_in_the_new_form_and_old_ones_stay_as_they_are() {
        let mask = |kind: &str, parameters: Value| json!({"id":"range","subMasks":[{"id":"r","type":kind,"parameters":parameters}]});
        let make = |kind, parameters| {
            let made = change_masks(&json!([]), Some(&mask(kind, parameters)), None)?;
            Ok::<Value, String>(made[0]["subMasks"][0]["parameters"].clone())
        };
        let color = make(
            "color",
            json!({"samples":[{"x":10,"y":20,"reference":[80,120,200]},{"x":30,"y":40}],"refine":40}),
        )
        .unwrap();
        assert_eq!(color["rangeVersion"], 2);
        // What 2.9 reads.
        assert_eq!(color["reference"], json!([80, 120, 200]));
        assert_eq!([&color["targetX"], &color["targetY"]], [10.0, 20.0]);
        assert_eq!(color["tolerance"], 19.0);
        let light = make("luminance", json!({"minLuminance":60,"minFade":10})).unwrap();
        assert_eq!(light["rangeVersion"], 2);
        assert!(light["reference"].is_array());

        // A mask added in the panel and not clicked yet, sent back with values: they are its pick.
        for (kind, key, value) in [
            ("luminance", "minLuminance", json!(60)),
            ("color", "samples", json!([{"x":10,"y":20}])),
        ] {
            let mut fresh =
                json!({"rangeVersion":2,"isInitialDraw":true,"targetX":-10000,"targetY":-10000});
            assert_eq!(make(kind, fresh.clone()).unwrap()["isInitialDraw"], true);
            fresh[key] = value;
            let made = make(kind, fresh).unwrap();
            assert!(made.get("isInitialDraw").is_none(), "{made}");
            assert!(crate::masks::rapidroom_range::parse(kind, &made).is_some());
        }

        let old = json!({"targetX":10,"targetY":20,"tolerance":30,"feather":35});
        for kind in ["color", "luminance"] {
            assert_eq!(make(kind, old.clone()).unwrap(), old);
            assert!(make(kind, json!({"tolerance":30})).is_err());
        }
        let six = vec![json!({"x":1,"y":1}); 6];
        assert!(make("color", json!({"samples":six})).is_err());
        assert!(make("color", json!({"samples":[]})).is_err());
        assert!(make("luminance", json!({"minLuminance":60,"maxLuminance":40})).is_err());
    }

    #[test]
    fn bad_units_shapes_and_ranges_are_rejected() {
        let mut value = radial("local");
        value["subMasks"][0]["parameters"]["feather"] = json!(80);
        assert!(validate_mask(&value, false).is_err());
        value = radial("local");
        value["opacity"] = json!(-1);
        assert!(validate_mask(&value, false).is_err());
        value = radial("local");
        value["adjustments"]["crop"] = json!(null);
        assert!(validate_mask(&value, false).is_err());
        value = radial("local");
        value["subMasks"][0]["mode"] = json!("divide");
        assert!(validate_mask(&value, false).is_err());
        value = radial("local");
        value["adjustments"]["curves"] = json!({"luma":[]});
        assert!(validate_mask(&value, false).is_err());
        value["adjustments"]["curves"] = json!({"luma":[{"x":100,"y":0},{"x":50,"y":255}]});
        assert!(validate_mask(&value, false).is_err());
        value = radial("local");
        value["adjustments"]["parametricCurve"] =
            json!({"luma":{"split1":80,"split2":20,"split3":60}});
        assert!(validate_mask(&value, false).is_err());
        assert!(validate_crop(&json!({"x":10,"y":20,"width":30,"height":60,"unit":"%"})).is_ok());
        assert!(validate_crop(&json!({"x":0,"y":0,"width":0,"height":10})).is_err());
        assert!(
            validate_crop(&json!({"x":0,"y":0,"width":3000,"height":4000,"unit":"px"})).is_ok()
        );
    }
    #[test]
    fn identifiers_match_the_output_opaque_policy_and_mask_limit() {
        let id = "a".repeat(128);
        let value = json!({"id":id,"subMasks":[]});
        validate_mask(&value, false).unwrap();
        assert_eq!(
            crate::app::assistant_text::project(&value)["id"],
            value["id"]
        );
        for id in [
            "a".repeat(129),
            "é".into(),
            "bad id".into(),
            "bad\0id".into(),
            "".into(),
        ] {
            assert!(validate_mask(&json!({"id":id,"subMasks":[]}), false).is_err());
            assert!(validate_id(&id).is_err());
        }
        let values: Vec<_> = (0..256)
            .map(|i| json!({"id":format!("mask-{i}"),"subMasks":[]}))
            .collect();
        let values = json!(values);
        assert!(change_masks(&values, Some(&json!({"id":"new","subMasks":[]})), None).is_err());
        assert!(change_masks(&values, None, Some("mask-0")).is_ok());
    }

    #[test]
    fn parametric_order_uses_new_defaults_or_merged_existing_values() {
        let invalid = json!({"id":"new","subMasks":[],"adjustments":{"parametricCurve":{"luma":{"split1":90}}}});
        assert!(change_masks(&json!([]), Some(&invalid), None).is_err());
        let existing = json!([{"id":"local","subMasks":[],"adjustments":{"parametricCurve":{"luma":{"split1":10,"split2":80,"split3":90}}}}]);
        let patch = json!({"id":"local","adjustments":{"parametricCurve":{"luma":{"split1":55}}}});
        let changed = change_masks(&existing, Some(&patch), None).unwrap();
        assert_eq!(
            changed[0]["adjustments"]["parametricCurve"]["luma"],
            json!({"split1":55,"split2":80,"split3":90})
        );
        assert!(
            change_masks(
                &existing,
                Some(
                    &json!({"id":"local","adjustments":{"parametricCurve":{"luma":{"split2":95}}}})
                ),
                None
            )
            .is_err()
        );
        let valid = json!({"id":"new","subMasks":[],"adjustments":{"parametricCurve":{"luma":{"split1":10}}}});
        assert!(change_masks(&json!([]), Some(&valid), None).is_ok());
    }

    #[test]
    fn single_id_updates_preserve_siblings_nested_edits_and_array_replacement() {
        let first = radial("first");
        let values = json!([first.clone(), radial("second")]);
        let updated = change_masks(
            &values,
            Some(
                &json!({"id":"second","adjustments":{"hsl":{"yellows":{"hue":-10}}},"subMasks":[]}),
            ),
            None,
        )
        .unwrap();
        assert_eq!(updated[0], first);
        assert_eq!(
            updated[1]["adjustments"]["hsl"]["yellows"],
            json!({"hue":-10,"saturation":-20})
        );
        assert_eq!(updated[1]["subMasks"], json!([]));
        let removed = change_masks(&updated, None, Some("second")).unwrap();
        assert_eq!(removed, json!([first]));
        assert_eq!(
            change_masks(&removed, None, Some("missing")).unwrap(),
            removed
        );
        assert!(
            change_masks(
                &values,
                Some(&json!({"id":"new","adjustments":{"exposure":1}})),
                None
            )
            .is_err()
        );
        assert!(
            change_masks(
                &json!([radial("same"), radial("same")]),
                Some(&radial("same")),
                None
            )
            .is_err()
        );
    }

    // Lists in the frontend that the schema must cover, read from the source files.
    fn quoted_values(source: &str, start: &str, end: &str) -> Vec<String> {
        let body = &source[source.find(start).expect("list start")..];
        let body = &body[..body.find(end).expect("list end")];
        body.split('\'')
            .skip(1)
            .step_by(2)
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn mask_types_and_face_parts_match_the_gui_and_renderer() {
        let mut gui = quoted_values(
            include_str!("../../../../src/types/masks.ts"),
            "export enum Mask {",
            "}",
        );
        let mut types: Vec<_> = TYPES.iter().map(|kind| kind.to_string()).collect();
        gui.sort();
        types.sort();
        assert_eq!(types, gui, "TYPES must list every GUI Mask");
        let parts = quoted_values(
            include_str!("../../../../src/components/panel/right/Masks.tsx"),
            "export const FACE_PARTS = [",
            "]",
        );
        assert_eq!(parts, FACE_PARTS);
        for part in FACE_PARTS {
            assert!(
                crate::masks::face::FacePart::from_id(part).is_some(),
                "{part}"
            );
        }
    }

    // Every sub-mask the Masks panel creates (gui_sub_masks.json, generated by
    // src/utils/maskSchemaFixture.test.ts), with the fields the app's AI commands add, must
    // pass the MCP validator so an MCP edit can carry the user's existing masks.
    #[test]
    fn gui_sub_masks_round_trip_through_the_mcp_validator() {
        use crate::ai::processing::*;
        let source = Some("0123456789abcdef0123456789abcdef".to_string());
        let png = Some("iVBORw0KGgo=".to_string());
        let (rotation, flip_horizontal, flip_vertical, orientation_steps) =
            (Some(1.5), Some(true), Some(false), Some(1));
        // Struct literals without `..Default::default()`: a new result field fails to compile
        // here until this test (and the schema) cover it.
        let results = [
            (
                "ai-subject",
                serde_json::to_value(AiSubjectMaskParameters {
                    start_x: 900.0,
                    start_y: 700.0,
                    end_x: 2400.0,
                    end_y: 3100.0,
                    mask_data_base64: png.clone(),
                    rotation,
                    flip_horizontal,
                    flip_vertical,
                    orientation_steps,
                    box_space_width: Some(4000),
                    box_space_height: Some(6000),
                    ai_source: source.clone(),
                }),
            ),
            (
                "ai-foreground",
                serde_json::to_value(AiForegroundMaskParameters {
                    mask_data_base64: png.clone(),
                    rotation,
                    flip_horizontal,
                    flip_vertical,
                    orientation_steps,
                    ai_source: source.clone(),
                }),
            ),
            (
                "ai-sky",
                serde_json::to_value(AiSkyMaskParameters {
                    mask_data_base64: png.clone(),
                    rotation,
                    flip_horizontal,
                    flip_vertical,
                    orientation_steps,
                    ai_source: source.clone(),
                }),
            ),
            (
                "ai-text",
                serde_json::to_value(AiTextMaskParameters {
                    prompt: "red car".into(),
                    mask_data_base64: png.clone(),
                    rotation,
                    flip_horizontal,
                    flip_vertical,
                    orientation_steps,
                    ai_source: source.clone(),
                }),
            ),
            (
                "ai-face",
                serde_json::to_value(AiFaceMaskParameters {
                    parts: FACE_PARTS.iter().map(|part| part.to_string()).collect(),
                    mask_data_base64: png.clone(),
                    rotation,
                    flip_horizontal,
                    flip_vertical,
                    orientation_steps,
                    ai_source: source.clone(),
                }),
            ),
            (
                "ai-depth",
                serde_json::to_value(AiDepthMaskParameters {
                    min_depth: 20.0,
                    max_depth: 80.0,
                    min_fade: 15.0,
                    max_fade: 15.0,
                    feather: 10.0,
                    mask_data_base64: png.clone(),
                    mask_scale: Some(0.5),
                    rotation,
                    flip_horizontal,
                    flip_vertical,
                    orientation_steps,
                    ai_source: source.clone(),
                }),
            ),
        ]
        .map(|(kind, value)| (kind, value.unwrap()));

        let fixture: Vec<Value> = serde_json::from_str(include_str!("gui_sub_masks.json")).unwrap();
        let mut seen = std::collections::BTreeSet::new();
        let mut checked = 0;
        for gui in fixture {
            let kind = gui["type"].as_str().unwrap().to_string();
            seen.insert(kind.clone());
            let mut variants = vec![gui.clone()];
            if let Some((_, result)) = results.iter().find(|(k, _)| *k == kind) {
                // The GUI spreads the command result over the existing parameters.
                let mut generated = gui.clone();
                for (key, value) in result.as_object().unwrap() {
                    generated["parameters"][key] = value.clone();
                }
                variants.push(generated);
            }
            for sub_mask in variants {
                let id = sub_mask["id"].as_str().unwrap().to_string();
                if matches!(kind.as_str(), "color" | "luminance") {
                    // The panel fills in what 2.9 reads by the same rules as the app.
                    let mut completed = json!({"subMasks":[sub_mask.clone()]});
                    crate::masks::rapidroom_range::complete(&mut completed);
                    let completed = completed["subMasks"][0]["parameters"].as_object().unwrap();
                    let shown = sub_mask["parameters"].as_object().unwrap();
                    assert!(completed.keys().eq(shown.keys()), "{id}");
                    for key in ["targetX", "targetY", "tolerance", "feather"] {
                        assert_eq!(completed[key].as_f64(), shown[key].as_f64(), "{id} {key}");
                    }
                    let grey = |of: &Map<String, Value>| {
                        serde_json::from_value::<[f64; 3]>(of.get("reference")?.clone()).ok()
                    };
                    assert_eq!(grey(completed), grey(shown), "{id}");
                }
                let container = json!({"id":"container","name":"Mask 1","visible":true,"invert":false,
                    "opacity":100,"adjustments":{"exposure":0.5},"subMasks":[sub_mask]});
                super::adjustments::validate_adjustments(&json!({"masks":[container.clone()]}))
                    .unwrap_or_else(|error| panic!("{id}: {error}"));
                serde_json::from_value::<crate::masks::generation::MaskDefinition>(
                    container.clone(),
                )
                .unwrap_or_else(|error| panic!("{id}: renderer rejects {error}"));
                // Reads show these masks to the model; with the text budget spent, every
                // parameter except the free-text prompt must come back unchanged.
                let mut payload = json!({"masks":[container.clone()]});
                for i in 0..20 {
                    payload[format!("a{i:02}")] = json!("z".repeat(256));
                }
                let shown = crate::app::assistant_text::project(&payload);
                let mut expected = container["subMasks"][0]["parameters"].clone();
                let mut actual = shown["masks"][0]["subMasks"][0]["parameters"].clone();
                for parameters in [&mut expected, &mut actual] {
                    parameters.as_object_mut().unwrap().remove("prompt");
                }
                assert_eq!(actual, expected, "{id}: projection changed parameters");
                assert_eq!(
                    shown["masks"][0]["subMasks"][0]["type"],
                    container["subMasks"][0]["type"]
                );
                checked += 1;
            }
        }
        let types: std::collections::BTreeSet<_> =
            TYPES.iter().map(|kind| kind.to_string()).collect();
        assert_eq!(seen, types, "the fixture covers every mask type");
        assert_eq!(checked, 2 * TYPES.len() + 2 * results.len());
    }

    // Mask containers as the GUI adds and loads them (gui_mask_containers.json, generated by
    // src/utils/maskSchemaFixture.test.ts) carry every mask adjustment the editor knows.
    #[test]
    fn gui_mask_containers_round_trip_through_the_mcp_validator() {
        let containers: Value =
            serde_json::from_str(include_str!("gui_mask_containers.json")).unwrap();
        let mut local: Vec<_> = LOCAL_ADJUSTMENTS
            .iter()
            .filter(|key| **key != "sectionVisibility")
            .map(|key| key.to_string())
            .collect();
        local.sort();
        for container in containers.as_array().unwrap() {
            let id = container["id"].as_str().unwrap();
            let mut keys: Vec<_> = container["adjustments"]
                .as_object()
                .unwrap()
                .keys()
                .cloned()
                .collect();
            keys.sort();
            assert_eq!(
                keys, local,
                "{id}: LOCAL_ADJUSTMENTS must match the GUI mask adjustments"
            );
            serde_json::from_value::<crate::masks::generation::MaskDefinition>(container.clone())
                .unwrap_or_else(|error| panic!("{id}: renderer rejects {error}"));

            let mut payload = json!({"masks":[container]});
            for i in 0..20 {
                payload[format!("a{i:02}")] = json!("z".repeat(256));
            }
            let shown = crate::app::assistant_text::project(&payload);
            assert_eq!(
                shown["masks"][0]["adjustments"], container["adjustments"],
                "{id}: projection changed adjustments"
            );
        }
        super::adjustments::validate_adjustments(&json!({ "masks": containers })).unwrap();

        // upsert_mask on a GUI-made mask: the merged container is validated in full.
        let edit = json!({"id":"gui-loaded","adjustments":{"exposure":0.3,"motionBlurAmount":40,
            "motionBlurType":"zoom","motionBlurLayer":"subject","pixelateAmount":10,"aiDenoiseMix":-40}});
        let updated = change_masks(&containers, Some(&edit), None).unwrap();
        assert_eq!(updated[1]["adjustments"]["motionBlurType"], "zoom");
        assert_eq!(updated[1]["adjustments"]["aiDenoiseMix"], -40);
        assert_eq!(updated[0], containers[0]);
        let light =
            json!({"whiteBalanceMode":"absolute","whiteBalance":{"temperature":3200,"tint":4}});
        let edit = json!({"id":"gui-loaded","adjustments":light});
        let updated = change_masks(&containers, Some(&edit), None).unwrap();
        for key in ["whiteBalanceMode", "whiteBalance"] {
            assert_eq!(updated[1]["adjustments"][key], light[key]);
        }
        assert_eq!(crate::app::assistant_text::project(&updated), updated);
        super::adjustments::validate_adjustments(&json!({ "masks": updated })).unwrap();
        for bad in [
            json!({"whiteBalanceMode":"kept"}),
            json!({"whiteBalance":{"temperature":1000,"tint":0}}),
            json!({"motionBlurAmount":101}),
            json!({"aiDenoiseMix":101}),
            json!({"aiDenoiseMix":"high"}),
            json!({"motionBlurAngle":-91}),
            json!({"motionBlurType":"warp"}),
            json!({"motionBlurLayer":null}),
            json!({"motionBlurDepthEnabled":1}),
            json!({"pixelateAmount":"10"}),
        ] {
            let edit = json!({"id":"gui-loaded","adjustments":bad});
            assert!(
                change_masks(&containers, Some(&edit), None).is_err(),
                "{edit}"
            );
        }
    }
}
