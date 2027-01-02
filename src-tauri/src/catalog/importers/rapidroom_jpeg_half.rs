//! The JPEG of a RAW+JPEG pair (#1365). Lightroom knows the two as one photo and renames both, so its
//! catalog has no row for the JPEG, which can have stars and an edit of its own here. To follow it
//! like the others, an import notes it under the key of its RAW.

use super::*;
use crate::decode::formats::is_raw_file;

const ENDING: &str = "+jpeg";

pub(super) fn is_jpeg(key: &str) -> bool {
    key.ends_with(ENDING)
}

/// The key that the catalog knows.
pub(super) fn in_catalog(key: &str) -> &str {
    key.strip_suffix(ENDING).unwrap_or(key)
}

pub(super) fn is_jpeg_file(path: &Path) -> bool {
    let ending = path.extension().unwrap_or_default();
    ending.eq_ignore_ascii_case("jpg") || ending.eq_ignore_ascii_case("jpeg")
}

/// The JPEGs in the folders of these photos, by their path without the ending.
fn jpegs_near<'a>(photos: impl Iterator<Item = &'a Path>) -> HashMap<PathBuf, PathBuf> {
    let folders: HashSet<&Path> = photos.filter_map(Path::parent).collect();
    let files = folders.into_par_iter().flat_map_iter(|folder| {
        let files = std::fs::read_dir(folder).into_iter().flatten().flatten();
        files.map(|file| file.path())
    });
    files
        .filter(|path| is_jpeg_file(path))
        .map(|path| (path.with_extension(""), path))
        .collect()
}

/// Of the JPEGs that are separate photos in the catalog: the path in lower case, and the key.
fn own_rows(source: &ImportSource, roots: &HashMap<String, PathBuf>) -> HashMap<String, String> {
    let originals = source.images.iter().filter(|i| i.master_key.is_none());
    originals
        .filter(|image| is_jpeg_file(Path::new(&image.rel_path)))
        .filter_map(|image| Some((name_of(image, roots)?.to_lowercase(), image.key.clone())))
        .collect()
}

/// The JPEGs of the RAWs that have another name than in the last import. Also the photos of the
/// catalog that were such a JPEG until then: each is one photo, not two.
pub(super) fn renamed(
    source: &ImportSource,
    roots: &HashMap<String, PathBuf>,
    base: &mut Base,
) -> (Vec<SourceImage>, HashSet<String>) {
    let place = |base: &Base, key: &str| Some(PathBuf::from(&base.images.get(key)?.entity));
    let mut raws = Vec::new();
    for raw in source.images.iter().filter(|i| i.master_key.is_none()) {
        let Some(name) = name_of(raw, roots).map(PathBuf::from) else {
            continue;
        };
        let key = format!("{}{ENDING}", raw.key);
        let noted = place(base, &key);
        let is_left = |jpeg: &PathBuf| jpeg.with_extension("") != name.with_extension("");
        if is_raw_file(&name)
            && (place(base, &raw.key).as_ref() != Some(&name)
                || noted.as_ref().is_some_and(is_left))
        {
            raws.push((raw, name, key, noted));
        }
    }
    let near = jpegs_near(raws.iter().map(|(_, name, ..)| name.as_path()));
    let own = own_rows(source, roots);
    let (mut jpegs, mut separate, mut taken) = (Vec::new(), HashSet::new(), HashSet::new());
    for (raw, name, key, noted) in raws {
        let found = near.get(&name.with_extension("")).cloned();
        let named = || Some(name.with_extension(noted.as_ref()?.extension()?));
        let Some(jpeg) = found.or_else(named) else {
            continue;
        };
        if let Some(row) = own.get(&jpeg.to_string_lossy().to_lowercase()) {
            if noted.is_none() || base.images.contains_key(row) {
                continue;
            }
            separate.insert(row.clone());
        }
        let ending = jpeg.extension().unwrap_or_default().to_os_string();
        // A RAW and its DNG have the same JPEG.
        if !taken.insert(jpeg) {
            continue;
        }
        // The last import was by an older version, or did not see the JPEG.
        if noted.is_none()
            && let Some(old) = place(base, &raw.key)
        {
            let entity = old.with_extension(&ending).to_string_lossy().into_owned();
            let value = PhotoBase::default();
            base.images.insert(key.clone(), Row { entity, value });
        }
        let rel_path = Path::new(&raw.rel_path).with_extension(&ending);
        jpegs.push(SourceImage {
            key,
            root_key: raw.root_key.clone(),
            rel_path: rel_path.to_string_lossy().into_owned(),
            ..SourceImage::default()
        });
    }
    (jpegs, separate)
}

/// Where the last import saw these JPEGs.
pub(super) fn places<'a>(jpegs: &[SourceImage], base: &'a Base) -> impl Iterator<Item = &'a Path> {
    let rows = jpegs.iter().filter_map(|jpeg| base.images.get(&jpeg.key));
    rows.map(|row| Path::new(&row.entity))
}

pub(super) struct Jpeg {
    pub key: String,
    pub path: PathBuf,
    /// The name that the catalog gives it with its RAW.
    pub named: Option<String>,
}

/// Where the JPEGs are after an import. `names` are those in the catalog.
pub(super) fn beside(done: &[Done], names: &HashMap<&str, String>) -> Vec<Jpeg> {
    let originals = || done.iter().filter(|i| Path::new(&i.record) == i.path);
    let rows = names.values().chain(originals().map(|item| &item.record));
    let mut taken: HashSet<String> = rows
        .filter(|path| is_jpeg_file(Path::new(path)))
        .map(|path| path.to_lowercase())
        .collect();
    let mut raws: Vec<&Done> = originals().filter(|i| is_raw_file(&i.path)).collect();
    // An import can have taken two photos for one file. It is that of the one with this name.
    raws.sort_by_key(|item| names.get(item.key.as_str()) != Some(&item.record));
    let near = jpegs_near(raws.iter().map(|item| item.path.as_path()));
    let jpeg = |item: &Done| {
        let path = near.get(&item.path.with_extension(""))?.clone();
        let name = |raw: &String| Path::new(raw).with_extension(path.extension()?).into();
        let named = names.get(item.key.as_str()).and_then(name);
        let named = named.map(|name: PathBuf| name.to_string_lossy().into_owned());
        let key = format!("{}{ENDING}", item.key);
        let is_free = taken.insert(path.to_string_lossy().to_lowercase());
        is_free.then_some(Jpeg { key, path, named })
    };
    raws.into_iter().filter_map(jpeg).collect()
}
