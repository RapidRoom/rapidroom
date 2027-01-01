//! Stars, flag, colour label and keywords in the undo of an import (#1184).
//!
//! Each of the four goes back on its own, and only while the photo still has what the import wrote:
//! stars given after the import stay when the import is undone.

use crate::metadata::sidecar::COLOR_TAG_PREFIX;
use serde_json::{Map, Value, json};

const NAMES: [&str; 4] = ["rating", "flag", "label", "keywords"];

/// One entry per name, equal when the photo's file says the same.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Values([Value; 4]);

fn tags(document: &Value, is_label: bool) -> Vec<Value> {
    let tags = document["tags"].as_array().into_iter().flatten();
    let is_wanted = |tag: &&Value| {
        tag.as_str()
            .is_some_and(|tag| tag.starts_with(COLOR_TAG_PREFIX))
            == is_label
    };
    tags.filter(is_wanted).cloned().collect()
}

fn cleared(document: &Value) -> Vec<Value> {
    document["cleared"].as_array().cloned().unwrap_or_default()
}

impl Values {
    pub(super) fn of(document: &Value) -> Self {
        let is_set = |key: &str| document[key] == true;
        let cleared = cleared(document);
        let is_cleared = |name: &str| cleared.iter().any(|entry| entry == name);
        Self([
            json!([
                document["rating"].as_u64().unwrap_or(0),
                is_set("rating_is_explicit"),
                is_cleared("rating")
            ]),
            json!([
                document["flag"],
                is_set("flag_is_explicit"),
                is_cleared("flag")
            ]),
            json!([tags(document, true), false, is_cleared("label")]),
            json!([tags(document, false), false, is_cleared("keywords")]),
        ])
    }

    fn write(&self, index: usize, fields: &mut Map<String, Value>) {
        let [value, explicit, is_cleared] = [0, 1, 2].map(|part| self.0[index][part].clone());
        let name = NAMES[index];
        let document = Value::Object(std::mem::take(fields));
        let mut names = cleared(&document);
        let [mut label, mut keywords] = [true, false].map(|is_label| tags(&document, is_label));
        if let Value::Object(taken) = document {
            *fields = taken;
        }
        if index < 2 {
            set(fields, name, value);
            set(fields, &format!("{name}_is_explicit"), explicit);
        } else {
            let tags = if index == 2 {
                &mut label
            } else {
                &mut keywords
            };
            *tags = value.as_array().cloned().unwrap_or_default();
            label.append(&mut keywords);
            let tags = if label.is_empty() {
                Value::Null
            } else {
                Value::Array(label)
            };
            fields.insert("tags".into(), tags);
        }
        names.retain(|entry| entry != name);
        if is_cleared == true {
            names.push(name.into());
        }
        if names.is_empty() {
            fields.remove("cleared");
        } else {
            fields.insert("cleared".into(), Value::Array(names));
        }
    }
}

/// An unset flag and a false are left out, as the app writes them.
fn set(fields: &mut Map<String, Value>, key: &str, value: Value) {
    if value.is_null() || value == false {
        fields.remove(key);
    } else {
        fields.insert(key.into(), value);
    }
}

/// What one import did to a photo's values.
#[derive(Clone)]
pub(super) struct ValueSwap {
    pub other: Values,
    pub written: Values,
    pub undone: bool,
}

impl ValueSwap {
    pub(super) fn is_change(&self) -> bool {
        self.other != self.written
    }

    /// Puts the other side in, and says whether that changed the file.
    pub(super) fn swap(&mut self, undo: bool, document: &mut Value) -> bool {
        let current = Values::of(document);
        let mut is_changed = false;
        if let Some(fields) = document.as_object_mut() {
            for index in 0..NAMES.len() {
                if self.other.0[index] != self.written.0[index]
                    && current.0[index] == self.written.0[index]
                {
                    self.other.write(index, fields);
                    is_changed = true;
                }
            }
        }
        std::mem::swap(&mut self.other, &mut self.written);
        self.undone = undo;
        is_changed
    }
}
