//! #1434: what a newer version, or RapidRAW, wrote into settings.json and this version doesn't know.
//! It is noted when the file is read and put back when it is written.

use crate::app::settings::AppSettings;
use serde::Deserialize;
use serde_json::Value;
use std::sync::Arc;

/// Settings that were removed or renamed on purpose. They are not taken for those of a newer version.
pub(super) const REMOVED: [&str; 21] = [
    "activeTreeSection",
    "adaptiveEditorTheme",
    "adjustmentSectionOrder",
    "adjustmentToolOrder",
    "adjustmentVisibility",
    "aiObjectRemoval",
    "collapsedAdjustmentTools",
    "collapsibleSectionsState",
    "comfyuiWorkflowConfig",
    "enableExifReading",
    "enableHighQualityLivePreviews",
    "enableSuperFocusMode",
    "filterCriteria.sharpness",
    "hiddenAdjustmentSections",
    "keybindings",
    "lastExportFormat",
    "linearRawMode",
    "rawPreprocessingSharpening",
    "syncMetadataBackToXmp",
    "thumbnailResolution",
    "transparent",
];

#[derive(Debug, Clone, PartialEq)]
enum Step {
    Key(String),
    Entry(usize),
}

#[derive(Debug, Clone)]
struct Field {
    parents: Vec<Step>,
    key: String,
    value: Value,
}

#[derive(Debug, Clone, Default)]
pub struct Unknown(Option<Arc<Noted>>);

#[derive(Debug)]
struct Noted {
    fields: Vec<Field>,
    /// The settings as they were read, to find a list entry again that has no `id`.
    read: Value,
}

fn steps(path: &serde_ignored::Path) -> Vec<Step> {
    use serde_ignored::Path;
    let (parent, step) = match path {
        Path::Root => return Vec::new(),
        Path::Seq { parent, index } => (parent, Some(Step::Entry(*index))),
        Path::Map { parent, key } => (parent, Some(Step::Key(key.clone()))),
        Path::Some { parent }
        | Path::NewtypeStruct { parent }
        | Path::NewtypeVariant { parent } => (parent, None),
    };
    let mut steps = steps(parent);
    steps.extend(step);
    steps
}

fn is_removed(steps: &[Step]) -> bool {
    let keys: Vec<&str> = steps
        .iter()
        .map(|step| match step {
            Step::Key(key) => key.as_str(),
            Step::Entry(_) => "",
        })
        .collect();
    REMOVED.contains(&keys.join(".").as_str())
}

fn at<'a>(value: &'a Value, steps: &[Step]) -> Option<&'a Value> {
    steps.iter().try_fold(value, |value, step| match step {
        Step::Key(key) => value.get(key),
        Step::Entry(index) => value.get(index),
    })
}

/// The settings in `value`, with what is unknown in it.
pub(crate) fn read(value: &Value) -> Result<AppSettings, serde_json::Error> {
    let mut paths = Vec::new();
    let mut settings: AppSettings =
        serde_ignored::deserialize(value, |path| paths.push(steps(&path)))?;
    paths.retain(|path| !is_removed(path));
    let fields: Vec<Field> = paths
        .into_iter()
        .filter_map(|mut parents| {
            let value = at(value, &parents)?.clone();
            match parents.pop()? {
                Step::Key(key) => Some(Field {
                    parents,
                    key,
                    value,
                }),
                Step::Entry(_) => None,
            }
        })
        .collect();
    if !fields.is_empty() {
        let is_in_list = |field: &Field| field.parents.iter().any(|s| matches!(s, Step::Entry(_)));
        let read = if fields.iter().any(is_in_list) {
            serde_json::to_value(&settings)?
        } else {
            Value::Null
        };
        settings.unknown = Unknown(Some(Arc::new(Noted { fields, read })));
    }
    Ok(settings)
}

impl Unknown {
    /// Into the settings as they are written. What belongs to an entry that is gone goes with it.
    pub(crate) fn add_to(&self, settings: &mut Value) {
        let Some(noted) = &self.0 else {
            return;
        };
        for field in &noted.fields {
            let parent = find(settings, &noted.read, &field.parents);
            if let Some(Value::Object(object)) = parent {
                object
                    .entry(field.key.clone())
                    .or_insert_with(|| field.value.clone());
            }
        }
    }
}

fn find<'a>(written: &'a mut Value, read: &Value, parents: &[Step]) -> Option<&'a mut Value> {
    let Some((step, rest)) = parents.split_first() else {
        return Some(written);
    };
    match step {
        Step::Key(key) => find(
            written.get_mut(key)?,
            read.get(key).unwrap_or(&Value::Null),
            rest,
        ),
        Step::Entry(index) => {
            let index = *index;
            let before = read.as_array()?;
            let entry = before.get(index)?;
            let list = written.as_array_mut()?;
            let place = entry_now(list, before, index)?;
            find(&mut list[place], entry, rest)
        }
    }
}

/// Where the entry is now: by its `id`, else the one with the same content, else the changed one in
/// its place.
fn entry_now(list: &[Value], before: &[Value], index: usize) -> Option<usize> {
    let entry = &before[index];
    if let Some(id) = entry.get("id") {
        return list.iter().position(|now| now.get("id") == Some(id));
    }
    if list.get(index) == Some(entry) {
        return Some(index);
    }
    let same = list.iter().position(|now| now == entry);
    same.or_else(|| {
        let is_changed = list.len() == before.len() && !before.contains(&list[index]);
        is_changed.then_some(index)
    })
}
