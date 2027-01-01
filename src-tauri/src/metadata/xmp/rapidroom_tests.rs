use super::*;
use crate::catalog::keywords::{KeywordFlags, Node, Tree, path_key};
use crate::library::file_ops::card_mode_test_support::CardMode;
use crate::metadata::sidecar::{self, Gps, ImageFlag, Location, apply_user_rating};

#[path = "rapidroom_seed_tests.rs"]
pub(crate) mod seed;

thread_local! {
    pub(crate) static RULES: std::cell::RefCell<Option<Arc<Tree>>> = const { std::cell::RefCell::new(None) };
}

struct Photo {
    _catalog: MutexGuard<'static, ()>,
    _dir: tempfile::TempDir,
    raw: PathBuf,
    sidecar: PathBuf,
    xmp: PathBuf,
}

impl Photo {
    fn new() -> Self {
        let catalog = index::rapidroom_tests::catalog_guard();
        configure(&crate::app::settings::AppSettings {
            enable_xmp_sync: Some(true),
            create_xmp_if_missing: Some(true),
            ..Default::default()
        });
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("IMG.ARW");
        let sidecar = get_primary_sidecar_path(&raw);
        let xmp = raw.with_extension("xmp");
        fs::write(&raw, []).unwrap();
        fs::write(
            &sidecar,
            serde_json::to_vec(&ImageMetadata::default()).unwrap(),
        )
        .unwrap();
        Self {
            _catalog: catalog,
            _dir: dir,
            raw,
            sidecar,
            xmp,
        }
    }

    fn edit(&self, change: impl FnOnce(&mut ImageMetadata)) -> ImageMetadata {
        sidecar::update_sidecar_file(&self.sidecar, change).unwrap()
    }

    fn rate(&self, rating: u8) {
        let snapshot = self.edit(|metadata| apply_user_rating(metadata, rating));
        assert!(sync_metadata_to_xmp(
            &self.raw,
            &self.sidecar,
            &snapshot,
            true
        ));
    }

    fn packet(&self) -> String {
        fs::read_to_string(&self.xmp).unwrap()
    }

    fn base(&self) -> Fields {
        let state = index::xmp_state(&self.xmp).unwrap();
        let packet = self.packet();
        assert_eq!(state.hash, content_hash(packet.as_bytes()));
        let actual = fields::read(&rdf::parse(&packet).unwrap(), &Fields::default(), &[]);
        assert_eq!(actual.to_json(), state.base);
        actual
    }
}

impl Drop for Photo {
    fn drop(&mut self) {
        RULES.with(|rules| rules.replace(None));
        configure(&crate::app::settings::AppSettings::default());
    }
}

#[test]
fn rating_writes_all_fields_and_external_rating_does_not_clear_them() {
    let p = Photo::new();
    assert!(targets(&p.raw, LISTING_TTL).unwrap().existing.is_empty());
    let mut wanted = Meta {
        flag: Some(ImageFlag::Pick),
        label: Some("blue".into()),
        title: "Final & approved".into(),
        caption: "Waves < dusk".into(),
        creator: "Photographer".into(),
        copyright: "© 2026".into(),
        keywords: vec![vec!["Places".into(), "Beach".into()]],
        location: Some(Location {
            sublocation: "Shore".into(),
            city: "Honolulu".into(),
            state: "Hawaii".into(),
            country: "United States".into(),
            country_code: "USA".into(),
        }),
        gps: Some(Gps {
            lat: 21.25,
            lon: -157.75,
            alt: Some(-1.25),
        }),
        ..Default::default()
    };
    p.edit(|metadata| metadata.meta = wanted.clone());
    p.rate(4);
    wanted.rating = 4;
    assert_eq!(p.base(), Fields::from_meta(&wanted));
    assert_eq!(
        recorded_meta(&p.raw, &p.sidecar).unwrap().title,
        wanted.title
    );
    let changed = p.packet().replace("xmp:Rating=\"4\"", "xmp:Rating=\"2\" ");
    fs::write(&p.xmp, changed).unwrap();
    assert!(reconcile(&p.raw, &p.sidecar, true).changed);
    wanted.rating = 2;
    assert_eq!(
        Fields::from_meta(&load_sidecar(&p.sidecar).meta),
        Fields::from_meta(&wanted)
    );
    assert_eq!(p.base(), Fields::from_meta(&wanted));
}

#[test]
fn keyword_rename_and_final_removal_reach_both_bags() {
    let p = Photo::new();
    p.edit(|m| m.keywords = vec![vec!["Vacation".into()]]);
    assert!(write_now(&p.raw, &p.sidecar, false));
    assert_eq!(extract_xmp_tags(&p.packet()), ["Vacation"]);
    p.edit(|m| m.keywords = vec![vec!["Travel".into()]]);
    assert!(write_now(&p.raw, &p.sidecar, true));
    assert_eq!(extract_xmp_tags(&p.packet()), ["Travel"]);
    assert_eq!(extract_xmp_hierarchy(&p.packet()), ["Travel"]);
    crate::library::tagging::remove_keywords_for_paths(
        vec![p.raw.to_string_lossy().into_owned()],
        vec![vec!["Travel".into()]],
    )
    .unwrap();
    assert!(write_now(&p.raw, &p.sidecar, false));
    assert!(extract_xmp_tags(&p.packet()).is_empty());
    assert!(extract_xmp_hierarchy(&p.packet()).is_empty());
    assert!(p.base().known_keywords().is_empty());
    assert!(load_shown(&p.raw, &p.sidecar, true).keywords.is_empty());
}

#[test]
fn private_packet_entries_leave_while_public_beach_and_export_rules_survive() {
    let p = Photo::new();
    let mut tree = Tree::default();
    for (name, flags) in [
        (
            "Private",
            KeywordFlags {
                private: true,
                ..Default::default()
            },
        ),
        (
            "SecretClient",
            KeywordFlags {
                private: true,
                ..Default::default()
            },
        ),
        (
            "Group",
            KeywordFlags {
                container: true,
                ..Default::default()
            },
        ),
        ("Beach", KeywordFlags::default()),
        (
            "Internal",
            KeywordFlags {
                include_on_export: false,
                ..Default::default()
            },
        ),
    ] {
        let path = vec![name.to_owned()];
        let id = path_key(&path);
        tree.nodes.insert(
            id.clone(),
            Node {
                id,
                path,
                name: name.to_owned(),
                flags,
                synonyms: vec![format!("{name} alias")],
                parent: None,
                children: Vec::new(),
            },
        );
    }
    RULES.with(|rules| rules.replace(Some(Arc::new(tree))));
    let packet = test_packet(2, false).replace("Hawaii", "SecretClient</rdf:li><rdf:li>Private</rdf:li><rdf:li>Beach")
        .replace("</dc:subject>", r#"</dc:subject><lr:hierarchicalSubject xmlns:lr="http://ns.adobe.com/lightroom/1.0/"><rdf:Bag><rdf:li>Private|Beach</rdf:li><rdf:li>Beach</rdf:li></rdf:Bag></lr:hierarchicalSubject>"#);
    let packet = packet.replace("</rdf:RDF>", r#"<rdf:Description rdf:about=""><dc:subject><rdf:Bag><rdf:li>Private|Hidden</rdf:li></rdf:Bag></dc:subject></rdf:Description></rdf:RDF>"#);
    fs::write(&p.xmp, packet).unwrap();
    p.edit(|m| {
        m.keywords = vec![
            vec!["Beach".into()],
            vec!["Group".into()],
            vec!["Internal".into()],
        ]
    });
    p.rate(5);
    let output = p.packet();
    assert_eq!(extract_xmp_tags(&output), ["Beach", "Beach alias"]);
    assert_eq!(
        extract_xmp_hierarchy(&output),
        ["Beach", "Group", "Internal"]
    );
    assert!(!output.contains("Private") && !output.contains("SecretClient"));
    assert_eq!(p.base().known_keywords().len(), 3);
}

#[test]
fn preserved_culling_uses_the_actual_packet_as_base() {
    let p = Photo::new();
    fs::write(&p.xmp, test_packet(2, true)).unwrap();
    let snapshot = p.edit(|m| {
        apply_user_rating(m, 5);
        m.label = Some("green".into());
    });
    for culling in [
        rapidroom::XmpCullingUpdate::Preserve,
        rapidroom::XmpCullingUpdate::Label,
    ] {
        assert!(rapidroom::sync_xmp_retaining_subjects(
            &p.raw,
            &p.sidecar,
            &snapshot,
            false,
            culling,
            |_| true
        ));
        let actual = p.base();
        assert_eq!(actual.rating, Some(2));
        assert_eq!(actual.flag, Some(Some(ImageFlag::Pick)));
        assert_eq!(
            actual.label.is_some(),
            matches!(culling, rapidroom::XmpCullingUpdate::Label)
        );
    }
}

#[test]
fn permanent_refusals_are_finished_jobs() {
    let p = Photo::new();
    p.edit(|m| apply_user_rating(m, 5));
    {
        let _card = CardMode::on(p.raw.parent().unwrap());
        assert!(write_now(&p.raw, &p.sidecar, false));
        assert!(!p.xmp.exists());
    }
    for content in ["<!DOCTYPE x><x/>", "<broken>"] {
        if content == "<broken>" {
            for n in 0..100 {
                let name = if n == 0 {
                    "xmp.bak".into()
                } else {
                    format!("xmp.bak.{n}")
                };
                fs::write(p.raw.with_extension(name), []).unwrap();
            }
        }
        fs::write(&p.xmp, content).unwrap();
        assert!(write_now(&p.raw, &p.sidecar, false));
        assert_eq!(p.packet(), content);
        assert!(index::xmp_state(&p.xmp).is_none());
    }
}

#[test]
fn concurrent_keyword_and_rating_edits_use_the_latest_sidecar() {
    let p = Photo::new();
    let (raw, sidecar) = (&p.raw, &p.sidecar);
    let start = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let stale = sidecar::update_sidecar_file(sidecar, |m| apply_user_rating(m, 4)).unwrap();
            start.wait();
            assert!(sync_metadata_to_xmp(raw, sidecar, &stale, true));
        });
        scope.spawn(|| {
            sidecar::update_sidecar_file(sidecar, |m| m.keywords = vec![vec!["Shore".into()]])
                .unwrap();
            start.wait();
            assert!(write_now(raw, sidecar, true));
        });
    });
    let actual = p.base();
    assert_eq!(actual.rating, Some(4));
    assert_eq!(extract_xmp_tags(&p.packet()), ["Shore"]);
}

#[test]
fn queued_writes_respect_ownership_and_dual_sidecar_mtimes() {
    let p = Photo::new();
    let jpeg = p.raw.with_extension("JPG");
    let jpeg_xmp = p.raw.with_extension("JPG.xmp");
    let jpeg_sidecar = get_primary_sidecar_path(&jpeg);
    let darktable = p.raw.with_extension("ARW.xmp");
    fs::write(&jpeg, []).unwrap();
    fs::write(&p.xmp, test_packet(1, false)).unwrap();
    fs::write(&darktable, test_packet(3, false)).unwrap();
    fs::File::open(&p.xmp)
        .unwrap()
        .set_modified(std::time::SystemTime::UNIX_EPOCH)
        .unwrap();
    p.edit(|m| apply_user_rating(m, 4));
    sidecar::update_sidecar_file(&jpeg_sidecar, |m| apply_user_rating(m, 5)).unwrap();
    assert!(write_now(&p.raw, &p.sidecar, false));
    assert!(write_now(&jpeg, &jpeg_sidecar, false));
    assert_eq!(p.packet(), test_packet(1, false));
    assert_eq!(
        extract_xmp_rating(&fs::read_to_string(darktable).unwrap()),
        Some(4)
    );
    assert_eq!(
        extract_xmp_rating(&fs::read_to_string(jpeg_xmp).unwrap()),
        Some(5)
    );
}

#[test]
fn newest_wins_conflicts_record_the_actual_rating() {
    rapidroom::TEST_POLICY.with(|policy| {
        policy.set(Some(XmpPolicy {
            newest_wins: true,
            ..Default::default()
        }))
    });
    let p = Photo::new();
    p.rate(3);
    let saved = p.edit(|m| apply_user_rating(m, 5));
    fs::write(
        &p.xmp,
        p.packet().replace("xmp:Rating=\"3\"", "xmp:Rating=\"1\""),
    )
    .unwrap();
    fs::File::open(&p.sidecar)
        .unwrap()
        .set_modified(std::time::SystemTime::UNIX_EPOCH)
        .unwrap();
    assert!(sync_metadata_to_xmp(&p.raw, &p.sidecar, &saved, true));
    assert_eq!(p.base().rating, Some(1));
    assert_eq!(load_sidecar(&p.sidecar).rating, 1);
    rapidroom::TEST_POLICY.with(|policy| policy.set(None));
}

#[test]
fn rating_an_xmp_only_photo_seeds_the_first_rrdata() {
    let p = Photo::new();
    fs::remove_file(&p.sidecar).unwrap();
    fs::write(
        &p.xmp,
        test_packet(2, true).replace("<dc:subject>", "<dc:title>Keep this</dc:title><dc:subject>"),
    )
    .unwrap();
    assert_eq!(load_shown(&p.raw, &p.sidecar, false).title, "Keep this");
    assert!(!p.sidecar.exists());
    p.rate(5);
    let saved = load_sidecar(&p.sidecar);
    assert_eq!(saved.title, "Keep this");
    assert_eq!(saved.flag, Some(ImageFlag::Pick));
    assert_eq!(p.base().title.as_deref(), Some("Keep this"));
    assert_eq!(extract_xmp_tags(&p.packet()), ["Hawaii"]);
}

#[test]
fn first_keyword_removal_keeps_unseen_external_keywords() {
    let p = Photo::new();
    p.edit(|m| m.keywords = vec![vec!["Vacation".into()]]);
    fs::write(
        &p.xmp,
        test_packet(2, false).replace("Hawaii", "Hawaii</rdf:li><rdf:li>Vacation"),
    )
    .unwrap();
    crate::library::tagging::remove_keywords_for_paths(
        vec![p.raw.to_string_lossy().into_owned()],
        vec![vec!["Vacation".into()]],
    )
    .unwrap();
    assert!(write_now(&p.raw, &p.sidecar, false));
    assert_eq!(extract_xmp_tags(&p.packet()), ["Hawaii"]);
    assert_eq!(load_sidecar(&p.sidecar).keywords, [vec!["Hawaii"]]);
}

fn externally_culled_photo(pick: i8) -> Photo {
    let p = Photo::new();
    let original = test_packet(3, false).replace("xmp:Rating", r#"xmp:Label="Red" xmp:Rating"#);
    fs::write(&p.xmp, &original).unwrap();
    assert!(reconcile(&p.raw, &p.sidecar, true).changed);
    assert_eq!(p.base().flag, Some(None));
    let edited = original
        .replace("Red", "Green")
        .replace(r#"Rating="3""#, r#"Rating="5""#)
        .replace(r#"pick="0""#, &format!(r#"pick="{pick}""#));
    fs::write(&p.xmp, edited).unwrap();
    p
}

fn assert_culling(p: &Photo, flag: ImageFlag, label: &str) {
    let saved = load_sidecar(&p.sidecar);
    assert_eq!(saved.rating, 5);
    assert_eq!(saved.flag, Some(flag));
    assert_eq!(saved.label.as_deref(), Some(label));
    let packet = p.base();
    assert_eq!(packet.rating, Some(5));
    assert_eq!(packet.flag, Some(Some(flag)));
    assert_eq!(packet.label.flatten().as_deref(), Some(label));
}

#[test]
fn develop_save_keeps_external_stars_label_and_reject() {
    let p = externally_culled_photo(-1);
    crate::library::sidecars::save_develop_metadata(
        &p.raw,
        &p.sidecar,
        &crate::app::settings::AppSettings {
            enable_xmp_sync: Some(true),
            ..Default::default()
        },
        |m| m.adjustments = serde_json::json!({"exposure": 1}),
    )
    .unwrap();
    assert_culling(&p, ImageFlag::Reject, "green");
    assert!(!reconcile(&p.raw, &p.sidecar, true).stale);
    assert!(write_now(&p.raw, &p.sidecar, false));
    assert_culling(&p, ImageFlag::Reject, "green");
}

#[test]
fn tag_edit_and_reopen_keep_external_culling() {
    let p = externally_culled_photo(1);
    crate::library::tagging::modify_tags_for_path(
        &p.raw.to_string_lossy(),
        Some(true),
        None,
        |tags| tags.push("user:Beach".into()),
    )
    .unwrap();
    assert_culling(&p, ImageFlag::Pick, "green");
    assert!(!reconcile(&p.raw, &p.sidecar, true).stale);
    assert!(write_now(&p.raw, &p.sidecar, false));
    assert_culling(&p, ImageFlag::Pick, "green");
    assert!(extract_xmp_tags(&p.packet()).contains(&"Beach".into()));
}

#[test]
fn local_label_wins_only_its_own_conflict() {
    let p = externally_culled_photo(1);
    let saved = p.edit(|m| m.label = Some("blue".into()));
    assert!(rapidroom::sync_xmp_retaining_subjects(
        &p.raw,
        &p.sidecar,
        &saved,
        false,
        rapidroom::XmpCullingUpdate::Label,
        |_| true
    ));
    assert_culling(&p, ImageFlag::Pick, "blue");
}

#[test]
fn direct_writes_reconcile_but_never_write_lightroom_bridge_packets() {
    use crate::catalog::lrbridge;
    let p = Photo::new();
    lrbridge::importing(&[p.raw.parent().unwrap().to_string_lossy().into_owned()]);
    let snapshot = p.edit(|m| apply_user_rating(m, 3));
    let sync = || sync_metadata_to_xmp(&p.raw, &p.sidecar, &snapshot, true);
    let skipped = sync() && !p.xmp.exists();
    let external = test_packet(5, true);
    fs::write(&p.xmp, &external).unwrap();
    let synced = sync();
    lrbridge::imported();
    assert!(skipped && synced);
    assert_eq!(p.packet(), external);
    assert_eq!(load_sidecar(&p.sidecar).flag, Some(ImageFlag::Pick));
    assert_eq!(p.base().rating, Some(5));
}

#[test]
fn a_write_due_during_a_lightroom_import_is_made_up_for_unless_the_catalog_is_linked() {
    use crate::catalog::importers::linked;
    use crate::catalog::lrbridge;
    for (was_linked, keep_synced) in [(false, false), (false, true), (true, false), (true, true)] {
        let p = Photo::new();
        let root = p.raw.parent().unwrap().to_string_lossy().into_owned();
        let external = test_packet(5, false).replace(
            "<rdf:Description",
            r#"<rdf:Description xmlns:x="https://example.com/x/" x:Note="kept""#,
        );
        fs::write(&p.xmp, &external).unwrap();
        assert!(reconcile(&p.raw, &p.sidecar, true).changed);
        let catalog = format!("{root}/Catalog.lrcat");
        let link = || {
            linked::link(linked::LinkedCatalog {
                app: crate::catalog::importers::SourceApp::Lightroom,
                source_id: root.clone(),
                path: catalog.clone(),
                roots: vec![root.clone()],
                start_from_edits: false,
                size: 0,
                modified: 0,
                synced_at: None,
                attempt: None,
            });
        };
        if was_linked {
            link();
        }

        lrbridge::importing(std::slice::from_ref(&root));
        p.edit(|m| apply_user_rating(m, 3));
        schedule_write(&p.raw, &p.sidecar);
        flush_pending();
        let during = p.packet();
        if keep_synced {
            link();
        } else {
            linked::unlink(Path::new(&catalog));
        }
        lrbridge::imported();
        flush_pending();
        let after = p.packet();
        linked::unlink(Path::new(&catalog));

        assert_eq!(during, external);
        if keep_synced {
            assert_eq!(after, external);
        } else {
            assert_eq!(p.base().rating, Some(3), "was linked: {was_linked}");
            assert!(after.contains(r#"x:Note="kept""#));
        }
    }
}

#[test]
fn stale_snapshot_cannot_replace_a_newer_imported_rating() {
    let p = externally_culled_photo(1);
    let stale = load_sidecar(&p.sidecar);
    assert_eq!(stale.rating, 3);
    assert!(reconcile(&p.raw, &p.sidecar, true).changed);
    assert!(!load_sidecar(&p.sidecar).rating_is_explicit);
    assert!(sync_metadata_to_xmp(&p.raw, &p.sidecar, &stale, true));
    assert_culling(&p, ImageFlag::Pick, "green");
}

fn first_external_reject() -> Photo {
    let p = Photo::new();
    fs::write(
        &p.xmp,
        test_packet(4, false)
            .replace("xmp:Rating", r#"xmp:Label="Green" xmp:Rating"#)
            .replace(r#"pick="0""#, r#"pick="-1""#),
    )
    .unwrap();
    assert!(index::xmp_state(&p.xmp).is_none());
    p
}

fn save_develop(p: &Photo) {
    crate::library::sidecars::save_develop_metadata(
        &p.raw,
        &p.sidecar,
        &crate::app::settings::AppSettings {
            enable_xmp_sync: Some(true),
            ..Default::default()
        },
        |m| m.adjustments = serde_json::json!({"exposure": 1}),
    )
    .unwrap();
}

#[test]
fn first_develop_save_imports_unseen_culling() {
    let p = first_external_reject();
    save_develop(&p);
    let saved = load_sidecar(&p.sidecar);
    assert_eq!(saved.rating, 4);
    assert_eq!(saved.flag, Some(ImageFlag::Reject));
    assert_eq!(saved.label.as_deref(), Some("green"));
    let packet = p.base();
    assert_eq!(packet.rating, Some(4));
    assert_eq!(packet.flag, Some(Some(ImageFlag::Reject)));
    assert_eq!(packet.label.flatten().as_deref(), Some("green"));
}

#[test]
fn first_rating_edit_keeps_unseen_label_and_separate_reject() {
    let p = first_external_reject();
    p.rate(5);
    assert_culling(&p, ImageFlag::Reject, "green");
    assert!(write_now(&p.raw, &p.sidecar, false));
    assert_culling(&p, ImageFlag::Reject, "green");
}

#[test]
fn first_explicit_stars_replace_a_reject_encoded_as_rating() {
    let p = Photo::new();
    fs::write(&p.xmp, test_packet(-1, false)).unwrap();
    p.rate(5);
    assert_eq!(p.base().rating, Some(5));
    assert_eq!(p.base().flag, Some(None));
    let saved = load_sidecar(&p.sidecar);
    assert_eq!(saved.rating, 5);
    assert!(saved.flag.is_none());
}

#[test]
fn first_explicit_clears_reach_the_packet() {
    let p = first_external_reject();
    let snapshot = p.edit(|m| {
        apply_user_rating(m, 0);
        sidecar::apply_user_flag(m, None);
        m.label = None;
    });
    assert!(rapidroom::sync_xmp_retaining_subjects(
        &p.raw,
        &p.sidecar,
        &snapshot,
        false,
        rapidroom::XmpCullingUpdate::AllWithLabelEdit,
        |_| true
    ));
    let packet = p.base();
    assert_eq!(packet.rating, Some(0));
    assert_eq!(packet.flag, Some(None));
    assert!(packet.label.flatten().is_none());
    let saved = load_sidecar(&p.sidecar);
    assert_eq!(saved.rating, 0);
    assert!(saved.flag.is_none() && saved.label.is_none());
}

#[test]
fn external_rerating_replaces_stars_hidden_by_local_reject() {
    let p = Photo::new();
    p.rate(5);
    let rejected = p.edit(|m| sidecar::apply_user_flag(m, Some(ImageFlag::Reject)));
    assert!(sync_metadata_to_xmp(&p.raw, &p.sidecar, &rejected, true));
    assert_eq!(extract_xmp_rating(&p.packet()), Some(-1));
    assert_eq!(load_sidecar(&p.sidecar).rating, 5);
    fs::write(&p.xmp, test_packet(4, false)).unwrap();
    save_develop(&p);
    assert_eq!(p.base().rating, Some(4));
    assert_eq!(p.base().flag, Some(None));
    let saved = load_sidecar(&p.sidecar);
    assert_eq!(saved.rating, 4);
    assert!(saved.flag.is_none());
}

fn with_newest_wins(enabled: bool, test: impl FnOnce()) {
    rapidroom::TEST_POLICY.with(|policy| {
        let previous = policy.replace(Some(XmpPolicy {
            newest_wins: enabled,
            ..Default::default()
        }));
        test();
        policy.set(previous);
    });
}

#[test]
fn newest_external_stars_keep_the_accompanying_pick_or_reject() {
    with_newest_wins(true, || {
        for (pick, flag) in [(1, ImageFlag::Pick), (-1, ImageFlag::Reject)] {
            let p = Photo::new();
            p.rate(3);
            let local = p.edit(|m| apply_user_rating(m, 4));
            fs::write(
                &p.xmp,
                test_packet(5, false).replace(r#"pick="0""#, &format!(r#"pick="{pick}""#)),
            )
            .unwrap();
            fs::File::open(&p.sidecar)
                .unwrap()
                .set_modified(std::time::SystemTime::UNIX_EPOCH)
                .unwrap();
            assert!(sync_metadata_to_xmp(&p.raw, &p.sidecar, &local, true));
            assert_eq!(p.base().rating, Some(5));
            assert_eq!(p.base().flag, Some(Some(flag)));
            let saved = load_sidecar(&p.sidecar);
            assert_eq!(saved.rating, 5);
            assert_eq!(saved.flag, Some(flag));
        }
    });
}

#[test]
fn local_stars_discard_a_losing_rating_reject() {
    for newest in [false, true] {
        with_newest_wins(newest, || {
            let p = Photo::new();
            p.rate(3);
            fs::write(&p.xmp, test_packet(-1, false)).unwrap();
            fs::File::open(&p.xmp)
                .unwrap()
                .set_modified(std::time::SystemTime::UNIX_EPOCH)
                .unwrap();
            p.rate(5);
            assert_eq!(p.base().rating, Some(5));
            assert_eq!(p.base().flag, Some(None));
            let saved = load_sidecar(&p.sidecar);
            assert_eq!(saved.rating, 5);
            assert!(saved.flag.is_none());
        });
    }
}

#[test]
fn newest_wins_imports_a_flag_only_edit() {
    with_newest_wins(true, || {
        let p = Photo::new();
        p.rate(3);
        fs::write(&p.xmp, test_packet(3, true)).unwrap();
        save_develop(&p);
        assert_eq!(p.base().flag, Some(Some(ImageFlag::Pick)));
        assert_eq!(load_sidecar(&p.sidecar).flag, Some(ImageFlag::Pick));
    });
}

#[test]
fn explicit_rating_clear_discards_a_rating_encoded_reject() {
    for recorded in [false, true] {
        let p = Photo::new();
        if recorded {
            p.rate(3);
        }
        fs::write(&p.xmp, test_packet(-1, false)).unwrap();
        let snapshot = p.edit(|metadata| apply_user_rating(metadata, 0));
        assert!(sync_metadata_to_xmp(&p.raw, &p.sidecar, &snapshot, true));
        assert_eq!(p.base().rating, Some(0), "recorded base: {recorded}");
        assert_eq!(p.base().flag, Some(None), "recorded base: {recorded}");
        let saved = load_sidecar(&p.sidecar);
        assert_eq!(saved.rating, 0);
        assert!(saved.flag.is_none());
    }
}

#[test]
fn local_flag_edits_keep_stars_when_external_rating_reject_loses() {
    for (initial, edited) in [(None, Some(ImageFlag::Pick)), (Some(ImageFlag::Pick), None)] {
        let p = Photo::new();
        p.rate(3);
        if initial.is_some() {
            let snapshot = p.edit(|metadata| sidecar::apply_user_flag(metadata, initial));
            assert!(sync_metadata_to_xmp(&p.raw, &p.sidecar, &snapshot, true));
        }
        fs::write(&p.xmp, test_packet(-1, false)).unwrap();
        let snapshot = p.edit(|metadata| sidecar::apply_user_flag(metadata, edited));
        assert!(sync_metadata_to_xmp(&p.raw, &p.sidecar, &snapshot, true));
        assert_eq!(p.base().rating, Some(3));
        assert_eq!(p.base().flag, Some(edited));
        let saved = load_sidecar(&p.sidecar);
        assert_eq!(saved.rating, 3);
        assert_eq!(saved.flag, edited);
    }
}

#[test]
fn external_rating_only_edit_keeps_a_local_flag_edit() {
    with_newest_wins(true, || {
        for (initial, edited) in [(None, Some(ImageFlag::Pick)), (Some(ImageFlag::Pick), None)] {
            let p = Photo::new();
            p.rate(3);
            if initial.is_some() {
                let snapshot = p.edit(|metadata| sidecar::apply_user_flag(metadata, initial));
                assert!(sync_metadata_to_xmp(&p.raw, &p.sidecar, &snapshot, true));
            }
            fs::write(&p.xmp, test_packet(4, initial.is_some())).unwrap();
            let snapshot = p.edit(|metadata| sidecar::apply_user_flag(metadata, edited));
            assert!(sync_metadata_to_xmp(&p.raw, &p.sidecar, &snapshot, true));
            assert_eq!(p.base().rating, Some(4));
            assert_eq!(p.base().flag, Some(edited));
            let saved = load_sidecar(&p.sidecar);
            assert_eq!(saved.rating, 4);
            assert_eq!(saved.flag, edited);
        }
    });
}

#[test]
fn separate_reject_agreement_allows_a_later_unreject_and_rerate() {
    with_newest_wins(true, || {
        let p = Photo::new();
        p.rate(3);
        fs::write(
            &p.xmp,
            test_packet(5, false).replace(r#"pick="0""#, r#"pick="-1""#),
        )
        .unwrap();
        save_develop(&p);
        assert_eq!(p.base().rating, Some(5));
        assert_eq!(p.base().flag, Some(Some(ImageFlag::Reject)));
        assert_eq!(
            load_sidecar(&p.sidecar).extra[rapidroom::SYNC_BASE_KEY]["rating"],
            5
        );

        fs::write(&p.xmp, test_packet(4, false)).unwrap();
        save_develop(&p);
        assert_eq!(p.base().rating, Some(4));
        assert_eq!(p.base().flag, Some(None));
        let saved = load_sidecar(&p.sidecar);
        assert_eq!(saved.rating, 4);
        assert!(saved.flag.is_none());
        assert_eq!(saved.extra[rapidroom::SYNC_BASE_KEY]["rating"], 4);
    });
}

#[test]
fn culling_resolution_never_reimports_rewritten_or_private_keywords() {
    let check = |local: &[&str], external: &str, private: bool| {
        let p = Photo::new();
        if private {
            let path = vec![external.to_owned()];
            let id = path_key(&path);
            let mut tree = Tree::default();
            tree.nodes.insert(
                id.clone(),
                Node {
                    id,
                    path,
                    name: external.to_owned(),
                    flags: KeywordFlags {
                        private: true,
                        ..Default::default()
                    },
                    synonyms: Vec::new(),
                    parent: None,
                    children: Vec::new(),
                },
            );
            RULES.with(|rules| rules.replace(Some(Arc::new(tree))));
        }
        p.edit(|metadata| {
            metadata.keywords = local.iter().map(|name| vec![(*name).to_owned()]).collect()
        });
        fs::write(&p.xmp, test_packet(4, false).replace("Hawaii", external)).unwrap();
        assert!(write_now(&p.raw, &p.sidecar, true));
        let expected: Vec<Vec<String>> =
            local.iter().map(|name| vec![(*name).to_owned()]).collect();
        assert_eq!(load_sidecar(&p.sidecar).keywords, expected);
        assert_eq!(load_sidecar(&p.sidecar).rating, 4);
        assert_eq!(p.base().known_keywords(), expected);
        assert_eq!(p.base().rating, Some(4));
        let exported: Vec<String> = local.iter().map(|name| (*name).to_owned()).collect();
        assert_eq!(extract_xmp_tags(&p.packet()), exported);
    };
    check(&[], "Deleted", false);
    check(&["Renamed"], "Original", false);
    check(&["Public"], "Secret", true);
}

#[test]
fn omitted_base_attributes_resolve_real_newest_wins_conflicts() {
    with_newest_wins(true, || {
        let labelled = Photo::new();
        labelled.rate(3);
        assert_eq!(labelled.base().label, None);
        assert_eq!(
            load_sidecar(&labelled.sidecar).extra[rapidroom::SYNC_BASE_KEY]["label"],
            ""
        );
        let local = labelled.edit(|metadata| metadata.label = Some("blue".into()));
        fs::write(
            &labelled.xmp,
            labelled
                .packet()
                .replace("xmp:Rating", r#"xmp:Label="Green" xmp:Rating"#),
        )
        .unwrap();
        fs::File::open(&labelled.sidecar)
            .unwrap()
            .set_modified(std::time::SystemTime::UNIX_EPOCH)
            .unwrap();
        assert!(rapidroom::sync_xmp_retaining_subjects(
            &labelled.raw,
            &labelled.sidecar,
            &local,
            false,
            rapidroom::XmpCullingUpdate::AllWithLabelEdit,
            |_| true
        ));
        assert_eq!(labelled.base().label.flatten().as_deref(), Some("green"));
        assert_eq!(
            load_sidecar(&labelled.sidecar).label.as_deref(),
            Some("green")
        );
        drop(labelled);

        let rated = Photo::new();
        let initial = load_sidecar(&rated.sidecar);
        assert!(sync_metadata_to_xmp(
            &rated.raw,
            &rated.sidecar,
            &initial,
            true
        ));
        assert!(!rated.packet().contains("xmp:Rating"));
        assert_eq!(rated.base().rating, None);
        assert_eq!(
            load_sidecar(&rated.sidecar).extra[rapidroom::SYNC_BASE_KEY]["rating"],
            0
        );
        let local = rated.edit(|metadata| apply_user_rating(metadata, 5));
        fs::write(
            &rated.xmp,
            rated
                .packet()
                .replace(r#"rdf:about="""#, r#"rdf:about="" xmp:Rating="4""#),
        )
        .unwrap();
        fs::File::open(&rated.sidecar)
            .unwrap()
            .set_modified(std::time::SystemTime::UNIX_EPOCH)
            .unwrap();
        assert!(sync_metadata_to_xmp(
            &rated.raw,
            &rated.sidecar,
            &local,
            true
        ));
        assert_eq!(rated.base().rating, Some(4));
        assert_eq!(load_sidecar(&rated.sidecar).rating, 4);
    });
}

#[test]
fn separate_flag_conflicts_follow_mtime_on_every_write_path() {
    with_newest_wins(true, || {
        for direct in [false, true] {
            for xmp_newer in [false, true] {
                let p = Photo::new();
                p.rate(3);
                let local =
                    p.edit(|metadata| sidecar::apply_user_flag(metadata, Some(ImageFlag::Pick)));
                fs::write(
                    &p.xmp,
                    test_packet(3, false).replace(r#"pick="0""#, r#"pick="-1""#),
                )
                .unwrap();
                fs::File::open(if xmp_newer { &p.sidecar } else { &p.xmp })
                    .unwrap()
                    .set_modified(std::time::SystemTime::UNIX_EPOCH)
                    .unwrap();
                assert_eq!(
                    fs::metadata(&p.xmp).unwrap().modified().unwrap()
                        > fs::metadata(&p.sidecar).unwrap().modified().unwrap(),
                    xmp_newer
                );
                let expected = if xmp_newer {
                    ImageFlag::Reject
                } else {
                    ImageFlag::Pick
                };
                if direct {
                    assert!(sync_metadata_to_xmp(&p.raw, &p.sidecar, &local, true));
                } else {
                    assert!(write_now(&p.raw, &p.sidecar, false));
                }
                assert_eq!(p.base().rating, Some(3));
                assert_eq!(
                    p.base().flag,
                    Some(Some(expected)),
                    "direct: {direct}, xmp_newer: {xmp_newer}, packet: {}",
                    p.packet()
                );
                let saved = load_sidecar(&p.sidecar);
                assert_eq!(saved.rating, 3);
                assert_eq!(saved.flag, Some(expected));
            }
        }

        let reconciled = Photo::new();
        reconciled.rate(3);
        reconciled.edit(|metadata| sidecar::apply_user_flag(metadata, Some(ImageFlag::Pick)));
        fs::write(
            &reconciled.xmp,
            test_packet(3, false).replace(r#"pick="0""#, r#"pick="-1""#),
        )
        .unwrap();
        fs::File::open(&reconciled.sidecar)
            .unwrap()
            .set_modified(std::time::SystemTime::UNIX_EPOCH)
            .unwrap();
        assert!(
            reconcile_file(&reconciled.raw, &reconciled.sidecar, &reconciled.xmp, true).changed
        );
        assert_eq!(
            load_sidecar(&reconciled.sidecar).flag,
            Some(ImageFlag::Reject)
        );
        assert_eq!(reconciled.base().flag, Some(Some(ImageFlag::Reject)));
    });
}

#[test]
fn non_direct_newest_writes_keep_local_flag_decisions() {
    with_newest_wins(true, || {
        let rated = Photo::new();
        rated.rate(3);
        rated.edit(|metadata| sidecar::apply_user_flag(metadata, Some(ImageFlag::Pick)));
        fs::write(&rated.xmp, test_packet(4, false)).unwrap();
        assert!(write_now(&rated.raw, &rated.sidecar, false));
        assert_eq!(rated.base().rating, Some(4));
        assert_eq!(rated.base().flag, Some(Some(ImageFlag::Pick)));
        assert_eq!(load_sidecar(&rated.sidecar).rating, 4);
        assert_eq!(load_sidecar(&rated.sidecar).flag, Some(ImageFlag::Pick));
        drop(rated);

        let rejected = Photo::new();
        rejected.rate(3);
        rejected.edit(|metadata| {
            metadata.rating = 5;
            sidecar::apply_user_flag(metadata, Some(ImageFlag::Reject));
        });
        fs::write(&rejected.xmp, test_packet(4, true)).unwrap();
        fs::File::open(&rejected.xmp)
            .unwrap()
            .set_modified(std::time::SystemTime::UNIX_EPOCH)
            .unwrap();
        assert!(write_now(&rejected.raw, &rejected.sidecar, false));
        assert_eq!(extract_xmp_rating(&rejected.packet()), Some(-1));
        assert_eq!(rejected.base().flag, Some(Some(ImageFlag::Reject)));
        let saved = load_sidecar(&rejected.sidecar);
        assert_eq!(saved.rating, 5);
        assert_eq!(saved.flag, Some(ImageFlag::Reject));
    });
}

#[test]
fn syncbase_only_fallback_allows_unreject_after_separate_reject() {
    with_newest_wins(true, || {
        let p = Photo::new();
        p.rate(3);
        fs::write(
            &p.xmp,
            test_packet(5, false).replace(r#"pick="0""#, r#"pick="-1""#),
        )
        .unwrap();
        save_develop(&p);
        assert_eq!(p.base().rating, Some(5));
        assert_eq!(
            load_sidecar(&p.sidecar).extra[rapidroom::SYNC_BASE_KEY]["rating"],
            5
        );
        index::note_paths_deleted(std::slice::from_ref(&p.xmp));
        index::drain();
        assert!(index::xmp_state(&p.xmp).is_none());

        fs::write(&p.xmp, test_packet(4, false)).unwrap();
        save_develop(&p);
        assert_eq!(p.base().rating, Some(4));
        assert_eq!(p.base().flag, Some(None));
        let saved = load_sidecar(&p.sidecar);
        assert_eq!(saved.rating, 4);
        assert!(saved.flag.is_none());
        assert_eq!(saved.extra[rapidroom::SYNC_BASE_KEY]["rating"], 4);
    });
}

fn without_pick(packet: String) -> String {
    packet
        .replace(r#" xmpDM:pick="0""#, "")
        .replace(r#" xmpDM:pick="1""#, "")
}

#[test]
fn omitted_pick_in_a_newer_external_edit_keeps_the_local_pick() {
    for newest in [true, false] {
        with_newest_wins(newest, || {
            let p = Photo::new();
            p.rate(3);
            assert_eq!(
                p.base().flag,
                None,
                "RapidRoom omits xmpDM:pick when unflagged"
            );
            p.edit(|metadata| sidecar::apply_user_flag(metadata, Some(ImageFlag::Pick)));
            fs::write(&p.xmp, without_pick(test_packet(4, false))).unwrap();
            fs::File::open(&p.sidecar)
                .unwrap()
                .set_modified(std::time::SystemTime::UNIX_EPOCH)
                .unwrap();
            assert!(write_now(&p.raw, &p.sidecar, false));
            let saved = load_sidecar(&p.sidecar);
            assert_eq!(saved.rating, 4, "newest_wins={newest}");
            assert_eq!(saved.flag, Some(ImageFlag::Pick), "newest_wins={newest}");
            assert_eq!(
                p.base().flag,
                Some(Some(ImageFlag::Pick)),
                "newest_wins={newest}"
            );
        });
    }
}

#[test]
fn external_pick_imports_after_an_explicit_unflag_was_synced() {
    for newest in [true, false] {
        with_newest_wins(newest, || {
            let p = Photo::new();
            p.rate(3);
            let snapshot = p.edit(|metadata| sidecar::apply_user_flag(metadata, None));
            assert!(snapshot.flag_is_explicit);
            assert!(sync_metadata_to_xmp(&p.raw, &p.sidecar, &snapshot, true));
            assert_eq!(p.base().flag, None, "unflag omits xmpDM:pick");
            fs::write(&p.xmp, test_packet(3, true)).unwrap();
            assert!(write_now(&p.raw, &p.sidecar, false));
            let saved = load_sidecar(&p.sidecar);
            assert_eq!(saved.flag, Some(ImageFlag::Pick), "newest_wins={newest}");
            assert!(
                p.packet().contains(r#"xmpDM:pick="1""#),
                "newest_wins={newest}"
            );
        });
    }
}

/// Each photo with the `.xmp` files that can be its own, whichever of the photos are there.
fn for_photos_with_the_same_start(check: impl Fn(&[&str], &HashMap<String, Vec<String>>)) {
    let names = [
        "IMG.ARW",
        "IMG.JPG",
        "img.jpg",
        "IMG.dng",
        "IMG_2.ARW",
        "a.b.CR3",
        "a.b.jpeg",
        "a.jpeg",
    ];
    for present in 1..1usize << names.len() {
        let is_present = |(index, _): &(usize, &&str)| present >> index & 1 == 1;
        let names: Vec<&str> = names
            .iter()
            .enumerate()
            .filter(is_present)
            .map(|(_, name)| *name)
            .collect();
        check(&names, &xmp_owners(names.iter().copied()));
    }
}

#[test]
fn photos_that_can_have_the_same_xmp_share_its_lock() {
    let lock_name = |name: &str| rapidroom::xmp_lock_name(Path::new(name));
    for_photos_with_the_same_start(|_, owners| {
        for (xmp, photos) in owners {
            assert!(photos.iter().all(|name| lock_name(name) == lock_name(xmp)));
        }
    });
    assert_ne!(lock_name("IMG.ARW"), lock_name("IMG_2.ARW"));
}

#[test]
fn a_photo_finds_the_same_xmp_without_sorting_out_the_whole_folder() {
    let dir = tempfile::tempdir().unwrap();
    let xmps = [
        "IMG.xmp",
        "IMG.JPG.xmp",
        "img.ARW.XMP",
        "IMG_2.xmp",
        "a.b.xmp",
        "a.xmp",
    ];
    for name in xmps {
        fs::write(dir.path().join(name), "").unwrap();
    }
    for_photos_with_the_same_start(|names, _| {
        let photos: Vec<_> = names.iter().map(|name| dir.path().join(name)).collect();
        photos
            .iter()
            .for_each(|photo| fs::write(photo, "").unwrap());
        for photo in &photos {
            let alone = targets(photo, Duration::ZERO).unwrap();
            forget_dir(dir.path());
            let whole = targets(photo, LISTING_TTL).unwrap();
            assert_eq!((alone.new, alone.existing), (whole.new, whole.existing));
        }
        photos
            .iter()
            .for_each(|photo| fs::remove_file(photo).unwrap());
    });
}

#[test]
fn a_photo_finds_the_xmp_it_just_got_in_a_folder_listed_before() {
    let dir = tempfile::tempdir().unwrap();
    let photo = dir.path().join("IMG.JPG");
    let xmp = dir.path().join("IMG.xmp");
    fs::write(&photo, "").unwrap();
    assert!(targets(&photo, LISTING_TTL).unwrap().existing.is_empty());
    fs::write(&xmp, "").unwrap();
    rapidroom::note_created(&xmp);
    assert_eq!(targets(&photo, LISTING_TTL).unwrap().existing, [xmp]);
}

/// The AI writes its tags in lower case, and the `.rrdata` has one spelling of a keyword.
#[test]
fn a_keyword_from_another_program_stays_when_the_ai_has_it_too() {
    for own in ["hawaii", "Hawaii"] {
        let p = Photo::new();
        p.edit(|m| m.set_legacy_tags(vec!["hawaii".into(), "sea".into()]));
        fs::write(&p.xmp, test_packet(2, false).replace("Hawaii", own)).unwrap();
        reconcile(&p.raw, &p.sidecar, true);
        p.rate(4);
        assert_eq!(extract_xmp_tags(&p.packet()), [own]);
        assert_eq!(
            load_sidecar(&p.sidecar).legacy_tags().unwrap(),
            [format!("user:{own}"), "sea".to_string()]
        );
    }
}

#[test]
fn a_hidden_character_in_a_text_does_not_stop_the_sidecar() {
    let p = Photo::new();
    p.edit(|m| {
        m.meta.title = "Har\u{2}bour".into();
        m.meta.caption = "Boats\u{b}Wind".into();
        m.meta.keywords = vec![vec!["Bea\u{2}ch".into()]];
    });
    for rating in [4, 5] {
        p.rate(rating);
        let written = p.base();
        assert_eq!(written.rating, Some(rating));
        assert_eq!(written.title.as_deref(), Some("Harbour"));
        assert_eq!(written.caption.as_deref(), Some("Boats\nWind"));
        assert_eq!(extract_xmp_tags(&p.packet()), ["Beach"]);
        assert!(!reconcile(&p.raw, &p.sidecar, true).changed);
    }
}
