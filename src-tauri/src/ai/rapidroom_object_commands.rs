//! The object mask's commands: a new mask from a click or a box, and its correction by a stroke.

use std::sync::{Arc, Mutex};

use image::{DynamicImage, GenericImageView, GrayImage};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::ai::commands::{
    MaskTransform, ai_cache_key, capture_mask_source, check_cancelled, encode_to_base64_png,
    get_cached_full_warped_image_for_loaded, unrotate_box,
};
use crate::ai::jobs::{scaled_subject_box, unopened_mask_source};
use crate::ai::models::{AiMaskModel, AiModels, AiState, get_or_init_ai_models};
use crate::ai::processing::AiSubjectMaskParameters;
use crate::ai::rapidroom_object::{
    EARLIER_STROKES, Point, Prompt, SamModel, Stroke, StrokePoint, correct, select,
};
use crate::app::state::{AiTaskGuard, AppState};

pub(crate) const STROKES_KEY: &str = "strokes";

fn stored_result(
    mask: &GrayImage,
    (start, end): (Point, Point),
    size: (u32, u32),
    transform: MaskTransform,
    ai_source: Option<String>,
) -> Result<AiSubjectMaskParameters, String> {
    let (box_space_width, box_space_height) = transform.box_space(size);
    Ok(AiSubjectMaskParameters {
        start_x: start.0,
        start_y: start.1,
        end_x: end.0,
        end_y: end.1,
        mask_data_base64: Some(encode_to_base64_png(mask)?),
        rotation: Some(transform.rotation),
        flip_horizontal: Some(transform.flip_horizontal),
        flip_vertical: Some(transform.flip_vertical),
        orientation_steps: Some(transform.orientation_steps),
        box_space_width: Some(box_space_width),
        box_space_height: Some(box_space_height),
        ai_source,
    })
}

/// A new object mask from a click (`start == end`) or a box.
#[allow(clippy::too_many_arguments)]
pub fn generate_object_mask(
    ai_state: &Mutex<Option<AiState>>,
    models: &AiModels,
    cache_key: &str,
    warped_image: &DynamicImage,
    start: Point,
    end: Point,
    transform: MaskTransform,
    ai_source: Option<String>,
) -> Result<AiSubjectMaskParameters, String> {
    let size = warped_image.dimensions();
    let (low, high) = unrotate_box(start, end, size, transform);
    let model = SamModel {
        ai_state,
        models,
        cache_key,
    };
    let mask =
        select(&model, warped_image, &Prompt::from_drag(low, high)).map_err(|e| e.to_string())?;
    stored_result(&mask, (start, end), size, transform, ai_source)
}

/// `stroke` from the photo as it is shown to the pixels the model sees.
fn unrotated(stroke: &Stroke, size: (u32, u32), transform: MaskTransform) -> Stroke {
    Stroke {
        points: stroke
            .points
            .iter()
            .map(|p| {
                let ((x, y), _) = unrotate_box((p.x, p.y), (p.x, p.y), size, transform);
                StrokePoint { x, y }
            })
            .collect(),
        ..stroke.clone()
    }
}

/// The parameters of `sub_mask` after `stroke`. Its stored mask is the starting point, whichever
/// version made it and whatever was changed about the lens or the crop since.
fn corrected(
    sub_mask: &Value,
    stroke: &Stroke,
    size: (u32, u32),
    transform: MaskTransform,
    ai_source: Option<String>,
    apply: impl FnOnce(&GrayImage, &Stroke, &[Stroke]) -> anyhow::Result<GrayImage>,
) -> Result<Value, String> {
    let params = &sub_mask["parameters"];
    let first = stroke.points.first().ok_or("The stroke is empty")?;
    if !stroke.brush_size.is_finite() || stroke.points.iter().any(|p| !(p.x + p.y).is_finite()) {
        return Err("The stroke has no usable position".into());
    }
    let mask = crate::masks::ai::stored_mask(params, size).unwrap_or_else(|| {
        // Nothing selected yet: the first stroke picks the object.
        GrayImage::new(size.0, size.1)
    });
    let mut strokes = params[STROKES_KEY].as_array().cloned().unwrap_or_default();
    let earlier: Vec<Stroke> = strokes
        .iter()
        .filter_map(|stroke| Stroke::deserialize(stroke).ok())
        .map(|stroke| unrotated(&stroke, size, transform))
        .collect();
    let mask =
        apply(&mask, &unrotated(stroke, size, transform), &earlier).map_err(|e| e.to_string())?;

    // A version without corrections needs the box to show the mask at all.
    let point = (first.x, first.y);
    let (width, height) = transform.box_space(size);
    let (start, end) = scaled_subject_box(params, Some((width as f64, height as f64)))
        .map_or((point, point), |[sx, sy, ex, ey]| ((sx, sy), (ex, ey)));
    let mut result = crate::ai::commands::to_json(stored_result(
        &mask,
        (start, end),
        size,
        transform,
        ai_source,
    )?)?;
    strokes.push(json!(stroke.thinned()));
    // The mask already has the older ones in it, and no correction looks at them.
    strokes.drain(..strokes.len().saturating_sub(EARLIER_STROKES));
    result[STROKES_KEY] = Value::Array(strokes);
    Ok(result)
}

#[tauri::command]
pub async fn correct_ai_object_mask(
    js_adjustments: Value,
    path: String,
    sub_mask: Value,
    stroke: Stroke,
    task_id: Option<String>,
    state: tauri::State<'_, AppState>,
    app_handle: tauri::AppHandle,
) -> Result<Value, String> {
    let guard = task_id.map(|id| AiTaskGuard::new(&state.active_ai_tasks, id));
    check_cancelled(&guard)?;

    let warped_image = match capture_mask_source(&state, &path) {
        Ok(source) => get_cached_full_warped_image_for_loaded(&state, &source, &js_adjustments)?,
        // The stroke waited for the one before it, and another photo was opened meanwhile.
        Err(_) => Arc::new(unopened_mask_source(&app_handle, &path, &js_adjustments)?),
    };
    let ai_source = crate::ai::jobs::source_id_for(&path);
    check_cancelled(&guard)?;

    let models = get_or_init_ai_models(
        &app_handle,
        &state.ai_state,
        &state.ai_init_lock,
        AiMaskModel::Subject,
    )
    .await
    .map_err(|e| e.to_string())?;
    check_cancelled(&guard)?;

    let size = warped_image.dimensions();
    let shown = crate::masks::anchor::resolved(&sub_mask, &js_adjustments, &path, size);
    let model = SamModel {
        ai_state: &state.ai_state,
        models: &models,
        cache_key: &ai_cache_key(&path, &js_adjustments),
    };
    let result = corrected(
        &shown,
        &stroke,
        size,
        MaskTransform::from_adjustments(&js_adjustments),
        ai_source,
        |mask, stroke, earlier| correct(&model, &warped_image, mask, stroke, earlier),
    )?;
    check_cancelled(&guard)?;
    Ok(result)
}

#[cfg(test)]
#[path = "rapidroom_object_commands_tests.rs"]
mod tests;
