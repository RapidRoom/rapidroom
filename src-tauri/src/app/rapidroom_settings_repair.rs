//! #959: one value that can't be read costs only itself, not the whole settings save or a whole
//! list. It is rounded, taken from the settings on disk, or left out, at any depth.

use crate::app::settings::AppSettings;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::Value;
use serde_path_to_error::Segment;
use std::collections::BTreeMap;
use std::sync::Mutex;

/// Each repair reads all settings again, so after this many a bad value costs its whole key.
const MAX_REPAIRS: usize = 500;

enum Step {
    Key(String),
    Index(usize),
}

/// Reads `value` as `T` and repairs it for that. Also gives the paths that could not be read as they
/// were, and whether anything that was there had to be changed or left out. `kept` is a readable `T`:
/// what a bad field or entry falls back on.
pub(crate) fn read_leniently<T: DeserializeOwned>(
    value: &mut Value,
    kept: &Value,
) -> Result<(T, Vec<String>, bool), serde_json::Error> {
    // serde refuses a file with a setting under its old name and its new one: the new one counts.
    if let Some(object) = value.as_object_mut()
        && object.contains_key("aiConnectorAddress")
    {
        object.remove("comfyuiAddress");
    }
    let mut unreadable = Vec::new();
    let mut changed = false;
    loop {
        let error = match serde_path_to_error::deserialize::<_, T>(&*value) {
            Ok(read) => return Ok((read, unreadable, changed)),
            Err(error) => error,
        };
        if unreadable.len() >= 2 * MAX_REPAIRS {
            return Err(error.into_inner());
        }
        let mut path: Vec<Step> = error
            .path()
            .iter()
            .map_while(|segment| match segment {
                Segment::Map { key } => Some(Step::Key(key.clone())),
                Segment::Seq { index } => Some(Step::Index(*index)),
                _ => None,
            })
            .collect();
        let message = error.inner().to_string();
        if let Some(field) = message.strip_prefix("missing field `") {
            path.extend(field.split('`').next().map(|f| Step::Key(f.to_string())));
        }
        if unreadable.len() >= MAX_REPAIRS {
            path.truncate(1);
        }
        // Where nothing can be done, the loss moves up to the entry or object around it.
        loop {
            if path.is_empty() {
                return Err(error.into_inner());
            }
            // Filling in a missing field takes nothing away.
            let present = exists(value, &path);
            if repair(value, kept, &path) {
                changed |= present;
                break;
            }
            path.pop();
        }
        unreadable.push(display(&path));
    }
}

fn exists(value: &Value, path: &[Step]) -> bool {
    let found = path.iter().try_fold(value, |value, step| match step {
        Step::Key(key) => value.get(key.as_str()),
        Step::Index(index) => value.get(*index),
    });
    found.is_some()
}

/// Changes what is at `path`; false when there is nothing left to try there.
fn repair(value: &mut Value, kept: &Value, path: &[Step]) -> bool {
    let (last, parents) = path.split_last().expect("a path to repair");
    let mut parent = value;
    let mut kept = Some(kept);
    for step in parents {
        let Some(next) = (match step {
            Step::Key(key) => parent.get_mut(key.as_str()),
            Step::Index(index) => parent.get_mut(*index),
        }) else {
            return false;
        };
        kept = kept.and_then(|kept| counterpart(kept, step, next));
        parent = next;
    }
    match (parent, last) {
        (Value::Object(object), Step::Key(key)) => {
            let kept = kept.and_then(|kept| kept.get(key.as_str()));
            match object.get_mut(key.as_str()) {
                Some(target) => {
                    if !round(target) && !restore(target, kept) {
                        object.remove(key.as_str());
                    }
                }
                None => match kept {
                    Some(kept) => {
                        object.insert(key.clone(), kept.clone());
                    }
                    None => return false,
                },
            }
            true
        }
        (Value::Array(list), Step::Index(index)) => {
            let Some(target) = list.get_mut(*index) else {
                return false;
            };
            let kept = kept.and_then(|kept| counterpart(kept, last, target));
            if !round(target) && !restore(target, kept) {
                list.remove(*index);
            }
            true
        }
        _ => false,
    }
}

/// The same field, or the same list entry: by its `id`, else at the same place for entries that
/// have none, as keyword sets and their slots. Never a plain value or another `id`'s entry, which
/// would be in the list twice.
fn counterpart<'a>(kept: &'a Value, step: &Step, value: &Value) -> Option<&'a Value> {
    match step {
        Step::Key(key) => kept.get(key.as_str()),
        Step::Index(index) => match value.get("id") {
            Some(id) => kept
                .as_array()?
                .iter()
                .find(|entry| entry.get("id") == Some(id)),
            None => kept
                .get(*index)
                .filter(|entry| entry.is_array() || entry.is_object() && entry.get("id").is_none()),
        },
    }
}

/// A decimal where a whole number belongs: the only reason a decimal can be unreadable.
fn round(target: &mut Value) -> bool {
    let Some(number) = target.as_f64().filter(|_| target.is_f64()) else {
        return false;
    };
    *target = Value::from(number.round() as i64);
    true
}

fn restore(target: &mut Value, kept: Option<&Value>) -> bool {
    match kept {
        Some(kept) if kept != target => {
            *target = kept.clone();
            true
        }
        _ => false,
    }
}

fn display(path: &[Step]) -> String {
    let parts: Vec<String> = path
        .iter()
        .map(|step| match step {
            Step::Key(key) => key.clone(),
            Step::Index(index) => index.to_string(),
        })
        .collect();
    parts.join(".")
}

/// Logs each unreadable setting once per run; the frontend sends the same one with every save.
/// The first settings are read before there is a log: the next call names those too.
pub(crate) fn report(unreadable: &[String]) {
    static SEEN: Mutex<BTreeMap<String, bool>> = Mutex::new(BTreeMap::new());
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    for path in to_log(&mut seen, unreadable, log::log_enabled!(log::Level::Warn)) {
        log::warn!("Could not read the setting {path}; the rest is kept");
    }
}

/// `seen` has each setting with whether it was logged.
fn to_log(seen: &mut BTreeMap<String, bool>, unreadable: &[String], has_log: bool) -> Vec<String> {
    for path in unreadable {
        seen.entry(path.clone()).or_insert(false);
    }
    if !has_log {
        return Vec::new();
    }
    let news = seen.iter_mut().filter(|(_, logged)| !**logged);
    news.map(|(path, logged)| {
        *logged = true;
        path.clone()
    })
    .collect()
}

/// The settings a save writes: what the frontend sent, with the value on disk (`previous`) for
/// anything that can't be read.
pub(crate) fn from_frontend(
    mut sent: Value,
    previous: Option<&AppSettings>,
) -> Result<AppSettings, String> {
    if !sent.is_object() {
        return Err("The settings to save are not an object".to_string());
    }
    let default =
        serde_json::to_value(AppSettings::default()).map_err(|error| error.to_string())?;
    let mut kept = match previous {
        Some(previous) => serde_json::to_value(previous).map_err(|error| error.to_string())?,
        None => default.clone(),
    };
    // A number too large for its field is infinite, which JSON writes as null: no value to keep.
    if AppSettings::deserialize(&kept).is_err() {
        let (readable, ..) = read_leniently::<AppSettings>(&mut kept, &default)
            .map_err(|error| error.to_string())?;
        kept = serde_json::to_value(readable).map_err(|error| error.to_string())?;
    }
    let (mut settings, unreadable, _) =
        read_leniently::<AppSettings>(&mut sent, &kept).map_err(|error| error.to_string())?;
    report(&unreadable);
    if let Some(previous) = previous {
        settings.unknown = previous.unknown.clone();
    }
    Ok(settings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_setting_read_before_there_is_a_log_is_named_once_there_is_one() {
        let mut seen = BTreeMap::new();
        let theme = ["theme".to_string()];
        assert!(to_log(&mut seen, &theme, false).is_empty());
        assert_eq!(to_log(&mut seen, &[], true), theme);
        assert!(to_log(&mut seen, &theme, true).is_empty());
    }
}
