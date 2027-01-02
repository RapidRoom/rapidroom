use crate::library::sidecars::{
    UnsavedPhoto, parse_virtual_path, save_each, update_keyword_metadata_for_paths,
};
use crate::metadata::exif_processing::is_shortened;
use crate::metadata::rapidroom_cleared_texts::{cleared_texts, record_cleared_texts};
use crate::metadata::sidecar::Meta;
use crate::metadata::xmp::try_load_shown;
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

fn present<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

#[derive(Deserialize, Debug, Clone, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct LocationPatch {
    pub sublocation: Option<String>,
    pub city: Option<String>,
    pub state: Option<String>,
    pub country: Option<String>,
    pub country_code: Option<String>,
}

#[derive(Deserialize, Debug, Clone, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct MetaPatch {
    pub title: Option<String>,
    pub caption: Option<String>,
    pub creator: Option<String>,
    pub copyright: Option<String>,
    #[serde(deserialize_with = "present")]
    pub location: Option<Option<LocationPatch>>,
    pub untouched: Vec<String>,
}

fn set_text(value: &Option<String>, target: &mut String) {
    if let Some(value) = value {
        *target = value.trim().to_string();
    }
}

/// A text of the source as the metadata panel shows it.
fn shown(text: &str) -> &str {
    text.trim().trim_matches('"').trim()
}

impl MetaPatch {
    /// The panel has only the start and the end of a long text of the source. An undo that brings
    /// it back empties the own text instead, or exports and the `.xmp` would get the cut one.
    fn without_shortened(&self, exif: Option<&HashMap<String, String>>) -> MetaPatch {
        let mut patch = self.clone();
        for (name, text, key) in [
            ("title", &mut patch.title, "ImageDescription"),
            ("caption", &mut patch.caption, "UserComment"),
            ("creator", &mut patch.creator, "Artist"),
            ("copyright", &mut patch.copyright, "Copyright"),
        ] {
            let source = exif
                .and_then(|exif| exif.get(key))
                .filter(|source| is_shortened(source));
            if source.is_some_and(|source| text.as_deref() == Some(shown(source))) {
                *text = Some(String::new());
                patch.untouched.push(name.to_string());
            }
        }
        patch
    }

    fn apply(&self, meta: &mut Meta) {
        set_text(&self.title, &mut meta.title);
        set_text(&self.caption, &mut meta.caption);
        set_text(&self.creator, &mut meta.creator);
        set_text(&self.copyright, &mut meta.copyright);
        record_cleared_texts(
            meta,
            [
                ("title", &self.title),
                ("caption", &self.caption),
                ("creator", &self.creator),
                ("copyright", &self.copyright),
            ],
            &self.untouched,
        );
        match &self.location {
            Some(Some(patch)) => {
                let mut location = meta.location.take().unwrap_or_default();
                set_text(&patch.sublocation, &mut location.sublocation);
                set_text(&patch.city, &mut location.city);
                set_text(&patch.state, &mut location.state);
                set_text(&patch.country, &mut location.country);
                set_text(&patch.country_code, &mut location.country_code);
                meta.location = (!location.is_empty()).then_some(location);
            }
            Some(None) => meta.location = None,
            None => {}
        }
    }
}

#[tauri::command(async)]
pub fn set_meta_for_paths(
    paths: Vec<String>,
    patch: MetaPatch,
) -> Result<Vec<UnsavedPhoto>, String> {
    update_keyword_metadata_for_paths(&paths, |metadata| {
        patch
            .without_shortened(metadata.exif.as_ref())
            .apply(&mut metadata.meta)
    })
}

#[derive(Debug, Serialize)]
pub struct LoadedMetas {
    pub metas: HashMap<String, Meta>,
    /// The undo of an edit starts from `metas`: these are named, and not taken for empty (#1193).
    pub unread: Vec<UnsavedPhoto>,
}

/// An error when none of the photos can be read.
#[tauri::command]
pub async fn load_meta_for_paths(paths: Vec<String>) -> Result<LoadedMetas, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let metas = Mutex::new(HashMap::new());
        let unread = save_each(&paths, |path| {
            let (source, sidecar) = parse_virtual_path(path);
            let metadata = try_load_shown(&source, &sidecar, false).map_err(|e| e.to_string())?;
            let mut meta = metadata.meta;
            if let Some(exif) = &metadata.exif {
                let cleared = cleared_texts(&meta);
                for (name, field, key) in [
                    ("title", &mut meta.title, "ImageDescription"),
                    ("caption", &mut meta.caption, "UserComment"),
                    ("creator", &mut meta.creator, "Artist"),
                    ("copyright", &mut meta.copyright, "Copyright"),
                ] {
                    if field.is_empty()
                        && cleared.iter().all(|known| known != name)
                        && let Some(value) = exif.get(key)
                    {
                        *field = shown(value).to_string();
                    }
                }
            }
            metas
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(path.clone(), meta);
            Ok(())
        })?;
        let metas = metas.into_inner().unwrap_or_else(PoisonError::into_inner);
        Ok(LoadedMetas { metas, unread })
    })
    .await
    .map_err(|e| e.to_string())?
}
