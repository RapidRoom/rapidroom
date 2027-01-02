use super::*;
use crate::integrations::immich::rapidroom_test_server::{ID, TestServer, answer};
use serde_json::Value;
use std::collections::BTreeMap;

const ME: &str = "00000000-0000-4000-8000-0000000014a1";
const OTHER: &str = "00000000-0000-4000-8000-0000000014a2";
const UNSEEN: &str = "00000000-0000-4000-8000-0000000014b2";
const EARLIER: &str = "aaaaaaaaaaaaaaaa";
const NOW: &str = "bbbbbbbbbbbbbbbb";
const SENT_AT: &str = "2026-12-01T10:00:00.000Z";

struct Cache(tempfile::TempDir);

impl Cache {
    /// What 2.12 left under the earlier address: a downloaded photo with edits that were sent, a
    /// virtual copy with History, and a photo that was made here.
    fn new() -> Self {
        let cache = Self(tempfile::tempdir().unwrap());
        cache.write(EARLIER, "IMG_1.ARW", "raw");
        cache.write(EARLIER, ".last-used", "IMG_1.ARW");
        cache.write(EARLIER, ".as-downloaded", "{}");
        cache.write(EARLIER, "IMG_1.ARW.a1b2c3.rrdata", r#"{"rating":4}"#);
        cache.write(EARLIER, "IMG_1.ARW.a1b2c3.rrhistory", "history of the copy");
        cache.write(EARLIER, "IMG_1_Denoised.tiff", "denoised");
        cache.write(EARLIER, "IMG_1_Denoised.tiff.rrdata", r#"{"rating":1}"#);
        cache.edit(EARLIER, 2, true);
        cache
    }

    fn write(&self, server: &str, name: &str, text: &str) {
        let file = self.path(server, name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }

    fn path(&self, server: &str, name: &str) -> PathBuf {
        self.0.path().join(server).join(ID).join(name)
    }

    fn read(&self, server: &str, name: &str) -> String {
        fs::read_to_string(self.path(server, name)).unwrap_or_default()
    }

    /// The edits of the photo and their History. `is_sent`: as they are once the server has them.
    fn edit(&self, server: &str, rating: u8, is_sent: bool) {
        let edits = format!(r#"{{"rating":{rating}}}"#);
        self.write(server, "IMG_1.ARW.rrdata", &edits);
        self.write(
            server,
            "IMG_1.ARW.rrhistory",
            &format!("history of {rating}"),
        );
        let photo = self.path(server, "IMG_1.ARW");
        let sent = if is_sent { rating } else { 0 };
        sync::tests_remember(&photo, &json!({ "rating": sent }), SENT_AT, is_sent);
    }

    /// Everything under an address, with its time.
    fn all(&self, server: &str) -> BTreeMap<PathBuf, (Vec<u8>, SystemTime)> {
        walkdir::WalkDir::new(self.0.path().join(server))
            .into_iter()
            .flatten()
            .filter(|file| file.file_type().is_file())
            .map(|file| {
                let time = file.metadata().unwrap().modified().unwrap();
                let bytes = fs::read(file.path()).unwrap();
                (file.into_path(), (bytes, time))
            })
            .collect()
    }

    fn names(&self) -> Vec<String> {
        let mut names = names_in(&self.0.path().join(NOW).join(ID));
        names.retain(|name| !name.starts_with('.'));
        names.sort();
        names
    }

    /// Loads the list as the window does, and returns the requests.
    async fn list(&self, owner: &'static str) -> Vec<String> {
        let server = TestServer::start(move |request| {
            let asset = |id: &str| {
                json!({ "id": id, "type": "IMAGE", "originalFileName": "IMG_1.ARW", "ownerId": owner })
            };
            let body = match request.split(' ').nth(1).unwrap() {
                "/api/users/me" => json!({ "id": ME, "name": "me", "email": "me@example.com" }),
                "/api/stacks" => json!([]),
                "/api/search/metadata" => {
                    json!({ "assets": { "items": [asset(ID)], "nextPage": null } })
                }
                path if path.ends_with(UNSEEN) => asset(UNSEEN),
                _ => return answer(404, "{}"),
            };
            answer(200, &body.to_string())
        })
        .await;
        let client = ImmichClient::new(&server.url, "key").unwrap();
        let filter = resolve::Filter::default();
        let own = self.0.path().join(NOW);
        let listed = resolve::listing(&client, &filter, &own).await.unwrap();
        assert_eq!(listed[0].path, self.path(NOW, "IMG_1.ARW"));
        let asks_for_unseen = || server.requests().iter().any(|r| r.contains(UNSEEN));
        assert!(!asks_for_unseen(), "the list waited for photos of others");
        let folder = |server: &str| self.0.path().join(server).join(UNSEEN);
        let waits = |server: &str| folder(server).join("IMG_1.ARW.rrdata").exists();
        for _ in 0..250 {
            if waits(NOW) || !waits(EARLIER) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        server.requests()
    }

    fn unsent(&self) -> Vec<String> {
        let unsent = sync::unsent_edits(&self.0.path().join(NOW)).into_iter();
        unsent
            .filter(|(_, source)| sync::tests_has_changes(source))
            .map(|(id, _)| id)
            .collect()
    }
}

const ALL: &[&str] = &[
    "IMG_1.ARW",
    "IMG_1.ARW.a1b2c3.rrdata",
    "IMG_1.ARW.a1b2c3.rrhistory",
    "IMG_1.ARW.rrdata",
    "IMG_1.ARW.rrhistory",
    "IMG_1_Denoised.tiff",
    "IMG_1_Denoised.tiff.rrdata",
];

#[tokio::test]
async fn a_new_address_goes_on_with_the_files() {
    let cache = Cache::new();
    let before = cache.all(EARLIER);
    cache.list(ME).await;
    assert_eq!(cache.names(), ALL);
    for name in ALL.iter().chain(&[".last-used", ".as-downloaded"]) {
        assert_eq!(cache.read(NOW, name), cache.read(EARLIER, name), "{name}");
    }
    assert!(cache.unsent().is_empty(), "the server has these edits");
    assert!(cache.all(EARLIER) == before, "the earlier folder changed");

    // What is deleted under the new address doesn't come back.
    fs::remove_file(cache.path(NOW, "IMG_1.ARW.a1b2c3.rrdata")).unwrap();
    cache.list(ME).await;
    assert!(!cache.path(NOW, "IMG_1.ARW.a1b2c3.rrdata").exists());
}

#[tokio::test]
async fn edits_that_were_never_sent_are_sent_from_the_new_address() {
    let cache = Cache::new();
    cache.edit(EARLIER, 5, false);
    // Of a photo that is not in the list.
    let folder = |server: &str| cache.0.path().join(server).join(UNSEEN);
    fs::create_dir_all(folder(EARLIER)).unwrap();
    for (name, text) in [
        (".last-used", "IMG_1.ARW"),
        ("IMG_1.ARW.rrdata", r#"{"rating":3}"#),
    ] {
        fs::write(folder(EARLIER).join(name), text).unwrap();
    }
    cache.list(ME).await;
    assert!(folder(NOW).join("IMG_1.ARW.rrdata").exists());
    let mut unsent = cache.unsent();
    unsent.sort();
    assert_eq!(unsent, [ID, UNSEEN]);
    // Not asked for again with every list.
    let asked = cache.list(ME).await;
    assert!(!asked.iter().any(|request| request.contains(UNSEEN)));
}

#[tokio::test]
async fn edits_in_both_folders_are_kept() {
    let cache = Cache::new();
    cache.edit(EARLIER, 5, false);
    cache.edit(NOW, 1, true);
    cache.list(ME).await;
    assert_eq!(cache.read(NOW, "IMG_1.ARW.rrdata"), r#"{"rating":1}"#);
    assert_eq!(cache.read(NOW, "IMG_1.ARW.rrhistory"), "history of 1");
    let copies = || -> Vec<String> {
        let names = cache.names().into_iter();
        names
            .filter_map(|name| name.strip_suffix(".rrdata").map(str::to_string))
            .filter(|name| name.starts_with("IMG_1.ARW."))
            .collect()
    };
    let kept = copies();
    assert_eq!(kept.len(), 2, "{kept:?}");
    let copy = kept.iter().find(|name| !name.ends_with("a1b2c3")).unwrap();
    let edits: Value = serde_json::from_str(&cache.read(NOW, &format!("{copy}.rrdata"))).unwrap();
    assert_eq!(edits["rating"], 5);
    assert_eq!(
        cache.read(NOW, &format!("{copy}.rrhistory")),
        "history of 5"
    );

    // A crash before the note: the second try makes no second copy.
    fs::remove_file(cache.path(NOW, TAKEN)).unwrap();
    cache.list(ME).await;
    assert_eq!(copies(), kept);
}

#[tokio::test]
async fn a_photo_that_was_only_opened_gets_its_edits() {
    let cache = Cache::new();
    cache.edit(EARLIER, 5, false);
    cache.write(
        NOW,
        "IMG_1.ARW.rrdata",
        r#"{"rating":0,"exif":{"Model":"X"}}"#,
    );
    cache.list(ME).await;
    assert_eq!(cache.names(), ALL);
    assert_eq!(cache.read(NOW, "IMG_1.ARW.rrdata"), r#"{"rating":5}"#);
    assert_eq!(cache.unsent(), [ID]);
}

#[tokio::test]
async fn edits_that_the_server_replaced_make_no_copy() {
    let cache = Cache::new();
    cache.edit(NOW, 1, true);
    cache.list(ME).await;
    assert_eq!(cache.names(), ALL);
    assert_eq!(cache.read(NOW, "IMG_1.ARW.rrdata"), r#"{"rating":1}"#);
}

// The state is written before the edits. Edits without it would be sent over newer ones, and the
// state must not pass for edits that were deleted.
#[tokio::test]
async fn a_crash_in_the_middle_loses_nothing() {
    let cache = Cache::new();
    cache.list(ME).await;
    for name in ["IMG_1.ARW.rrdata", "IMG_1.ARW.a1b2c3.rrdata", TAKEN] {
        fs::remove_file(cache.path(NOW, name)).unwrap();
    }
    assert!(cache.unsent().is_empty());
    cache.list(ME).await;
    assert_eq!(cache.names(), ALL);
}

#[tokio::test]
async fn nothing_that_is_not_proven_is_taken() {
    let taken = async |cache: &Cache, owner| {
        cache.list(owner).await;
        !cache.names().is_empty()
    };
    assert!(taken(&Cache::new(), ME).await);

    let cache = Cache::new();
    let addresses = Addresses {
        users: vec![OTHER.into()],
        earlier: vec![],
    };
    addresses.save(&cache.0.path().join(EARLIER)).unwrap();
    assert!(!taken(&cache, ME).await, "another user was here");

    let cache = Cache::new();
    cache.write(EARLIER, sync::STATE_FILE, r#"{"sharedByOthers":true}"#);
    assert!(!taken(&cache, ME).await, "edits of a guest");

    let cache = Cache::new();
    cache.write(EARLIER, ".last-used", "Other.ARW");
    assert!(!taken(&cache, ME).await, "another name");
}

// Immich refuses edits of a photo in the album of somebody else, so they exist only here.
#[tokio::test]
async fn edits_of_a_photo_of_somebody_else_are_taken_and_stay_here() {
    let cache = Cache::new();
    cache.edit(EARLIER, 5, false);
    let guest = r#"{"sharedByOthers":true}"#;
    cache.write(EARLIER, sync::STATE_FILE, guest);
    cache.list(OTHER).await;
    assert_eq!(cache.names(), ALL);
    assert_eq!(cache.read(NOW, "IMG_1.ARW.rrdata"), r#"{"rating":5}"#);
    assert!(cache.unsent().is_empty(), "they would be sent");
}

// A denoised photo has hundreds of megabytes, and the list waits.
#[cfg(unix)]
#[tokio::test]
async fn photos_take_no_second_place_on_the_disk() {
    use std::os::unix::fs::MetadataExt;
    let cache = Cache::new();
    cache.list(ME).await;
    let file = |server, name| fs::metadata(cache.path(server, name)).unwrap().ino();
    for name in ["IMG_1.ARW", "IMG_1_Denoised.tiff"] {
        assert_eq!(file(NOW, name), file(EARLIER, name), "{name}");
    }
    // These are written again and again.
    let edits = "IMG_1_Denoised.tiff.rrdata";
    assert_ne!(file(NOW, edits), file(EARLIER, edits));
}

// Two addresses in turn can be two servers, one of them a copy of the other.
#[tokio::test]
async fn an_address_that_was_used_later_is_no_earlier_one() {
    let cache = Cache::new();
    cache.edit(NOW, 1, true);
    let state = cache.path(NOW, sync::STATE_FILE);
    let yesterday = SystemTime::now() - Duration::from_secs(86400);
    let times = fs::FileTimes::new().set_modified(yesterday);
    fs::set_times(state, times).unwrap();
    cache.list(ME).await;
    assert_eq!(cache.names(), ["IMG_1.ARW.rrdata", "IMG_1.ARW.rrhistory"]);
}
