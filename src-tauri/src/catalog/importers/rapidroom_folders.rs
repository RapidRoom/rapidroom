//! Folders of a catalog that are somewhere else on this computer: the catalog
//! comes from Windows or a Mac, or a drive has another name now. The import
//! window asks for them and the settings keep the answers.

use super::{ImportSource, native_path};
use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CatalogFolder {
    /// As the catalog names it, the key in the settings.
    pub catalog_path: String,
    pub path: String,
    pub found: bool,
    /// Changes made here don't go back to the other app.
    pub relinked: bool,
    pub photos: usize,
}

fn names(path: &str) -> Vec<&str> {
    path.split(['/', '\\'])
        .filter(|name| !name.is_empty())
        .collect()
}

fn starts_with(path: &[&str], start: &[&str]) -> bool {
    path.len() >= start.len()
        && path
            .iter()
            .zip(start)
            .all(|(a, b)| a.to_lowercase() == b.to_lowercase())
}

/// Where the choice of `to` for `from` puts `wanted`, with the number of names
/// that led there. With `D:\Photos\2024` at `/mnt/nas/Photos/2024`, `D:\Photos`
/// is at `/mnt/nas/Photos`, and so are the other years.
fn carried_over(wanted: &[&str], from: &[&str], to: &Path) -> Option<(usize, PathBuf)> {
    let mut from = from.to_vec();
    let mut to = to.to_path_buf();
    loop {
        if starts_with(wanted, &from) {
            let rest = &wanted[from.len()..];
            if rest.contains(&"..") {
                return None;
            }
            return Some((from.len(), to.join(rest.iter().collect::<PathBuf>())));
        }
        let same = matches!((from.last(), to.file_name()), (Some(from), Some(to))
            if from.to_lowercase() == to.to_string_lossy().to_lowercase());
        if !same || from.len() == 1 {
            return None;
        }
        from.pop();
        to.pop();
    }
}

fn moved_to(catalog_path: &str, path: &str, chosen: &HashMap<String, String>) -> Option<PathBuf> {
    let wanted = native_path(catalog_path);
    let exact = chosen
        .iter()
        .find(|(from, _)| native_path(from) == wanted)
        .map(|(_, to)| PathBuf::from(to))
        .filter(|to| to.is_dir());
    if exact.is_some() || Path::new(path).is_dir() {
        return exact;
    }
    let mut candidates: Vec<(usize, PathBuf)> = chosen
        .iter()
        .filter_map(|(from, to)| {
            carried_over(&names(&wanted), &names(&native_path(from)), Path::new(to))
        })
        .collect();
    // The closest choice first, and always in the same order.
    candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    candidates
        .into_iter()
        .map(|(_, path)| path)
        .find(|path| path.is_dir())
}

fn catalog_path<'a>(source: &'a ImportSource, key: &str, path: &'a str) -> &'a str {
    source.catalog_paths.get(key).map_or(path, String::as_str)
}

pub(super) fn relocate(source: &mut ImportSource, chosen: &HashMap<String, String>) {
    for index in 0..source.roots.len() {
        let root = &source.roots[index];
        let known = catalog_path(source, &root.key, &root.path).to_string();
        if let Some(path) = moved_to(&known, &root.path, chosen) {
            if path != Path::new(&root.path) {
                source.relinked.insert(root.key.clone());
            }
            source.catalog_paths.insert(root.key.clone(), known);
            source.roots[index].path = path.to_string_lossy().into_owned();
        }
    }
}

/// The folders the import window can ask for: those not found, and those
/// found somewhere else than the catalog says.
pub(super) fn to_relink(source: &ImportSource) -> Vec<CatalogFolder> {
    let mut photos: HashMap<&str, usize> = HashMap::new();
    for image in &source.images {
        *photos.entry(&image.root_key).or_default() += 1;
    }
    source
        .roots
        .iter()
        .map(|root| CatalogFolder {
            catalog_path: catalog_path(source, &root.key, &root.path).to_string(),
            path: root.path.clone(),
            found: Path::new(&root.path).is_dir(),
            relinked: source.relinked.contains(&root.key),
            photos: photos.get(root.key.as_str()).copied().unwrap_or_default(),
        })
        .filter(|folder| !folder.found || native_path(&folder.catalog_path) != folder.path)
        .collect()
}

#[cfg(test)]
#[path = "rapidroom_folders_tests.rs"]
mod tests;
