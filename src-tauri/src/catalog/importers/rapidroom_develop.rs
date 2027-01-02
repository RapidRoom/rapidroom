//! Lightroom edits for "Import from Another App", converted by the same code as
//! RapidRoom's own Lightroom catalog import.

use super::DbCopy;
use crate::decode::image_loader::still_frame;
use crate::integrations::lightroom::catalog::Catalog;
use crate::integrations::lightroom::develop::{copy_id, map_adjustments, read_photo};
use crate::metadata::sidecar::ImageMetadata;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

struct Inner {
    // The catalog closes before the copy's folder is removed.
    catalog: Mutex<(Catalog, DbCopy)>,
    not_transferred: Mutex<BTreeMap<String, usize>>,
}

/// The importer's copy of a Lightroom catalog, kept to read each photo's edit
/// when it is applied.
#[derive(Clone)]
pub struct DevelopCatalog(Arc<Inner>);

impl std::fmt::Debug for DevelopCatalog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DevelopCatalog")
    }
}

impl PartialEq for DevelopCatalog {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

pub(super) fn text_hash(text: &str) -> String {
    blake3::hash(text.as_bytes()).to_hex()[..16].to_string()
}

impl DevelopCatalog {
    /// The name that the Albums menu's import gives to this virtual copy.
    pub(super) fn copy_id(&self, key: &str) -> Option<String> {
        let guard = self
            .0
            .catalog
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        Some(copy_id(&guard.0, key.parse().ok()?))
    }

    pub(super) fn keep(mut copy: DbCopy, path: &Path) -> Option<Self> {
        let connection = copy.conns.pop()?;
        Some(Self(Arc::new(Inner {
            catalog: Mutex::new((Catalog::from_copy(connection, path), copy)),
            not_transferred: Mutex::default(),
        })))
    }

    /// Replaces the photo's untouched or earlier imported adjustments, as the
    /// other import does. What they held (masks, match camera) must not mix with
    /// the new edit.
    pub(super) fn apply(&self, key: &str, source: &Path, metadata: &mut ImageMetadata) -> bool {
        let converted = key
            .parse()
            .map_err(|_| "it has no numeric id".to_string())
            .and_then(|id| {
                let guard = self
                    .0
                    .catalog
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                let catalog = &guard.0;
                let photo = read_photo(catalog, id)?.ok_or("the catalog has no edit for it")?;
                Ok((photo, catalog.path().to_path_buf()))
            })
            .and_then(|((row, as_shot), catalog)| {
                let settings = crate::catalog::index::current_settings();
                let frame = still_frame(source, &settings);
                map_adjustments(&catalog, &row, as_shot, source, frame)
            });
        let converted = match converted {
            Ok(converted) => converted,
            Err(e) => {
                log::warn!(
                    "Could not convert the Lightroom edit of {}: {}",
                    source.display(),
                    e
                );
                self.count("unreadableEdit");
                return false;
            }
        };
        metadata.adjustments = converted.adjustments;
        super::apply::start_from_defaults(&mut metadata.adjustments, source);
        for item in &converted.unsupported {
            // RapidRoom's own lens correction takes the place of Adobe's profile.
            if item != "virtualCopyName" && item != "lensProfile" {
                self.count(item);
            }
        }
        true
    }

    fn count(&self, item: &str) {
        *self
            .0
            .not_transferred
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(item.to_string())
            .or_default() += 1;
    }

    /// Settings that had no counterpart, with the number of photos that use them.
    pub(super) fn not_transferred(&self) -> BTreeMap<String, usize> {
        self.0
            .not_transferred
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}
