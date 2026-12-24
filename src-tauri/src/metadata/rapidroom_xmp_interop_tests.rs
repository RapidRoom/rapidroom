use super::*;
use crate::library::file_ops::card_mode_test_support::CardMode;

/// As Lightroom Classic writes a raw's sidecar: `Places > Europe > Paris`
/// and `Animals > dog` (synonym `canine`) with "export containing keywords",
/// a flat `beach`, three stars, a red label and develop settings.
const LIGHTROOM: &str = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/" x:xmptk="Adobe XMP Core 7.0-c000 1.000000, 0000/00/00-00:00:00        ">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about=""
    xmlns:xmp="http://ns.adobe.com/xap/1.0/"
    xmlns:tiff="http://ns.adobe.com/tiff/1.0/"
    xmlns:dc="http://purl.org/dc/elements/1.1/"
    xmlns:lr="http://ns.adobe.com/lightroom/1.0/"
    xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/"
   xmp:ModifyDate="2026-11-02T10:15:07.12-10:00"
   xmp:Rating="3"
   xmp:Label="Red"
   tiff:Orientation="1"
   crs:Version="17.0"
   crs:ProcessVersion="15.4"
   crs:Exposure2012="+0.35">
   <dc:subject>
    <rdf:Bag>
     <rdf:li>Paris</rdf:li>
     <rdf:li>Europe</rdf:li>
     <rdf:li>Places</rdf:li>
     <rdf:li>beach</rdf:li>
     <rdf:li>dog</rdf:li>
     <rdf:li>Animals</rdf:li>
     <rdf:li>canine</rdf:li>
    </rdf:Bag>
   </dc:subject>
   <lr:hierarchicalSubject>
    <rdf:Bag>
     <rdf:li>Places|Europe|Paris</rdf:li>
     <rdf:li>beach</rdf:li>
     <rdf:li>Animals|dog</rdf:li>
    </rdf:Bag>
   </lr:hierarchicalSubject>
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>
"#;

/// As darktable 4/5 writes `IMG_0001.ARW.xmp`: its internal tag
/// `darktable|format|arw` (whose names it also puts in `dc:subject`),
/// `Places > Paris`, a flat `sunset`, green and blue labels, two stars,
/// and an (empty) edit history.
const DARKTABLE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/" x:xmptk="XMP Core 4.4.0-Exiv2">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about=""
    xmlns:exif="http://ns.adobe.com/exif/1.0/"
    xmlns:xmp="http://ns.adobe.com/xap/1.0/"
    xmlns:xmpMM="http://ns.adobe.com/xap/1.0/mm/"
    xmlns:darktable="http://darktable.sf.net/"
    xmlns:dc="http://purl.org/dc/elements/1.1/"
    xmlns:lr="http://ns.adobe.com/lightroom/1.0/"
   exif:DateTimeOriginal="2026:11:02 10:15:07.000"
   xmp:Rating="2"
   xmpMM:DerivedFrom="IMG_0001.ARW"
   darktable:import_timestamp="63889000000000000"
   darktable:change_timestamp="-1"
   darktable:export_timestamp="-1"
   darktable:print_timestamp="-1"
   darktable:xmp_version="5"
   darktable:raw_params="0"
   darktable:auto_presets_applied="1"
   darktable:history_end="0"
   darktable:iop_order_version="5">
   <darktable:colorlabels>
    <rdf:Seq>
     <rdf:li>2</rdf:li>
     <rdf:li>3</rdf:li>
    </rdf:Seq>
   </darktable:colorlabels>
   <darktable:masks_history>
    <rdf:Seq/>
   </darktable:masks_history>
   <darktable:history>
    <rdf:Seq/>
   </darktable:history>
   <dc:subject>
    <rdf:Bag>
     <rdf:li>darktable</rdf:li>
     <rdf:li>format</rdf:li>
     <rdf:li>arw</rdf:li>
     <rdf:li>Paris</rdf:li>
     <rdf:li>Places</rdf:li>
     <rdf:li>sunset</rdf:li>
    </rdf:Bag>
   </dc:subject>
   <lr:hierarchicalSubject>
    <rdf:Bag>
     <rdf:li>darktable|format|arw</rdf:li>
     <rdf:li>Places|Paris</rdf:li>
     <rdf:li>sunset</rdf:li>
    </rdf:Bag>
   </lr:hierarchicalSubject>
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>
"#;

struct Policy;
impl Policy {
    fn set(darktable_names: bool, newest_wins: bool) -> Self {
        TEST_POLICY.with(|p| {
            p.set(Some(XmpPolicy {
                darktable_names,
                newest_wins,
            }))
        });
        Self
    }
}
impl Drop for Policy {
    fn drop(&mut self) {
        TEST_POLICY.with(|p| p.set(None));
    }
}

struct Photo {
    _dir: tempfile::TempDir,
    raw: PathBuf,
    sidecar: PathBuf,
}

fn photo() -> Photo {
    let dir = tempfile::tempdir().unwrap();
    let raw = dir.path().join("IMG_0001.ARW");
    fs::write(&raw, b"raw").unwrap();
    let sidecar = get_primary_sidecar_path(&raw);
    Photo {
        _dir: dir,
        raw,
        sidecar,
    }
}

impl Photo {
    fn adobe(&self) -> PathBuf {
        self.raw.with_extension("xmp")
    }
    fn darktable(&self) -> PathBuf {
        PathBuf::from(format!("{}.xmp", self.raw.display()))
    }
    /// Listing: load the `.rrdata`, merge the XMP, save if anything changed.
    fn load(&self) -> ImageMetadata {
        let mut metadata = crate::metadata::sidecar::load_sidecar_unlocked(&self.sidecar);
        if sync_metadata_from_xmp(&self.raw, &self.sidecar, &mut metadata) {
            self.save(&metadata);
        }
        metadata
    }
    /// Notes cleared fields, as every RapidRoom updater does.
    fn save(&self, metadata: &ImageMetadata) {
        let before = crate::metadata::sidecar::load_sidecar_unlocked(&self.sidecar);
        let mut metadata = metadata.clone();
        crate::metadata::xmp::mark_cleared(&before.meta, &mut metadata.meta);
        fs::write(&self.sidecar, serde_json::to_vec_pretty(&metadata).unwrap()).unwrap();
    }
    /// An ordinary RapidRoom save followed by its XMP sync.
    fn write(&self, metadata: &ImageMetadata) {
        self.save(metadata);
        sync_metadata_to_xmp(&self.raw, &self.sidecar, metadata, true);
    }
    /// Tag add/remove: import, edit, save, then write with the removal.
    fn edit_tags(&self, removed: Option<&str>, edit: impl Fn(&mut Vec<String>)) {
        let mut metadata = crate::metadata::sidecar::load_sidecar_unlocked(&self.sidecar);
        let mut tags = metadata.legacy_tags().unwrap_or_default();
        import_xmp_subjects(&self.raw, &self.sidecar, &mut tags, &mut metadata);
        edit(&mut tags);
        metadata.set_legacy_tags(tags);
        self.save(&metadata);
        sync_xmp_retaining_subjects(
            &self.raw,
            &self.sidecar,
            &metadata,
            true,
            XmpCullingUpdate::Preserve,
            |tag| Some(tag) != removed,
        );
    }
}

fn tags(metadata: &ImageMetadata) -> Vec<String> {
    let mut tags: Vec<_> = metadata.legacy_tags().unwrap_or_default();
    tags.sort_unstable();
    tags
}

fn sorted(mut items: Vec<String>) -> Vec<String> {
    items.sort_unstable();
    items
}

fn at(path: &Path, seconds: i64) {
    std::fs::set_times(
        path,
        std::fs::FileTimes::new().set_modified(
            std::time::UNIX_EPOCH
                + std::time::Duration::from_secs((1_800_000_000 + seconds) as u64),
        ),
    )
    .unwrap();
}

#[test]
fn lightroom_round_trip_keeps_hierarchy_and_is_a_fixed_point() {
    let _card = CardMode::off();
    let _policy = Policy::set(false, false);
    let p = photo();
    fs::write(p.adobe(), LIGHTROOM).unwrap();

    let metadata = p.load();
    assert_eq!(
        tags(&metadata),
        [
            "color:red",
            "user:Animals|dog",
            "user:Places|Europe|Paris",
            "user:beach",
            "user:canine",
        ]
    );
    assert_eq!(metadata.rating, 3);

    p.write(&metadata);
    let first = fs::read_to_string(p.adobe()).unwrap();
    let (before, after) = (xmp_dom::metadata(LIGHTROOM), xmp_dom::metadata(&first));
    assert_eq!(sorted(after.tags.clone()), sorted(before.tags));
    assert_eq!(after.hierarchy, before.hierarchy);
    assert_eq!(
        (after.rating, after.label.as_deref()),
        (Some(3), Some("Red"))
    );
    assert!(first.contains(r#"crs:Exposure2012="+0.35""#));
    assert!(!first.contains("user:"));

    // Lightroom → RapidRoom → Lightroom again changes nothing.
    let again = p.load();
    assert_eq!(tags(&again), tags(&metadata));
    p.write(&again);
    assert_eq!(fs::read_to_string(p.adobe()).unwrap(), first);
    let mut imported = ImageMetadata::default();
    merge_xmp_metadata_fields(&first, &mut imported);
    assert_eq!(tags(&imported), tags(&metadata));
}

#[test]
fn darktable_round_trip_keeps_labels_internal_tags_and_name() {
    let _card = CardMode::off();
    let _policy = Policy::set(false, false);
    let p = photo();
    fs::write(p.darktable(), DARKTABLE).unwrap();

    let metadata = p.load();
    // Main imported darktable's `darktable`, `format` and `arw` as keywords.
    assert_eq!(
        tags(&metadata),
        ["color:green", "user:Places|Paris", "user:sunset"]
    );
    assert_eq!(metadata.rating, 2);

    p.write(&metadata);
    assert!(!p.adobe().exists(), "no second sidecar");
    let first = fs::read_to_string(p.darktable()).unwrap();
    let (before, after) = (xmp_dom::metadata(DARKTABLE), xmp_dom::metadata(&first));
    assert_eq!(after.tags, before.tags);
    assert_eq!(after.hierarchy, before.hierarchy);
    assert_eq!(after.color_labels, Some(vec![2, 3]));
    assert_eq!(after.rating, Some(2));
    assert!(first.contains("<darktable:history>"));
    assert!(first.contains(r#"darktable:xmp_version="5""#));

    let again = p.load();
    assert_eq!(tags(&again), tags(&metadata));
    p.write(&again);
    assert_eq!(fs::read_to_string(p.darktable()).unwrap(), first);
}

#[test]
fn darktable_labels_follow_rapidroom_label_changes_only() {
    let _catalog = crate::catalog::index::rapidroom_tests::catalog_guard();
    let _card = CardMode::off();
    let _policy = Policy::set(false, false);
    let p = photo();
    // A stale `xmp:Label` left in a darktable packet is not its label.
    fs::write(
        p.darktable(),
        DARKTABLE.replace(r#"xmp:Rating="2""#, r#"xmp:Rating="2" xmp:Label="Red""#),
    )
    .unwrap();
    let mut metadata = p.load();
    assert!(tags(&metadata).contains(&"color:green".to_string()));

    let mut set_label = |label: Option<&str>| {
        let mut tags = metadata.legacy_tags().unwrap_or_default();
        apply_label(&mut tags, label);
        metadata.set_legacy_tags(tags);
        p.write(&metadata);
        xmp_dom::metadata(&fs::read_to_string(p.darktable()).unwrap())
    };
    // Green (shown) and blue: red replaces green and blue stays.
    let red = set_label(Some("Red"));
    assert_eq!(red.color_labels, Some(vec![0, 3]));
    assert_eq!(packet_label(&red).as_deref(), Some("Red"));
    let blue = set_label(Some("Blue"));
    assert_eq!(blue.color_labels, Some(vec![3]));
    assert_eq!(packet_label(&blue).as_deref(), Some("Blue"));
    let none = set_label(None);
    assert_eq!(none.color_labels, None);
    assert_eq!(packet_label(&none), None);
    assert!(tags(&p.load()).iter().all(|t| !t.starts_with("color:")));
}

#[test]
fn hierarchical_keyword_edits_keep_lightroom_names_consistent() {
    let _card = CardMode::off();
    let _policy = Policy::set(false, false);
    let p = photo();
    fs::write(p.adobe(), LIGHTROOM).unwrap();
    p.load();

    p.edit_tags(Some("user:Places|Europe|Paris"), |tags| {
        tags.retain(|t| t != "user:Places|Europe|Paris")
    });
    let packet = xmp_dom::metadata(&fs::read_to_string(p.adobe()).unwrap());
    assert_eq!(packet.hierarchy, ["beach", "Animals|dog"]);
    assert_eq!(packet.tags, ["beach", "dog", "Animals", "canine"]);

    p.edit_tags(None, |tags| {
        tags.push("user:Trips|2026|Hawaii".into());
        tags.push("user:dog".into());
    });
    let packet = xmp_dom::metadata(&fs::read_to_string(p.adobe()).unwrap());
    assert_eq!(
        packet.hierarchy,
        ["beach", "Animals|dog", "Trips|2026|Hawaii", "dog"]
    );
    assert_eq!(
        packet.tags,
        [
            "beach", "dog", "Animals", "canine", "Trips", "2026", "Hawaii"
        ]
    );
    let reloaded = p.load();
    assert_eq!(
        tags(&reloaded),
        [
            "color:red",
            "user:Animals|dog",
            "user:Trips|2026|Hawaii",
            "user:beach",
            "user:canine",
            "user:dog",
        ]
    );

    // Removing the path keeps `dog`, now a keyword of its own.
    p.edit_tags(Some("user:Animals|dog"), |tags| {
        tags.retain(|t| t != "user:Animals|dog")
    });
    let packet = xmp_dom::metadata(&fs::read_to_string(p.adobe()).unwrap());
    assert_eq!(packet.hierarchy, ["beach", "Trips|2026|Hawaii", "dog"]);
    assert_eq!(
        packet.tags,
        ["beach", "dog", "canine", "Trips", "2026", "Hawaii"]
    );
}

#[test]
fn new_sidecar_gets_a_hierarchy_and_the_chosen_name() {
    let _card = CardMode::off();
    let _policy = Policy::set(true, false);
    let p = photo();
    let metadata = ImageMetadata {
        meta: crate::metadata::sidecar::Meta {
            rating: 4,
            rating_is_explicit: true,
            ..crate::metadata::sidecar::Meta::from_tags(vec![
                "user:Places|Europe|Paris".into(),
                "user:beach".into(),
                "ai-only".into(),
                "color:purple".into(),
            ])
        },
        ..Default::default()
    };
    p.write(&metadata);
    assert!(!p.adobe().exists());
    let packet = xmp_dom::metadata(&fs::read_to_string(p.darktable()).unwrap());
    assert_eq!(packet.tags, ["Places", "Europe", "Paris", "beach"]);
    assert_eq!(packet.hierarchy, ["Places|Europe|Paris", "beach"]);
    assert_eq!(packet.label.as_deref(), Some("Purple"));
    let mut fresh = ImageMetadata::default();
    merge_xmp_metadata_fields(&fs::read_to_string(p.darktable()).unwrap(), &mut fresh);
    assert_eq!(
        tags(&fresh),
        ["color:purple", "user:Places|Europe|Paris", "user:beach"]
    );
}

#[test]
fn the_newest_of_two_sidecar_names_is_read_and_written() {
    let _card = CardMode::off();
    let p = photo();
    fs::write(p.adobe(), LIGHTROOM).unwrap();
    fs::write(p.darktable(), DARKTABLE).unwrap();
    at(&p.adobe(), 10);
    at(&p.darktable(), 20);
    let _policy = Policy::set(false, false);
    assert_eq!(resolve_xmp_path(&p.raw), Some(p.darktable()));
    at(&p.adobe(), 30);
    assert_eq!(resolve_xmp_path(&p.raw), Some(p.adobe()));
    // Equal times: the name chosen in Settings.
    at(&p.darktable(), 30);
    assert_eq!(resolve_xmp_path(&p.raw), Some(p.adobe()));
    drop(_policy);
    let _policy = Policy::set(true, false);
    assert_eq!(resolve_xmp_path(&p.raw), Some(p.darktable()));

    p.write(&ImageMetadata {
        meta: crate::metadata::sidecar::Meta {
            rating: 5,
            rating_is_explicit: true,
            ..Default::default()
        },
        ..Default::default()
    });
    assert_eq!(fs::read_to_string(p.adobe()).unwrap(), LIGHTROOM);
    assert_eq!(
        xmp_dom::metadata(&fs::read_to_string(p.darktable()).unwrap()).rating,
        Some(5)
    );
}

#[test]
fn lightroom_240_pair_with_hierarchy_stays_one_keyword_and_removes_cleanly() {
    let _card = CardMode::off();
    let _policy = Policy::set(false, false);
    let p = photo();
    // Lightroom re-saved a 2.4.0 pair: `user:beach` in both lists.
    let packet = xmp_dom::ADOBE_USER_BEACH_PACKET.replace(
            "</dc:subject>",
            "</dc:subject><lr:hierarchicalSubject xmlns:lr=\"http://ns.adobe.com/lightroom/1.0/\"><rdf:Bag><rdf:li>user:beach</rdf:li></rdf:Bag></lr:hierarchicalSubject>",
        );
    fs::write(p.adobe(), &packet).unwrap();
    p.save(&ImageMetadata {
        meta: crate::metadata::sidecar::Meta {
            ..crate::metadata::sidecar::Meta::from_tags(vec!["user:beach".into()])
        },
        ..Default::default()
    });
    assert_eq!(tags(&p.load()), ["user:beach"]);
    p.write(&p.load());
    let written = xmp_dom::metadata(&fs::read_to_string(p.adobe()).unwrap());
    assert_eq!(written.tags, ["user:beach"]);
    assert_eq!(written.hierarchy, ["user:beach"]);
    assert_eq!(tags(&p.load()), ["user:beach"]);

    p.edit_tags(Some("user:beach"), |tags| {
        tags.retain(|t| t != "user:beach")
    });
    let written = xmp_dom::metadata(&fs::read_to_string(p.adobe()).unwrap());
    assert!(written.tags.is_empty());
    assert!(written.hierarchy.is_empty());
    assert!(tags(&p.load()).is_empty());
}

/// Lightroom edits after RapidRoom last synced: removed `beach`, added
/// `surf`, four stars instead of three, no label.
fn lightroom_edit() -> String {
    LIGHTROOM
        .replace(
            "     <rdf:li>beach</rdf:li>\n",
            "     <rdf:li>surf</rdf:li>\n",
        )
        .replace(r#"xmp:Rating="3""#, r#"xmp:Rating="4""#)
        .replace("   xmp:Label=\"Red\"\n", "")
}

#[test]
fn newest_wins_takes_lightroom_edits_and_removals() {
    let _card = CardMode::off();
    let _policy = Policy::set(false, true);
    let p = photo();
    fs::write(p.adobe(), LIGHTROOM).unwrap();
    let mut metadata = p.load();
    // An explicit RapidRoom rating and a newer `.rrdata` would win on main.
    metadata.rating_is_explicit = true;
    p.write(&metadata);
    p.load();

    fs::write(p.adobe(), lightroom_edit()).unwrap();
    at(&p.adobe(), 0);
    at(&p.sidecar, 100);
    let synced = p.load();
    assert_eq!(
        tags(&synced),
        [
            "user:Animals|dog",
            "user:Places|Europe|Paris",
            "user:canine",
            "user:surf",
        ]
    );
    assert_eq!(synced.rating, 4);

    // Fixed point: writing back keeps Lightroom's state, and nothing returns.
    p.write(&synced);
    let packet = fs::read_to_string(p.adobe()).unwrap();
    assert!(
        !xmp_dom::metadata(&packet)
            .tags
            .contains(&"beach".to_string())
    );
    assert_eq!(tags(&p.load()), tags(&synced));
    p.write(&p.load());
    assert_eq!(fs::read_to_string(p.adobe()).unwrap(), packet);
}

#[test]
fn newest_wins_saves_do_not_undo_unloaded_lightroom_edits() {
    let _card = CardMode::off();
    let _policy = Policy::set(false, true);
    let p = photo();
    fs::write(p.adobe(), LIGHTROOM).unwrap();
    let stale = p.load();
    p.write(&stale);
    p.load();

    // Lightroom edits; RapidRoom then saves an adjustment from its old state.
    fs::write(p.adobe(), lightroom_edit()).unwrap();
    p.write(&stale);
    let packet = xmp_dom::metadata(&fs::read_to_string(p.adobe()).unwrap());
    assert!(!packet.tags.contains(&"beach".to_string()));
    assert_eq!(packet.rating, Some(4));
    assert_eq!(packet.label, None);
    let synced = p.load();
    assert!(!tags(&synced).contains(&"user:beach".to_string()));
    assert!(!tags(&synced).iter().any(|t| t.starts_with("color:")));
    assert_eq!(synced.rating, 4);
}

#[test]
fn newest_wins_keeps_rapidroom_edits_the_xmp_never_saw() {
    let _card = CardMode::off();
    let _policy = Policy::set(false, true);
    let p = photo();
    // Tags made while no XMP existed; darktable creates one later.
    p.save(&ImageMetadata {
        meta: crate::metadata::sidecar::Meta {
            rating: 5,
            rating_is_explicit: true,
            ..crate::metadata::sidecar::Meta::from_tags(vec![
                "user:family".into(),
                "color:red".into(),
            ])
        },
        ..Default::default()
    });
    at(&p.sidecar, 0);
    fs::write(p.darktable(), DARKTABLE).unwrap();
    at(&p.darktable(), 100);
    let synced = p.load();
    assert!(tags(&synced).contains(&"user:family".to_string()));
    assert!(tags(&synced).contains(&"user:sunset".to_string()));

    // RapidRoom re-adds a keyword the XMP removed: the user's add stands.
    p.write(&synced);
    p.load();
    p.edit_tags(Some("user:sunset"), |tags| {
        tags.retain(|t| t != "user:sunset")
    });
    p.edit_tags(None, |tags| tags.push("user:sunset".into()));
    let packet = xmp_dom::metadata(&fs::read_to_string(p.darktable()).unwrap());
    assert!(packet.tags.contains(&"sunset".to_string()));
    assert!(tags(&p.load()).contains(&"user:sunset".to_string()));
}

#[test]
fn newest_wins_lightroom_removing_a_new_rapidroom_keyword_sticks() {
    let _card = CardMode::off();
    let _policy = Policy::set(false, true);
    let p = photo();
    fs::write(p.adobe(), LIGHTROOM).unwrap();
    p.load();
    p.edit_tags(None, |tags| tags.push("user:surf".into()));
    let packet = fs::read_to_string(p.adobe()).unwrap();
    assert_eq!(packet.matches("<rdf:li>surf</rdf:li>").count(), 2);
    // Lightroom removes it before RapidRoom loads the photo again.
    fs::write(p.adobe(), packet.replace("<rdf:li>surf</rdf:li>", "")).unwrap();
    let synced = p.load();
    assert!(!tags(&synced).contains(&"user:surf".to_string()));
    p.write(&synced);
    assert!(!fs::read_to_string(p.adobe()).unwrap().contains("surf"));
}

#[test]
fn recording_the_base_respects_held_sidecar_locks() {
    use crate::metadata::sidecar::{load_sidecar_unlocked, lock_sidecar};
    let _card = CardMode::off();
    let _policy = Policy::set(false, true);
    let p = photo();
    fs::write(p.adobe(), LIGHTROOM).unwrap();
    p.save(&ImageMetadata {
        meta: crate::metadata::sidecar::Meta {
            ..crate::metadata::sidecar::Meta::from_tags(vec!["user:Animals|dog".into()])
        },
        ..Default::default()
    });
    let base = || SyncBase::read(&load_sidecar_unlocked(&p.sidecar));

    // Another photo's lock: skipped rather than deadlocking.
    let other = photo();
    let guard = lock_sidecar(&other.sidecar).unwrap();
    sync_metadata_to_xmp(
        &p.raw,
        &p.sidecar,
        &load_sidecar_unlocked(&p.sidecar),
        false,
    );
    drop(guard);
    assert_eq!(base().keywords, None);

    // The caller's own lock (tag edits, Clear tags, JPEG culling) is reused.
    let guard = lock_sidecar(&p.sidecar).unwrap();
    sync_metadata_to_xmp(
        &p.raw,
        &p.sidecar,
        &load_sidecar_unlocked(&p.sidecar),
        false,
    );
    drop(guard);
    assert!(
        base()
            .keywords
            .is_some_and(|k| k.contains(&"Animals|dog".to_string()))
    );
}

#[test]
fn flat_names_from_older_releases_rejoin_their_path() {
    let _card = CardMode::off();
    let _policy = Policy::set(false, false);
    let p = photo();
    fs::write(p.adobe(), LIGHTROOM).unwrap();
    // What main and 2.4.x saved after listing this folder.
    p.save(&ImageMetadata {
        meta: crate::metadata::sidecar::Meta {
            ..crate::metadata::sidecar::Meta::from_tags(
                [
                    "user:Paris",
                    "user:Europe",
                    "user:Places",
                    "user:beach",
                    "user:dog",
                    "user:Animals",
                    "user:canine",
                    "color:red",
                ]
                .map(String::from)
                .to_vec(),
            )
        },
        ..Default::default()
    });
    let metadata = p.load();
    assert_eq!(
        tags(&metadata),
        [
            "color:red",
            "user:Animals|dog",
            "user:Places|Europe|Paris",
            "user:beach",
            "user:canine",
        ]
    );
    p.write(&metadata);
    let written = xmp_dom::metadata(&fs::read_to_string(p.adobe()).unwrap());
    assert_eq!(written.hierarchy, xmp_dom::metadata(LIGHTROOM).hierarchy);
    assert_eq!(tags(&p.load()), tags(&metadata));
}

const AGREED_TAGS: [&str; 5] = [
    "color:red",
    "user:Animals|dog",
    "user:Places|Europe|Paris",
    "user:beach",
    "user:canine",
];

/// Lightroom sidecar loaded, written and loaded again with newest-wins on.
fn agreed_lightroom_photo() -> Photo {
    let p = photo();
    fs::write(p.adobe(), LIGHTROOM).unwrap();
    p.write(&p.load());
    let metadata = p.load();
    assert_eq!(tags(&metadata), AGREED_TAGS);
    assert_eq!(metadata.rating, 3);
    assert!(SyncBase::read(&metadata).file.is_some());
    p
}

fn assert_kept(metadata: &ImageMetadata) {
    assert_eq!(tags(metadata), AGREED_TAGS);
    assert_eq!(metadata.rating, 3);
}

#[test]
fn newest_wins_a_new_darktable_sidecar_is_not_a_removal() {
    let _card = CardMode::off();
    let _policy = Policy::set(false, true);
    let p = agreed_lightroom_photo();
    // darktable imports the folder: one star, only its internal tag, no labels.
    let fresh = DARKTABLE
            .replace(r#"xmp:Rating="2""#, r#"xmp:Rating="1""#)
            .replace(
                "   <darktable:colorlabels>\n    <rdf:Seq>\n     <rdf:li>2</rdf:li>\n     <rdf:li>3</rdf:li>\n    </rdf:Seq>\n   </darktable:colorlabels>\n",
                "",
            )
            .replace(
                "     <rdf:li>Paris</rdf:li>\n     <rdf:li>Places</rdf:li>\n     <rdf:li>sunset</rdf:li>\n",
                "",
            )
            .replace(
                "     <rdf:li>Places|Paris</rdf:li>\n     <rdf:li>sunset</rdf:li>\n",
                "",
            );
    assert!(!fresh.contains("colorlabels") && !fresh.contains("sunset"));
    fs::write(p.darktable(), fresh).unwrap();
    at(&p.adobe(), 0);
    at(&p.sidecar, 50);
    at(&p.darktable(), 100);
    assert_eq!(resolve_xmp_path(&p.raw), Some(p.darktable()));
    assert_kept(&p.load());
    assert_kept(&p.load());
}

#[test]
fn newest_wins_a_recreated_xmp_gets_everything_back() {
    let _card = CardMode::off();
    let _policy = Policy::set(false, true);
    let p = agreed_lightroom_photo();
    fs::remove_file(p.adobe()).unwrap();
    p.write(&p.load());
    let packet = xmp_dom::metadata(&fs::read_to_string(p.adobe()).unwrap());
    assert_eq!(packet.rating, Some(3));
    assert_eq!(packet.label.as_deref(), Some("Red"));
    assert!(
        packet
            .hierarchy
            .contains(&"Places|Europe|Paris".to_string())
    );
    assert_kept(&p.load());
}

#[test]
fn newest_wins_a_duplicate_keeps_its_copied_metadata() {
    let _card = CardMode::off();
    let _policy = Policy::set(false, true);
    let p = agreed_lightroom_photo();
    // As duplicating does: raw and `.rrdata` copied, the XMP not.
    let raw = p.raw.with_file_name("IMG_0001_1.ARW");
    fs::copy(&p.raw, &raw).unwrap();
    let sidecar = get_primary_sidecar_path(&raw);
    fs::copy(&p.sidecar, &sidecar).unwrap();
    let dup = Photo {
        _dir: tempfile::tempdir().unwrap(),
        raw,
        sidecar,
    };
    dup.write(&dup.load());
    assert_kept(&dup.load());
    assert_kept(&p.load());
}

#[test]
fn newest_wins_a_damaged_xmp_is_repaired_without_losing_anything() {
    let _card = CardMode::off();
    let _policy = Policy::set(false, true);
    for damaged in [&LIGHTROOM[..LIGHTROOM.len() / 2], ""] {
        let p = agreed_lightroom_photo();
        fs::write(p.adobe(), damaged).unwrap();
        p.write(&p.load());
        let packet = xmp_dom::metadata(&fs::read_to_string(p.adobe()).unwrap());
        assert_eq!(packet.rating, Some(3));
        assert_eq!(packet.label.as_deref(), Some("Red"));
        assert!(
            packet
                .hierarchy
                .contains(&"Places|Europe|Paris".to_string())
        );
        assert_kept(&p.load());
    }
}

#[test]
fn a_flat_keyword_survives_another_apps_path_with_its_name() {
    let _card = CardMode::off();
    let _policy = Policy::set(false, false);
    let p = photo();
    p.write(&ImageMetadata {
        meta: crate::metadata::sidecar::Meta {
            ..crate::metadata::sidecar::Meta::from_tags(vec![
                "user:Paris".into(),
                "user:sunset".into(),
            ])
        },
        ..Default::default()
    });
    assert!(p.adobe().exists());
    // darktable, which never saw RapidRoom's `IMG_0001.xmp`, writes its own.
    fs::write(p.darktable(), DARKTABLE).unwrap();
    at(&p.adobe(), 0);
    at(&p.sidecar, 0);
    at(&p.darktable(), 100);
    let metadata = p.load();
    let tags = tags(&metadata);
    assert!(tags.contains(&"user:Paris".to_string()), "{tags:?}");
    assert!(tags.contains(&"user:Places|Paris".to_string()), "{tags:?}");
    assert!(tags.contains(&"user:sunset".to_string()), "{tags:?}");
}

#[test]
fn newest_wins_conflicts_go_to_the_newer_file_and_ties_to_rapidroom() {
    let _card = CardMode::off();
    let _policy = Policy::set(false, true);
    for (xmp_time, rrdata_time, expected) in [(200, 100, 1), (100, 200, 5), (100, 100, 5)] {
        let p = photo();
        fs::write(p.adobe(), LIGHTROOM).unwrap();
        p.write(&p.load());
        p.load();
        // Both sides change the rating without seeing each other.
        let mut ours = crate::metadata::sidecar::load_sidecar_unlocked(&p.sidecar);
        apply_user_rating(&mut ours, 5);
        p.save(&ours);
        fs::write(
            p.adobe(),
            fs::read_to_string(p.adobe())
                .unwrap()
                .replace(r#"xmp:Rating="3""#, r#"xmp:Rating="1""#),
        )
        .unwrap();
        at(&p.adobe(), xmp_time);
        at(&p.sidecar, rrdata_time);
        assert_eq!(p.load().rating, expected, "{xmp_time} vs {rrdata_time}");
    }
}

/// Another photo in the raw's folder, such as the JPEG of a RAW+JPEG pair.
/// The caller keeps `p`, which owns the folder.
fn sibling(p: &Photo, name: &str) -> Photo {
    let raw = p.raw.with_file_name(name);
    fs::write(&raw, b"jpeg").unwrap();
    Photo {
        _dir: tempfile::tempdir().unwrap(),
        sidecar: get_primary_sidecar_path(&raw),
        raw,
    }
}

fn rated_with(rating: u8, tags: &[&str]) -> ImageMetadata {
    ImageMetadata {
        meta: crate::metadata::sidecar::Meta {
            rating,
            rating_is_explicit: true,
            ..crate::metadata::sidecar::Meta::from_tags(
                tags.iter().map(|tag| tag.to_string()).collect(),
            )
        },
        ..Default::default()
    }
}

fn packet(path: &Path) -> xmp_dom::Metadata {
    xmp_dom::metadata(&fs::read_to_string(path).unwrap())
}

/// #710: `IMG_0001.xmp` belongs to the raw of a RAW+JPEG pair (as in
/// Lightroom). The JPEG never reads or writes it and keeps its own
/// `IMG_0001.JPG.xmp`, so neither photo's edits reach the other, in either
/// order and with newest-wins on or off.
#[test]
fn a_raw_jpeg_pair_never_takes_the_other_photos_edits() {
    let _card = CardMode::off();
    for newest_wins in [false, true] {
        for jpeg_first in [false, true] {
            let case = format!("newest_wins {newest_wins}, jpeg first {jpeg_first}");
            let _policy = Policy::set(false, newest_wins);
            let raw = photo();
            fs::write(raw.adobe(), LIGHTROOM).unwrap();
            raw.write(&raw.load());
            let agreed = tags(&raw.load()).join(",");
            assert_eq!(agreed, AGREED_TAGS.join(","), "{case}");
            let jpeg = sibling(&raw, "IMG_0001.JPG");
            assert_eq!(resolve_xmp_path(&jpeg.raw), None, "{case}");
            // On main the JPEG took the raw's keywords, rating and label here.
            let loaded = jpeg.load();
            assert!(tags(&loaded).is_empty(), "{case}");
            assert_eq!(loaded.rating, 0, "{case}");

            let edit_jpeg = || {
                jpeg.write(&rated_with(5, &["color:blue", "user:jpeg-only"]));
            };
            let edit_raw = || {
                let mut metadata = raw.load();
                metadata.rating = 1;
                metadata.rating_is_explicit = true;
                metadata.keywords.retain(|path| path != &["beach"]);
                raw.save(&metadata);
                sync_xmp_retaining_subjects(
                    &raw.raw,
                    &raw.sidecar,
                    &metadata,
                    true,
                    XmpCullingUpdate::All,
                    |tag| tag != "user:beach",
                );
            };
            if jpeg_first {
                edit_jpeg();
                edit_raw();
            } else {
                edit_raw();
                edit_jpeg();
            }

            // Each photo's XMP holds only its own edits.
            let raw_packet = packet(&raw.adobe());
            assert_eq!(raw_packet.rating, Some(1), "{case}");
            assert_eq!(raw_packet.label.as_deref(), Some("Red"), "{case}");
            assert!(!raw_packet.tags.contains(&"beach".into()), "{case}");
            assert!(!raw_packet.tags.contains(&"jpeg-only".into()), "{case}");
            let jpeg_packet = packet(&jpeg.darktable());
            assert_eq!(jpeg_packet.rating, Some(5), "{case}");
            assert_eq!(jpeg_packet.label.as_deref(), Some("Blue"), "{case}");
            assert_eq!(jpeg_packet.tags, ["jpeg-only"], "{case}");
            assert!(!raw.darktable().exists(), "{case}");

            // And each photo loads only its own edits, twice (no drift).
            for _ in 0..2 {
                let raw_now = raw.load();
                assert_eq!(raw_now.rating, 1, "{case}");
                assert_eq!(
                    tags(&raw_now),
                    [
                        "color:red",
                        "user:Animals|dog",
                        "user:Places|Europe|Paris",
                        "user:canine"
                    ],
                    "{case}"
                );
                let jpeg_now = jpeg.load();
                assert_eq!(jpeg_now.rating, 5, "{case}");
                assert_eq!(tags(&jpeg_now), ["color:blue", "user:jpeg-only"], "{case}");
            }
        }
    }
}

/// #710: with no XMP yet, each photo of a pair creates its own file. With
/// darktable names the raw's is `IMG_0001.ARW.xmp`; with Adobe names it is
/// `IMG_0001.xmp`, and the JPEG's is `IMG_0001.JPG.xmp` either way.
#[test]
fn each_photo_of_a_pair_creates_its_own_xmp_under_both_names() {
    let _card = CardMode::off();
    for darktable_names in [false, true] {
        for newest_wins in [false, true] {
            let case = format!("darktable {darktable_names}, newest_wins {newest_wins}");
            let _policy = Policy::set(darktable_names, newest_wins);
            let raw = photo();
            let jpeg = sibling(&raw, "IMG_0001.JPG");
            jpeg.write(&rated_with(4, &["color:green", "user:from-jpeg"]));
            raw.write(&rated_with(2, &["color:purple", "user:from-raw"]));
            jpeg.write(&rated_with(5, &["color:green", "user:from-jpeg"]));

            let (raw_xmp, other) = if darktable_names {
                (raw.darktable(), raw.adobe())
            } else {
                (raw.adobe(), raw.darktable())
            };
            assert!(!other.exists(), "{case}");
            assert_eq!(resolve_xmp_path(&raw.raw), Some(raw_xmp.clone()), "{case}");
            assert_eq!(
                resolve_xmp_path(&jpeg.raw),
                Some(jpeg.darktable()),
                "{case}"
            );
            assert_eq!(packet(&raw_xmp).rating, Some(2), "{case}");
            assert_eq!(packet(&raw_xmp).tags, ["from-raw"], "{case}");
            assert_eq!(packet(&jpeg.darktable()).rating, Some(5), "{case}");
            assert_eq!(packet(&jpeg.darktable()).tags, ["from-jpeg"], "{case}");
            assert_eq!(
                tags(&raw.load()),
                ["color:purple", "user:from-raw"],
                "{case}"
            );
            assert_eq!(raw.load().rating, 2, "{case}");
            assert_eq!(
                tags(&jpeg.load()),
                ["color:green", "user:from-jpeg"],
                "{case}"
            );
            assert_eq!(jpeg.load().rating, 5, "{case}");
        }
    }
}

/// #710: a JPEG on its own keeps `IMG_0001.xmp` (unchanged single-file
/// behaviour). When its raw is added later, that file becomes the raw's: the
/// JPEG loses nothing, writes `IMG_0001.JPG.xmp` from then on, and the raw
/// adopts the old file like any XMP it has no base for (it only adds).
#[test]
fn a_jpeg_whose_raw_arrives_later_keeps_its_metadata() {
    let _card = CardMode::off();
    for newest_wins in [false, true] {
        let case = format!("newest_wins {newest_wins}");
        let _policy = Policy::set(false, newest_wins);
        let raw = photo();
        let jpeg = sibling(&raw, "IMG_0001.JPG");
        fs::remove_file(&raw.raw).unwrap();
        jpeg.write(&rated_with(
            4,
            &["color:green", "user:beach", "user:sunset"],
        ));
        assert_eq!(resolve_xmp_path(&jpeg.raw), Some(jpeg.adobe()), "{case}");
        jpeg.write(&jpeg.load());
        let before = fs::read(jpeg.adobe()).unwrap();
        assert_eq!(packet(&jpeg.adobe()).rating, Some(4), "{case}");

        // The raw is copied in (a second card, a later import).
        fs::write(&raw.raw, b"raw").unwrap();
        let loaded = jpeg.load();
        assert_eq!(loaded.rating, 4, "{case}");
        assert_eq!(
            tags(&loaded),
            ["color:green", "user:beach", "user:sunset"],
            "{case}"
        );

        // The JPEG's next edit goes to its own file, complete.
        let mut edited = loaded.clone();
        edited.rating = 2;
        edited.keywords.retain(|path| path != &["beach"]);
        jpeg.save(&edited);
        sync_xmp_retaining_subjects(
            &jpeg.raw,
            &jpeg.sidecar,
            &edited,
            true,
            XmpCullingUpdate::All,
            |tag| tag != "user:beach",
        );
        assert_eq!(fs::read(jpeg.adobe()).unwrap(), before, "{case}");
        assert_eq!(packet(&jpeg.darktable()).rating, Some(2), "{case}");
        assert_eq!(packet(&jpeg.darktable()).tags, ["sunset"], "{case}");

        // The raw adopts the old file; its edits stay its own.
        let adopted = raw.load();
        assert_eq!(adopted.rating, 4, "{case}");
        assert_eq!(
            tags(&adopted),
            ["color:green", "user:beach", "user:sunset"],
            "{case}"
        );
        raw.write(&rated_with(1, &["color:red", "user:raw-only"]));
        for _ in 0..2 {
            let jpeg_now = jpeg.load();
            assert_eq!(jpeg_now.rating, 2, "{case}");
            assert_eq!(tags(&jpeg_now), ["color:green", "user:sunset"], "{case}");
        }
    }
}

#[test]
fn private_catalog_keywords_are_filtered_from_saved_and_existing_subjects() {
    let path = vec!["Private".to_string()];
    let id = crate::catalog::keywords::path_key(&path);
    let mut tree = crate::catalog::keywords::Tree::default();
    tree.nodes.insert(
        id.clone(),
        crate::catalog::keywords::Node {
            id,
            name: "Private".to_string(),
            parent: None,
            synonyms: vec!["Secret".to_string()],
            flags: crate::catalog::keywords::KeywordFlags {
                private: true,
                ..Default::default()
            },
            path,
            children: Vec::new(),
        },
    );
    let tags = vec![
        "user:Private|Child".to_string(),
        "user:Public".to_string(),
        "Private|Child".to_string(),
        "color:red".to_string(),
    ];

    let (visible, withheld) = visible_tags_with_rules(&tags, &tree);

    assert_eq!(visible, ["user:Public", "color:red"]);
    assert!(withheld.contains("Private"));
    assert!(withheld.contains("Private|Child"));
    assert!(withheld.contains("Secret"));
}
