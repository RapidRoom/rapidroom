//! What a listing shows after another program changed the files, whichever way it reads them.
use super::*;
use crate::metadata::exif_processing::rating_samples::{sony_arw, xmp_packet};

pub(super) fn sync(on: bool) {
    crate::metadata::xmp::configure(&AppSettings {
        enable_xmp_sync: Some(on),
        ..Default::default()
    });
}

pub(super) struct Folder {
    _catalog: std::sync::MutexGuard<'static, ()>,
    pub dir: tempfile::TempDir,
}

impl Drop for Folder {
    fn drop(&mut self) {
        sync(false);
    }
}

impl Folder {
    pub fn new() -> Self {
        let catalog = index::rapidroom_tests::catalog_guard();
        sync(true);
        Self {
            _catalog: catalog,
            dir: tempfile::tempdir().unwrap(),
        }
    }

    pub fn file(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    pub fn path(&self) -> String {
        self.dir.path().to_string_lossy().into_owned()
    }

    pub fn write(&self, name: &str, text: impl AsRef<[u8]>) {
        fs::write(self.file(name), text).unwrap();
    }

    /// A raw with `stars` set in the camera.
    pub fn raw(&self, name: &str, stars: u8) {
        self.write(name, sony_arw(true, Some(&stars.to_string()), None));
    }

    pub fn xmp(&self, name: &str, stars: u8, label: &str, keyword: &str) {
        let packet = String::from_utf8(xmp_packet(&stars.to_string())).unwrap();
        self.write(
            name,
            packet.replace(
                "/></rdf:RDF>",
                &format!(
                    " xmp:Label=\"{label}\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\"><dc:subject>\
                     <rdf:Bag><rdf:li>{keyword}</rdf:li></rdf:Bag></dc:subject></rdf:Description></rdf:RDF>"
                ),
            ),
        );
    }

    /// Stars, label, first keyword and edited of `name` in the catalog.
    pub fn stored(&self, name: &str) -> (u8, String, String, bool) {
        let files = list_from_index(&self.path(), false, &ListingContext::current()).unwrap();
        let file = files
            .iter()
            .find(|file| file.path.ends_with(name))
            .unwrap_or_else(|| panic!("{name} is not listed"));
        shown(file)
    }

    pub fn refresh(&self) {
        refresh_dir(self.dir.path(), &ListingContext::current()).unwrap();
        index::barrier();
    }
}

pub(super) fn shown(file: &ImageFile) -> (u8, String, String, bool) {
    (
        file.rating,
        file.label.clone().unwrap_or_default(),
        file.keywords
            .first()
            .map(|k| k.join("|"))
            .unwrap_or_default(),
        file.is_edited,
    )
}

fn values(stars: u8, label: &str, keyword: &str) -> (u8, String, String, bool) {
    (stars, label.into(), keyword.into(), false)
}

const RRDATA: &str =
    r#"{"version":1,"rating":5,"tags":["color:blue","user:Kyoto"],"adjustments":null}"#;

#[test]
fn files_changed_outside_the_app_show_the_same_values_as_before() {
    let f = Folder::new();
    for name in ["changed", "unrated", "no_xmp", "no_rrdata", "bare"] {
        f.raw(&format!("{name}.ARW"), 3);
    }
    f.xmp("changed.xmp", 4, "Red", "Hawaii");
    f.xmp("unrated.xmp", 0, "Red", "Hawaii");
    f.xmp("no_xmp.xmp", 4, "Red", "Hawaii");
    f.write("no_rrdata.ARW.rrdata", RRDATA);
    list_from_disk_io(&f.path(), false, &ListingContext::current()).unwrap();
    assert_eq!(f.stored("changed.ARW"), values(4, "red", "Hawaii"));
    // The .xmp has no stars, so the camera's count.
    assert_eq!(f.stored("unrated.ARW"), values(3, "red", "Hawaii"));
    assert_eq!(f.stored("no_rrdata.ARW"), values(5, "blue", "Kyoto"));
    assert_eq!(f.stored("bare.ARW"), values(3, "", ""));

    f.xmp("changed.xmp", 2, "Green", "Kauai");
    fs::remove_file(f.file("no_xmp.xmp")).unwrap();
    fs::remove_file(f.file("no_rrdata.ARW.rrdata")).unwrap();
    f.refresh();
    assert_eq!(f.stored("changed.ARW"), values(2, "green", "Kauai"));
    assert_eq!(f.stored("no_rrdata.ARW"), values(3, "", ""));
    // Label and keywords go with the .xmp; its stars stay, as they did before #632.
    assert_eq!(f.stored("no_xmp.ARW"), values(4, "", ""));
}

#[test]
fn a_changed_xmp_that_another_part_of_the_app_read_first_still_reaches_the_list() {
    let f = Folder::new();
    f.raw("a.ARW", 3);
    f.xmp("a.xmp", 4, "Red", "Hawaii");
    list_from_disk_io(&f.path(), false, &ListingContext::current()).unwrap();
    f.xmp("a.xmp", 0, "Green", "Kauai");
    let raw = f.file("a.ARW");
    crate::metadata::xmp::load_shown(&raw, &get_primary_sidecar_path(&raw), false);
    f.refresh();
    assert_eq!(f.stored("a.ARW"), values(3, "green", "Kauai"));
}

#[test]
fn with_xmp_sync_off_an_xmp_changes_nothing() {
    let f = Folder::new();
    sync(false);
    f.raw("a.ARW", 3);
    f.xmp("a.xmp", 4, "Red", "Hawaii");
    list_from_disk_io(&f.path(), false, &ListingContext::current()).unwrap();
    assert_eq!(f.stored("a.ARW"), values(3, "", ""));
    sync(true);
    f.refresh();
    assert_eq!(f.stored("a.ARW"), values(4, "red", "Hawaii"));
    sync(false);
    f.refresh();
    assert_eq!(f.stored("a.ARW"), values(4, "", ""));
}

/// The first `.rrdata` of a photo whose `.xmp` no listing has read yet.
#[test]
fn a_first_sidecar_takes_over_an_xmp_that_was_never_listed() {
    let f = Folder::new();
    f.raw("a.ARW", 3);
    f.xmp("a.xmp", 4, "Red", "Hawaii");
    let raw = f.file("a.ARW");
    let sidecar = get_primary_sidecar_path(&raw);
    crate::metadata::sidecar::update_sidecar(&sidecar, &raw, |m| m.title = "Waves".into()).unwrap();
    let meta = crate::metadata::sidecar::load_sidecar(&sidecar).meta;
    assert_eq!(
        (meta.rating, meta.label.as_deref(), meta.keywords),
        (4, Some("red"), vec![vec!["Hawaii".to_string()]])
    );
}
