use crate::library::file_ops;
use crate::library::sidecars::parse_virtual_path;
use crate::library::tagging::COLOR_TAG_PREFIX;
use crate::metadata::sidecar::{
    ImageFlag, ImageMetadata, apply_user_flag, apply_user_rating, get_primary_sidecar_path,
};
use crate::metadata::xmp_dom;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

pub fn extract_xmp_rating(content: &str) -> Option<i8> {
    xmp_dom::metadata(content).rating
}

const XMP_REJECTED_RATING: i8 = -1;

pub fn xmp_rating(metadata: &ImageMetadata) -> String {
    if metadata.flag == Some(ImageFlag::Reject) {
        XMP_REJECTED_RATING.to_string()
    } else {
        metadata.rating.to_string()
    }
}

pub fn xmp_label(tags: &[String]) -> Option<String> {
    tags.iter()
        .rev()
        .find_map(|t| t.strip_prefix(COLOR_TAG_PREFIX))
        .map(|color| {
            let mut c = color.chars();
            match c.next() {
                None => String::new(),
                Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
            }
        })
}

pub fn xmp_subject_bag<S: AsRef<str>>(items: &[S]) -> String {
    let mut bag = String::from("<dc:subject>\n    <rdf:Bag>\n");
    for item in items {
        bag.push_str(&format!("     <rdf:li>{}</rdf:li>\n", item.as_ref()));
    }
    bag.push_str("    </rdf:Bag>\n   </dc:subject>");
    bag
}

pub fn extract_xmp_label(content: &str) -> Option<String> {
    xmp_dom::metadata(content).label
}

pub fn extract_xmp_tags(content: &str) -> Vec<String> {
    xmp_dom::metadata(content).tags
}

pub fn is_xmp_sidecar_path(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("xmp"))
}

fn direct_xmp_path(image_path: &Path) -> Option<PathBuf> {
    ["xmp", "XMP"]
        .into_iter()
        .map(|extension| image_path.with_extension(extension))
        .find(|candidate| candidate.exists())
}

pub fn resolve_xmp_path(image_path: &Path) -> Option<PathBuf> {
    direct_xmp_path(image_path).or_else(|| {
        let parent = image_path.parent()?;
        let image_stem = image_path.file_stem()?;
        fs::read_dir(parent)
            .ok()?
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .find(|candidate| {
                candidate.file_stem() == Some(image_stem) && is_xmp_sidecar_path(candidate)
            })
    })
}

#[derive(Default)]
pub(crate) struct XmpIndex(std::collections::HashMap<PathBuf, PathBuf>);

impl XmpIndex {
    pub(crate) fn insert(&mut self, path: PathBuf) {
        if is_xmp_sidecar_path(&path)
            && let Some(stem) = path.file_stem()
        {
            self.0.entry(path.with_file_name(stem)).or_insert(path);
        }
    }

    pub(crate) fn resolve(&self, image_path: &Path) -> Option<PathBuf> {
        direct_xmp_path(image_path).or_else(|| {
            self.0
                .get(&image_path.with_file_name(image_path.file_stem()?))
                .cloned()
        })
    }
}

pub fn merge_xmp_metadata_fields(content: &str, metadata: &mut ImageMetadata) {
    let xmp_rating = extract_xmp_rating(content);
    if xmp_rating == Some(XMP_REJECTED_RATING) {
        apply_user_flag(metadata, Some(ImageFlag::Reject));
    }
    if let Some(rating) = xmp_rating.and_then(|r| u8::try_from(r).ok()) {
        apply_user_rating(metadata, rating);
    }

    let xmp_label = extract_xmp_label(content);
    let xmp_tags = extract_xmp_tags(content);
    if xmp_label.is_none() && xmp_tags.is_empty() {
        return;
    }

    let mut current_tags = metadata.tags.clone().unwrap_or_default();
    for tag in xmp_tags {
        if !current_tags.contains(&tag) {
            current_tags.push(tag);
        }
    }

    if let Some(label) = xmp_label {
        let label_tag = format!("{}{}", COLOR_TAG_PREFIX, label.to_lowercase());
        if !current_tags.contains(&label_tag) {
            current_tags.retain(|tag| !tag.starts_with(COLOR_TAG_PREFIX));
            current_tags.push(label_tag);
        }
    }

    if !current_tags.is_empty() {
        metadata.tags = Some(current_tags);
    }
}

/// A virtual copy shares the original's .xmp, so the .xmp's xmp:Rating="-1"
/// belongs to the original image only.
fn is_virtual_copy_sidecar(source_path: &Path, sidecar_path: &Path) -> bool {
    parse_virtual_path(&source_path.to_string_lossy()).1 != sidecar_path
}

pub fn sync_metadata_from_xmp(
    source_path: &Path,
    sidecar_path: &Path,
    metadata: &mut ImageMetadata,
) -> bool {
    if is_virtual_copy_sidecar(source_path, sidecar_path) {
        return false;
    }
    let actual_xmp = resolve_xmp_path(source_path);
    sync_metadata_from_resolved_xmp(source_path, sidecar_path, actual_xmp.as_deref(), metadata)
}

pub(crate) fn sync_metadata_from_resolved_xmp(
    source_path: &Path,
    sidecar_path: &Path,
    actual_xmp: Option<&Path>,
    metadata: &mut ImageMetadata,
) -> bool {
    if is_virtual_copy_sidecar(source_path, sidecar_path) {
        return false;
    }

    let mut changed = false;

    if let Some(xmp_file) = actual_xmp
        && let Ok(content) = xmp_dom::read(xmp_file)
    {
        let xmp_rating = extract_xmp_rating(&content);

        if xmp_rating == Some(XMP_REJECTED_RATING)
            && metadata.flag.is_none()
            && !metadata.flag_is_explicit
            && !is_virtual_copy_sidecar(source_path, sidecar_path)
        {
            metadata.flag = Some(ImageFlag::Reject);
            changed = true;
        }

        if metadata.rating == 0
            && !metadata.rating_is_explicit
            && let Some(rating) = xmp_rating.and_then(|r| u8::try_from(r).ok())
            && rating != 0
        {
            metadata.rating = rating;
            changed = true;
        }

        let xmp_label = extract_xmp_label(&content);
        let xmp_tags = extract_xmp_tags(&content);

        let mut current_tags = metadata.tags.clone().unwrap_or_default();
        let original_len = current_tags.len();
        let had_no_tags = metadata.tags.is_none();

        for tag in xmp_tags {
            if !current_tags.contains(&tag) {
                current_tags.push(tag);
            }
        }

        if let Some(label) = xmp_label {
            let label_tag = format!("{}{}", COLOR_TAG_PREFIX, label.to_lowercase());
            if !current_tags.contains(&label_tag) {
                current_tags.retain(|t| !t.starts_with(COLOR_TAG_PREFIX));
                current_tags.push(label_tag);
            }
        }

        if current_tags.len() != original_len || (had_no_tags && !current_tags.is_empty()) {
            metadata.tags = Some(current_tags);
            changed = true;
        }
    }
    changed
}

fn backup_malformed_xmp(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    // Never replace an earlier backup, including one from another process.
    for index in 0..100 {
        let mut name = path.as_os_str().to_os_string();
        name.push(if index == 0 {
            ".bak".into()
        } else {
            format!(".bak.{index}")
        });
        let backup = PathBuf::from(name);
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&backup) {
            Ok(mut file) => {
                if let Err(error) = file.write_all(bytes).and_then(|()| file.sync_all()) {
                    let _ = fs::remove_file(&backup);
                    return Err(error.to_string());
                }
                #[cfg(unix)]
                fs::File::open(
                    path.parent()
                        .filter(|p| !p.as_os_str().is_empty())
                        .unwrap_or(Path::new(".")),
                )
                .and_then(|parent| parent.sync_all())
                .map_err(|e| e.to_string())?;
                return Ok(());
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.to_string()),
        }
    }
    Err("No free XMP backup name".into())
}

static XMP_LOCK: Mutex<()> = Mutex::new(());

pub fn sync_metadata_to_xmp(
    source_path: &Path,
    sidecar_path: &Path,
    metadata: &ImageMetadata,
    create_if_missing: bool,
) {
    if sidecar_path != get_primary_sidecar_path(source_path)
        || file_ops::ensure_card_writable(source_path).is_err()
    {
        return;
    }

    let _xmp = XMP_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let existing = resolve_xmp_path(source_path);
    if existing.is_none() && !create_if_missing {
        return;
    }
    let path = existing
        .clone()
        .unwrap_or_else(|| source_path.with_extension("xmp"));
    if file_ops::ensure_card_writable(&path).is_err() {
        return;
    }
    let bytes = if existing.is_some() {
        match xmp_dom::read_bytes(&path) {
            Ok(bytes) => bytes,
            Err(error) => {
                log::error!("XMP write refused: {}", error);
                return;
            }
        }
    } else {
        xmp_dom::SKELETON.as_bytes().to_vec()
    };
    let parsed = std::str::from_utf8(&bytes).map_err(|e| xmp_dom::Error::Malformed(e.to_string()));
    let validation = parsed.and_then(|content| xmp_dom::validate(content).map(|()| content));
    let content = match validation {
        Ok(content) => content,
        Err(xmp_dom::Error::Unsafe(reason)) => {
            log::error!("XMP write refused: {}", reason);
            return;
        }
        Err(error) => {
            if existing.is_some()
                && let Err(backup_error) = backup_malformed_xmp(&path, &bytes)
            {
                log::error!("XMP repair refused: backup failed: {}", backup_error);
                return;
            }
            log::warn!("{}; original backed up before repair", error);
            xmp_dom::SKELETON
        }
    };
    let rejected = if is_virtual_copy_sidecar(source_path, sidecar_path) {
        extract_xmp_rating(content) == Some(XMP_REJECTED_RATING)
    } else {
        metadata.flag == Some(ImageFlag::Reject)
    };
    let rating = if rejected {
        i16::from(XMP_REJECTED_RATING)
    } else {
        i16::from(metadata.rating)
    };
    let mut label = None;
    let mut tags = Vec::new();
    for tag in metadata.tags.as_deref().unwrap_or_default() {
        if let Some(color) = tag.strip_prefix(COLOR_TAG_PREFIX) {
            let mut chars = color.chars();
            label = Some(chars.next().map_or_else(String::new, |c| {
                c.to_uppercase().collect::<String>() + chars.as_str()
            }));
        } else {
            tags.push(tag.clone());
        }
    }
    match xmp_dom::update(content, rating, label.as_deref(), &tags) {
        Ok(updated) => {
            if updated.as_bytes() != bytes
                && let Err(error) = file_ops::write_file_atomic(&path, updated.as_bytes())
            {
                log::error!("Failed to write XMP: {}", error);
            }
        }
        Err(error) => log::error!("XMP write refused: {}", error),
    }
}

#[cfg(test)]
mod xmp_safety_tests {
    use super::*;
    use crate::library::file_ops::card_mode_test_support::{CardMode, folders, snapshot};

    fn write_metadata(path: &Path) {
        let metadata = ImageMetadata {
            rating: 3,
            tags: Some(vec![
                "family & <friends>".into(),
                format!("{COLOR_TAG_PREFIX}red"),
            ]),
            ..Default::default()
        };
        sync_metadata_to_xmp(path, &path.with_extension("arw.rrdata"), &metadata, true);
    }

    #[test]
    fn backs_up_malformed_bytes_before_repair_without_replacing_old_backup() {
        let _card = CardMode::off();
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("sample.arw");
        let xmp = raw.with_extension("xmp");
        let broken = b"<rdf:Description xmp:Rating='2'><broken>";
        fs::write(&xmp, broken).unwrap();
        fs::write(dir.path().join("sample.xmp.bak"), "previous").unwrap();
        write_metadata(&raw);
        assert_eq!(
            fs::read(dir.path().join("sample.xmp.bak.1")).unwrap(),
            broken
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("sample.xmp.bak")).unwrap(),
            "previous"
        );
        let content = xmp_dom::read(&xmp).unwrap();
        assert_eq!(extract_xmp_rating(&content), Some(3));
        assert!(extract_xmp_tags(&content).contains(&"family & <friends>".into()));
    }

    #[test]
    fn unsafe_sidecars_are_never_overwritten_or_backed_up() {
        let _card = CardMode::off();
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("sample.arw");
        let xmp = raw.with_extension("xmp");
        for unsafe_xmp in [
            "<!DOCTYPE",
            "<!DOCTYPE a><a/>",
            &format!("{}{}", "<a>".repeat(65), "</a>".repeat(65)),
        ] {
            fs::write(&xmp, unsafe_xmp).unwrap();
            write_metadata(&raw);
            assert_eq!(fs::read_to_string(&xmp).unwrap(), unsafe_xmp);
            assert!(!dir.path().join("sample.xmp.bak").exists());
        }
        fs::File::create(&xmp)
            .unwrap()
            .set_len(xmp_dom::MAX_BYTES as u64 + 1)
            .unwrap();
        write_metadata(&raw);
        assert_eq!(
            fs::metadata(&xmp).unwrap().len(),
            xmp_dom::MAX_BYTES as u64 + 1
        );
        assert!(!dir.path().join("sample.xmp.bak").exists());
    }

    #[test]
    fn failed_backup_keeps_malformed_original() {
        let _card = CardMode::off();
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("sample.arw");
        let xmp = raw.with_extension("xmp");
        fs::write(&xmp, "<broken>").unwrap();
        for index in 0..100 {
            fs::write(
                dir.path().join(if index == 0 {
                    "sample.xmp.bak".into()
                } else {
                    format!("sample.xmp.bak.{index}")
                }),
                "existing backup",
            )
            .unwrap();
        }
        write_metadata(&raw);
        assert_eq!(fs::read_to_string(&xmp).unwrap(), "<broken>");
    }

    fn rated(rating: u8) -> ImageMetadata {
        ImageMetadata {
            rating,
            ..Default::default()
        }
    }

    #[test]
    fn xmp_write_back_refuses_the_card() {
        let f = folders();
        {
            let _mode = CardMode::on(&f.card);
            let before = snapshot(&f.card);
            sync_metadata_to_xmp(
                &f.dcim.join("IMG_0001.jpg"),
                &f.dcim.join("IMG_0001.jpg.rrdata"),
                &rated(5),
                true,
            );
            assert_eq!(snapshot(&f.card), before);
        }
        let _mode = CardMode::off();
        sync_metadata_to_xmp(
            &f.library.join("IMG_0001.jpg"),
            &f.library.join("IMG_0001.jpg.rrdata"),
            &rated(5),
            true,
        );
        let xmp = fs::read_to_string(f.library.join("IMG_0001.xmp")).unwrap();
        assert!(xmp.contains("xmp:Rating=\"5\""));
    }

    #[test]
    fn creating_a_missing_xmp_refuses_the_card() {
        let f = folders();
        fs::remove_file(f.dcim.join("IMG_0001.xmp")).unwrap();
        fs::remove_file(f.library.join("IMG_0001.xmp")).unwrap();
        {
            let _mode = CardMode::on(&f.card);
            let before = snapshot(&f.card);
            sync_metadata_to_xmp(
                &f.dcim.join("IMG_0001.jpg"),
                &f.dcim.join("IMG_0001.jpg.rrdata"),
                &rated(4),
                true,
            );
            assert_eq!(snapshot(&f.card), before);
        }
        let _mode = CardMode::off();
        sync_metadata_to_xmp(
            &f.library.join("IMG_0001.jpg"),
            &f.library.join("IMG_0001.jpg.rrdata"),
            &rated(4),
            true,
        );
        assert_eq!(
            extract_xmp_rating(&fs::read_to_string(f.library.join("IMG_0001.xmp")).unwrap()),
            Some(4)
        );
    }
}

#[cfg(test)]
mod index_tests {
    use super::*;

    #[test]
    fn listing_xmp_index_preserves_lookup_order_and_folder_scope() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("nested");
        fs::create_dir(&nested).unwrap();
        for name in [
            "both.xmp",
            "both.XMP",
            "upper.XMP",
            "upper.Xmp",
            "mixed.xMp",
            "mixed.Xmp",
            "nested/mixed.XMp",
        ] {
            fs::write(dir.path().join(name), "").unwrap();
        }
        let mut index = XmpIndex::default();
        for folder in [dir.path(), &nested] {
            for entry in fs::read_dir(folder).unwrap() {
                index.insert(entry.unwrap().path());
            }
        }
        for name in [
            "both.raw",
            "upper.raw",
            "mixed.raw",
            "nested/mixed.raw",
            "absent.raw",
            "MIXED.raw",
        ] {
            let path = dir.path().join(name);
            assert_eq!(index.resolve(&path), resolve_xmp_path(&path), "{name}");
        }

        // A listing snapshot still resolves mixed-case entries without a directory read.
        let image = nested.join("mixed.raw");
        fs::rename(&nested, dir.path().join("renamed")).unwrap();
        assert_eq!(index.resolve(&image), Some(nested.join("mixed.XMp")));
    }
}
