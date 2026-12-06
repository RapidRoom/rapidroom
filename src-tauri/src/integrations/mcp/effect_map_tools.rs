use serde_json::{Value, json};
use tauri::{AppHandle, Manager};

use super::{measure, preview, tools, ui};
use crate::app::state::AppState;
use crate::effects::maps::{EffectMapKind, is_map_reference, is_map_valid_for};

/// The same local models, cache and source-bound `rrmap:` references the editor uses.
struct Effect {
    tool: &'static str,
    kind: EffectMapKind,
    map_key: &'static str,
    enabled_key: &'static str,
    name: &'static str,
}

const EFFECTS: [Effect; 2] = [
    Effect {
        tool: "generate_relight_normal_map",
        kind: EffectMapKind::Normal,
        map_key: "relightNormalMap",
        enabled_key: "relightEnabled",
        name: "Relight",
    },
    Effect {
        tool: "generate_fog_depth_map",
        kind: EffectMapKind::Depth,
        map_key: "fogDepthMap",
        enabled_key: "fogEnabled",
        name: "Fog",
    },
];

pub(super) fn is_effect_map_tool(name: &str) -> bool {
    EFFECTS.iter().any(|effect| effect.tool == name)
}

pub(super) fn definitions() -> Vec<Value> {
    let properties = json!({
        "imagePath":{"type":"string"},
        "expectedRevision":{"type":"string"},
        "enable":{"type":"boolean","default":false},
        "regenerate":{"type":"boolean","default":false},
        "maxDimension":{"type":"integer","minimum":64,"maximum":512,"default":256},
        "label":{"type":"string","minLength":1,"maxLength":160},
        "verbose":{"type":"boolean","default":false}});
    let schema = json!({"type":"object","additionalProperties":false,"properties":properties,"required":["imagePath"]});
    [
        ("generate_relight_normal_map", "Run the same local surface-normal model as the GUI's Relight panel and store the map for this photo (`relightNormalMap`). Call it before placing `relightLights`: Relight does nothing without the map. Pass `enable: true` to also turn `relightEnabled` on in the same undoable step. Reuses the photo's existing map unless `regenerate` is true. Returns a small preview of the map in source space (the space `relightLights` x/y use). Uses existing verified GUI model downloads if missing; no cloud inference. May take several minutes on first use."),
        ("generate_fog_depth_map", "Run the same local depth model as the GUI's Fog panel and store the map for this photo (`fogDepthMap`). Call it before setting the fog controls: Fog does nothing without the map. Pass `enable: true` to also turn `fogEnabled` on in the same undoable step. Reuses the photo's existing map unless `regenerate` is true. Returns a small preview of the depth map (white = near). Uses existing verified GUI model downloads if missing; no cloud inference. May take several minutes on first use."),
    ]
    .into_iter()
    .map(|(name, description)| json!({"name":name,"description":description,"inputSchema":schema}))
    .collect()
}

struct Options {
    enable: bool,
    regenerate: bool,
    max_dimension: u32,
    title: String,
    verbose: bool,
}

fn options(args: &Value, effect: &Effect) -> Result<Options, String> {
    let max_dimension = args
        .get("maxDimension")
        .map_or(Some(256), Value::as_u64)
        .filter(|n| (64..=512).contains(n))
        .ok_or("maxDimension must be an integer from 64 to 512")? as u32;
    Ok(Options {
        enable: preview::option(args, "enable")?,
        regenerate: preview::option(args, "regenerate")?,
        max_dimension,
        title: tools::history_label(args)?
            .unwrap_or_else(|| format!("AI: Generate {} map", effect.name)),
        verbose: preview::option(args, "verbose")?,
    })
}

/// A map the model stored for one photo may only be applied to that photo: the answer has to
/// name the requested image, and the stored file has to carry this exact source's id.
fn bound_reference(
    effect: &Effect,
    path: &str,
    source_id: &str,
    generated_path: &str,
    generated: &str,
) -> Result<String, String> {
    let value = json!(generated);
    if generated_path != path {
        return Err("The map was generated for another photo; no edit was applied".into());
    }
    if !is_map_reference(&value) || !is_map_valid_for(&value, effect.kind, source_id) {
        return Err("The generated map does not belong to this photo; no edit was applied".into());
    }
    Ok(generated.to_owned())
}

fn next_adjustments(before: &Value, effect: &Effect, reference: &str, enable: bool) -> Value {
    let mut next = before.clone();
    next[effect.map_key] = json!(reference);
    if enable {
        next[effect.enabled_key] = json!(true);
    }
    next
}

fn is_current_for(value: &Value, effect: &Effect, source_id: &str) -> bool {
    is_map_reference(value) && is_map_valid_for(value, effect.kind, source_id)
}

fn loaded_source(
    app: &AppHandle,
    path: &str,
) -> Result<std::sync::Arc<image::DynamicImage>, String> {
    let state = app.state::<AppState>();
    let image = state
        .original_image
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let image = image.as_ref().ok_or("No loaded image")?;
    // Bind the whole editor session, including virtual-copy identity.
    if image.path != path {
        return Err("Loaded image changed".into());
    }
    if image.footage {
        return Err("Video clips use per-frame maps; generate them in the editor".into());
    }
    Ok(image.image.clone())
}

fn source_unchanged(app: &AppHandle, source: &std::sync::Arc<image::DynamicImage>) -> bool {
    app.state::<AppState>()
        .original_image
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|loaded| std::sync::Arc::ptr_eq(&loaded.image, source))
}

async fn run_model(
    app: &AppHandle,
    kind: EffectMapKind,
    path: &str,
    adjustments: &Value,
) -> Result<crate::ai::commands::GeneratedImageMap, String> {
    let state = app.state::<AppState>();
    let (path, adjustments, app) = (path.to_owned(), adjustments.clone(), app.clone());
    // Exactly what the editor's panel calls: the source image is bound to `path` inside.
    match kind {
        EffectMapKind::Normal => {
            crate::ai::commands::generate_relight_normal_map(path, adjustments, state, app).await
        }
        EffectMapKind::Depth => {
            crate::ai::commands::generate_full_image_depth_map(path, adjustments, state, app).await
        }
    }
}

pub(super) async fn call(app: &AppHandle, name: &str, args: &Value) -> Result<Value, String> {
    let effect = EFFECTS
        .iter()
        .find(|effect| effect.tool == name)
        .ok_or("Unknown effect map tool")?;
    let path = tools::required_image_path(args)?;
    ui::require_active_session(app, Some(&path))?;
    tools::check_expected_revision(app, &path, args.get("expectedRevision")).await?;
    let before = tools::get_image_state(app, args)?;
    let options = options(args, effect)?;
    let source = loaded_source(app, &path)?;
    let source_id = crate::ai::jobs::source_id_for(&path)
        .ok_or("Unable to identify the loaded image; no edit was applied")?;

    let existing = &before["adjustments"][effect.map_key];
    let reused = !options.regenerate && is_current_for(existing, effect, &source_id);
    let reference = if reused {
        existing.as_str().unwrap_or_default().to_owned()
    } else {
        // Model initialisation may download first. Nothing is written until it is done.
        let generated = tokio::time::timeout(
            std::time::Duration::from_secs(540),
            run_model(app, effect.kind, &path, &before["adjustments"]),
        )
        .await
        .map_err(|_| "Model timed out; no edit was applied")??;
        tools::ensure_read_state(app, args, &before).await?;
        ui::require_active_session(app, Some(&path))?;
        if !source_unchanged(app, &source)
            || crate::ai::jobs::source_id_for(&path).as_deref() != Some(source_id.as_str())
        {
            return Err("Loaded source changed during inference; no edit was applied".into());
        }
        bound_reference(
            effect,
            &path,
            &source_id,
            &generated.image_path,
            &generated.data_url,
        )?
    };

    let picture = crate::effects::maps::preview_image(&reference, options.max_dimension)
        .ok_or("The generated map could not be read; no edit was applied")?;
    let next = next_adjustments(&before["adjustments"], effect, &reference, options.enable);
    let response = if next == before["adjustments"] {
        json!({"imagePath":before["imagePath"],"editRevision":before["editRevision"],"adjustments":before["adjustments"],"renderPending":false})
    } else {
        ui::request_ui(
            app,
            "apply-adjustments",
            json!({"path":before["imagePath"],"adjustments":next,"baseAdjustments":before["adjustments"],"label":options.title}),
        )
        .await?
    };
    let mut result = tools::mutation_response(&before, response, options.verbose);
    result["map"] = json!({"key":effect.map_key,"generated":!reused,
        "enabled":next[effect.enabled_key].as_bool().unwrap_or(false),
        "width":picture.width(),"height":picture.height()});
    result["content"] = measure::content(&[picture])?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effects::maps;

    #[test]
    fn both_tools_are_listed_with_the_shared_schema() {
        let definitions = definitions();
        let names: Vec<_> = definitions
            .iter()
            .map(|d| d["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            ["generate_relight_normal_map", "generate_fog_depth_map"]
        );
        for definition in &definitions {
            assert!(is_effect_map_tool(definition["name"].as_str().unwrap()));
            let schema = &definition["inputSchema"];
            assert_eq!(schema["required"], json!(["imagePath"]));
            assert_eq!(schema["additionalProperties"], false);
            assert_eq!(schema["properties"]["maxDimension"]["maximum"], 512);
        }
        assert!(!is_effect_map_tool("generate_ai_mask"));
    }

    #[test]
    fn options_validate_before_any_model_runs() {
        let effect = &EFFECTS[0];
        let parsed = options(&json!({"imagePath":"/a.raw"}), effect).unwrap();
        assert_eq!(parsed.max_dimension, 256);
        assert_eq!(parsed.title, "AI: Generate Relight map");
        assert!(!parsed.enable && !parsed.regenerate && !parsed.verbose);
        let custom = options(
            &json!({"label":"Start relight","enable":true,"maxDimension":64}),
            effect,
        )
        .unwrap();
        assert_eq!(custom.title, "AI: Start relight");
        assert!(custom.enable);
        for bad in [
            json!({"maxDimension":63}),
            json!({"maxDimension":513}),
            json!({"maxDimension":"256"}),
            json!({"enable":"yes"}),
            json!({"regenerate":1}),
            json!({"label":""}),
        ] {
            assert!(options(&bad, effect).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_map_is_written_only_for_the_photo_that_asked_for_it() {
        let dir = tempfile::tempdir().unwrap();
        let photo = |name: &str, bytes: &[u8]| {
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            path.to_string_lossy().into_owned()
        };
        let (a, b) = (photo("a.jpg", b"photo a"), photo("b.jpg", b"another photo"));
        let (id_a, id_b) = (
            crate::ai::jobs::source_id_for(&a).unwrap(),
            crate::ai::jobs::source_id_for(&b).unwrap(),
        );
        assert_ne!(id_a, id_b);

        // The editor's own cache and file naming; no model is needed to produce a stored map.
        let _cache = maps::lock_cache_dir_for_test(dir.path().join("cache"));
        let map =
            image::DynamicImage::ImageLuma8(image::GrayImage::from_pixel(8, 4, image::Luma([90])));
        let reference_a = maps::store_source_map(EffectMapKind::Depth, &id_a, &map).unwrap();
        let reference_b = maps::store_source_map(EffectMapKind::Depth, &id_b, &map).unwrap();
        let fog = &EFFECTS[1];
        let relight = &EFFECTS[0];

        assert_eq!(
            bound_reference(fog, &a, &id_a, &a, &reference_a).unwrap(),
            reference_a
        );
        // Another photo's finished map, or a result that names another image, never lands here.
        assert!(bound_reference(fog, &a, &id_a, &a, &reference_b).is_err());
        assert!(bound_reference(fog, &a, &id_a, &b, &reference_a).is_err());
        // A depth map is not a normal map, and inline or empty data is not a stored reference.
        assert!(bound_reference(relight, &a, &id_a, &a, &reference_a).is_err());
        assert!(bound_reference(fog, &a, &id_a, &a, "data:image/png;base64,AAAA").is_err());
        assert!(bound_reference(fog, &a, &id_a, &a, "").is_err());

        // Only a stored reference for this source counts as an existing map worth reusing.
        assert!(is_current_for(&json!(reference_a), fog, &id_a));
        assert!(!is_current_for(&json!(reference_b), fog, &id_a));
        assert!(!is_current_for(
            &json!("data:image/png;base64,AAAA"),
            fog,
            &id_a
        ));
        assert!(!is_current_for(&json!(null), fog, &id_a));

        // The preview is the stored map, bounded to maxDimension, as an RGB picture.
        let wide = image::DynamicImage::ImageLuma8(image::GrayImage::from_pixel(
            400,
            200,
            image::Luma([200]),
        ));
        let reference_wide = maps::store_source_map(EffectMapKind::Depth, &id_a, &wide).unwrap();
        let picture = maps::preview_image(&reference_wide, 64).unwrap();
        assert_eq!((picture.width(), picture.height()), (64, 32));
        assert_eq!(picture.to_rgb8().get_pixel(3, 3).0, [200, 200, 200]);
        assert!(maps::preview_image("rrmap:missing.png", 64).is_none());
    }

    #[test]
    fn the_edit_gets_the_map_and_only_what_was_asked_with_it() {
        let before = json!({"exposure":0.5,"relightEnabled":false,"relightNormalMap":null,"relightLights":[]});
        let effect = &EFFECTS[0];
        let stored = next_adjustments(&before, effect, "rrmap:normal-v1-abc.png", false);
        assert_eq!(stored["relightNormalMap"], "rrmap:normal-v1-abc.png");
        assert_eq!(stored["relightEnabled"], false);
        let enabled = next_adjustments(&before, effect, "rrmap:normal-v1-abc.png", true);
        assert_eq!(enabled["relightEnabled"], true);
        assert_eq!(enabled["exposure"], 0.5);
        // The sidecar writer keeps a reference for this source and drops one for another source.
        let dir = tempfile::tempdir().unwrap();
        let photo = dir.path().join("p.jpg");
        std::fs::write(&photo, b"pixels").unwrap();
        let id = crate::ai::jobs::source_id_for(&photo.to_string_lossy()).unwrap();
        let _cache = maps::lock_cache_dir_for_test(dir.path().join("cache"));
        let map = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            4,
            4,
            image::Rgba([128, 128, 255, 255]),
        ));
        let reference = maps::store_source_map(EffectMapKind::Normal, &id, &map).unwrap();
        let mut saved = next_adjustments(&before, effect, &reference, true);
        crate::ai::jobs::reconcile_ai_results(&mut saved, &before, &id, false);
        assert_eq!(saved["relightNormalMap"], json!(reference));
        let mut other = next_adjustments(&before, effect, &reference, true);
        crate::ai::jobs::reconcile_ai_results(&mut other, &before, "not-this-photo", false);
        assert!(other["relightNormalMap"].is_null());
    }
}
