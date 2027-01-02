//! Files, albums and stacks against a stand-in for the server.

use super::client::ImmichClient;
use super::*;
use std::sync::Mutex;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const ONE: &str = "00000000-0000-4000-8000-000000000001";
const TWO: &str = "00000000-0000-4000-8000-000000000002";
const NEW: &str = "00000000-0000-4000-8000-00000000000a";
const NEWER: &str = "00000000-0000-4000-8000-00000000000b";
const ALBUM: &str = "00000000-0000-4000-8000-0000000000aa";

struct Server {
    client: ImmichClient,
    asked: Arc<Mutex<Vec<String>>>,
}

impl Server {
    /// `answer` gets the request and gives the whole response.
    async fn new(answer: impl Fn(&str) -> Vec<u8> + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let asked = Arc::new(Mutex::new(Vec::new()));
        let (log, answer) = (asked.clone(), Arc::new(answer));
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let (log, answer) = (log.clone(), answer.clone());
                tokio::spawn(async move {
                    let request = read_request(&mut stream).await;
                    log.lock().unwrap().push(request.clone());
                    // Two exports at once must be able to meet.
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                    let _ = stream.write_all(&answer(&request)).await;
                });
            }
        });
        Self {
            client: ImmichClient::new(&url, "test-key").unwrap(),
            asked,
        }
    }

    fn asked(&self, start: &str) -> usize {
        let asked = self.asked.lock().unwrap();
        asked.iter().filter(|r| r.starts_with(start)).count()
    }
}

async fn read_request(stream: &mut TcpStream) -> String {
    let mut request = Vec::new();
    let mut chunk = [0; 4096];
    loop {
        let text = String::from_utf8_lossy(&request).into_owned();
        if let Some((head, body)) = text.split_once("\r\n\r\n") {
            let length = head.lines().find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().unwrap())
            });
            if body.len() >= length.unwrap_or(0) {
                return text;
            }
        }
        match stream.read(&mut chunk).await {
            Ok(read) if read > 0 => request.extend_from_slice(&chunk[..read]),
            _ => return text,
        }
    }
}

fn response(status: &str, headers: &[&str], body: &[u8]) -> Vec<u8> {
    let headers: String = headers
        .iter()
        .map(|header| format!("{header}\r\n"))
        .collect();
    let head = format!("HTTP/1.1 {status}\r\n{headers}Connection: close\r\n\r\n");
    [head.as_bytes(), body].concat()
}

fn json_answer(body: &str) -> Vec<u8> {
    let length = format!("Content-Length: {}", body.len());
    response(
        "200 OK",
        &["Content-Type: application/json", &length],
        body.as_bytes(),
    )
}

/// What an album says about one photo (Immich 2.5 to 4.0, `BulkIdResponseDto`).
fn about(id: &str, error: Option<&str>) -> String {
    match error {
        Some(error) => format!(r#"[{{"id":"{id}","success":false,"error":"{error}"}}]"#),
        None => format!(r#"[{{"id":"{id}","success":true}}]"#),
    }
}

// #1413: the export is deleted here after an `Ok`.
#[tokio::test]
async fn an_export_that_its_album_refuses_is_an_error() {
    let refusing = async |answer: String| {
        let server = Server::new(move |_| json_answer(&answer)).await;
        uploads::place_export(&server.client, NEW, Some(ALBUM), None).await
    };
    assert!(refusing(about(NEW, Some("no_permission"))).await.is_err());
    // No word about the photo.
    assert!(refusing("[]".into()).await.is_err());
    assert_eq!(refusing(about(NEW, None)).await, Ok(()));
    // It is in the album already.
    assert_eq!(refusing(about(NEW, Some("duplicate"))).await, Ok(()));
}

// #1413: Immich answers with the original when the export is the same file.
#[tokio::test]
async fn an_export_that_is_the_original_goes_to_the_album_too() {
    let server = Server::new(|_| json_answer(&about(ONE, None))).await;
    let original = Some(ONE.to_string());
    uploads::place_export(&server.client, ONE, Some(ALBUM), original)
        .await
        .unwrap();
    assert_eq!(server.asked(&format!("PUT /api/albums/{ALBUM}/assets")), 1);
    assert_eq!(server.asked("POST /api/stacks"), 0);
}

// #1413: a photo of somebody else in a shared album.
#[tokio::test]
async fn an_album_names_the_photos_that_it_kept() {
    let server = Server::new(|request| {
        json_answer(&if request.starts_with("GET /api/stacks") {
            let asset =
                |id| format!(r#"{{"id":"{id}","type":"IMAGE","originalFileName":"a.jpg"}}"#);
            let assets = [asset(TWO), asset(NEW)].join(",");
            format!(r#"[{{"primaryAssetId":"{TWO}","assets":[{assets}]}}]"#)
        } else {
            let say = |id, error| about(id, error).trim_matches(['[', ']']).to_string();
            let answers = [
                say(ONE, None),
                say(TWO, Some("not_found")),
                say(NEW, Some("no_permission")),
            ];
            format!("[{}]", answers.join(","))
        })
    })
    .await;
    let photo = |path: &str, id: &str| (path.to_string(), id.to_string());
    let kept = commands::take_out(
        &server.client,
        ALBUM,
        vec![photo("one.jpg", ONE), photo("two.jpg", TWO)],
    );
    assert_eq!(kept.await.unwrap(), ["two.jpg"]);
}

/// A photo of an external library: its checksum is that of the path, also in Immich 4.0.
fn external(modified: &str) -> registry::AssetDetails {
    let digest = ring::digest::digest(
        &ring::digest::SHA1_FOR_LEGACY_USE_ONLY,
        b"path:/photos/IMG_1.ARW",
    );
    registry::AssetDetails {
        modified: Some(modified.to_string()),
        checksum: Some(hex::encode(digest)),
        original_path: Some("/photos/IMG_1.ARW".to_string()),
    }
}

fn managed(modified: &str, content: &[u8]) -> registry::AssetDetails {
    let digest = ring::digest::digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, content);
    registry::AssetDetails {
        modified: Some(modified.to_string()),
        checksum: Some(hex::encode(digest)),
        original_path: Some("/upload/0001.ARW".to_string()),
    }
}

const TAKEN: &str = "2025-06-01T10:00:00.000Z";
const LATER: &str = "2025-07-01T10:00:00.000Z";

async fn store(server: &Server, id: &str, folder: &Path) -> Result<Vec<u8>, String> {
    let photo = folder.join("IMG_1.ARW");
    files::store_original(&server.client, id, &photo, &mut |_, _| {})
        .await
        .inspect_err(|_| assert!(!photo.exists()))
        .map(|()| std::fs::read(&photo).unwrap())
}

fn asset_answer(id: &str, more: &str) -> Vec<u8> {
    json_answer(&format!(
        r#"{{"id":"{id}","type":"IMAGE","originalFileName":"IMG_1.ARW",{more}}}"#
    ))
}

// #1411: nothing in the answer says how long the file is, and nothing in the list either.
#[tokio::test]
async fn a_half_file_of_an_external_library_is_refused() {
    const ID: &str = "00000000-0000-4000-8000-000000001411";
    registry::set_details(ID, external(TAKEN));
    let sent = async |body: &'static [u8]| {
        let server = Server::new(move |request| {
            if request.contains("/original") {
                response("200 OK", &["Content-Type: image/x-sony-arw"], body)
            } else {
                asset_answer(ID, r#""exifInfo":{"fileSizeInByte":10}"#)
            }
        })
        .await;
        let folder = tempfile::tempdir().unwrap();
        store(&server, ID, folder.path()).await
    };
    let error = sent(b"half").await.unwrap_err();
    assert!(error.contains("4 of 10"), "{error}");
    assert_eq!(sent(b"whole file").await.unwrap(), b"whole file");
    // It can have grown since Immich last read the library.
    assert_eq!(sent(b"whole new file").await.unwrap(), b"whole new file");
}

// #1411: no further question for a file whose length is known.
#[tokio::test]
async fn a_web_page_is_not_taken_for_the_photo() {
    const ID: &str = "00000000-0000-4000-8000-000000001412";
    registry::set_details(ID, external(TAKEN));
    let sent = async |kind: &'static str| {
        let server =
            Server::new(move |_| response("200 OK", &[kind, "Content-Length: 4"], b"<a/>")).await;
        let folder = tempfile::tempdir().unwrap();
        let stored = store(&server, ID, folder.path()).await;
        assert_eq!(server.asked.lock().unwrap().len(), 1);
        stored
    };
    assert!(
        sent("Content-Type: text/html; charset=utf-8")
            .await
            .is_err()
    );
    assert!(sent("Content-Type: application/json").await.is_err());
    assert!(sent("Content-Type: image/jpeg").await.is_ok());
    assert!(sent("Content-Type: application/octet-stream").await.is_ok());
    assert!(sent("X-Kind: none").await.is_ok());
}

// #1411: the part is from before the file was replaced.
#[tokio::test]
async fn a_download_only_goes_on_with_a_part_of_the_same_file() {
    const ID: &str = "00000000-0000-4000-8000-000000001413";
    registry::set_details(ID, external(TAKEN));
    let server = Server::new(|request| {
        let (status, headers, body): (_, &[&str], &[u8]) = if request.contains("range: bytes=4-") {
            let range = &[
                "ETag: \"new\"",
                "Content-Range: bytes 4-7/8",
                "Content-Length: 4",
            ];
            ("206 Partial Content", range, b"new2")
        } else {
            (
                "200 OK",
                &["ETag: \"new\"", "Content-Length: 8"],
                b"new1new2",
            )
        };
        response(status, headers, body)
    })
    .await;
    for (version, requests) in [(Some("\"old\""), 2), (None, 2), (Some("\"new\""), 1)] {
        let folder = tempfile::tempdir().unwrap();
        let partial = files::partial_path(&folder.path().join("IMG_1.ARW"), ID).unwrap();
        let part = if requests == 1 { b"new1" } else { b"old1" };
        std::fs::write(&partial, part).unwrap();
        if let Some(version) = version {
            std::fs::write(client::version_file(&partial), version).unwrap();
        }
        let before = server.asked("GET");
        let stored = store(&server, ID, folder.path()).await.unwrap();
        assert_eq!(stored, b"new1new2", "{version:?}");
        assert_eq!(server.asked("GET") - before, requests, "{version:?}");
        let left = std::fs::read_dir(folder.path()).unwrap().count();
        assert_eq!(
            left, 3,
            "the photo and the notes of its use and its download"
        );
    }
}

/// What real servers say when the rest of a whole file is asked for (#1430).
const NO_REST: [(&str, &str, &str); 2] = [
    ("4.0.1", "404 Not Found", r#"{"message":"Not Found"}"#),
    (
        "2.5.0",
        "500 Internal Server Error",
        r#"{"message":"Internal server error","statusCode":500,"correlationId":"i5zf3zga"}"#,
    ),
];

fn refusal(status: &str, body: &str) -> Vec<u8> {
    let length = format!("Content-Length: {}", body.len());
    let headers = [
        "Content-Type: application/json",
        "Content-Range: bytes */8",
        &length,
    ];
    response(status, &headers, body.as_bytes())
}

/// Starts with the whole photo in the part, as when the app ended before the last step.
async fn with_whole_part(server: &Server, id: &str) -> Result<Vec<u8>, String> {
    registry::set_details(id, external(TAKEN));
    let folder = tempfile::tempdir().unwrap();
    let partial = files::partial_path(&folder.path().join("IMG_1.ARW"), id).unwrap();
    std::fs::write(&partial, b"new1new2").unwrap();
    std::fs::write(client::version_file(&partial), "\"new\"").unwrap();
    let stored = store(server, id, folder.path()).await;
    assert_eq!(partial.exists(), stored.is_err());
    stored
}

// #1430: the photo could never be opened again.
#[tokio::test]
async fn a_part_that_is_whole_already_is_fetched_from_the_start() {
    const ID: &str = "00000000-0000-4000-8000-000000001430";
    for (version, status, body) in NO_REST {
        let server = Server::new(move |request| {
            if request.contains("range: bytes=8-") {
                refusal(status, body)
            } else {
                response(
                    "200 OK",
                    &["ETag: \"new\"", "Content-Length: 8"],
                    b"new1new2",
                )
            }
        })
        .await;
        let stored = with_whole_part(&server, ID).await;
        assert_eq!(stored.as_deref(), Ok(&b"new1new2"[..]), "{version}");
        assert_eq!(server.asked("GET"), 2, "{version}");
    }
}

// #1430: asked once more, not for ever, and not at all with a key that is refused.
#[tokio::test]
async fn a_photo_that_is_gone_or_refused_gives_its_message() {
    const ID: &str = "00000000-0000-4000-8000-000000001431";
    let missing = r#"{"message":"Missing required permission: asset.download"}"#;
    let gone = NO_REST.map(|(_, status, body)| (status, body, 2));
    let refused = [
        ("401 Unauthorized", r#"{"message":"Invalid API key"}"#, 1),
        ("403 Forbidden", missing, 1),
    ];
    for (status, body, requests) in gone.into_iter().chain(refused) {
        let server = Server::new(move |_| refusal(status, body)).await;
        let error = with_whole_part(&server, ID).await.unwrap_err();
        assert!(
            error.contains(&status[..3]) && error.contains(body),
            "{error}"
        );
        assert_eq!(server.asked("GET"), requests, "{status}");
    }
}

// #1411: the list is from before it was replaced.
#[tokio::test]
async fn a_photo_replaced_after_the_list_was_read_is_downloaded_once() {
    const ID: &str = "00000000-0000-4000-8000-000000001414";
    registry::set_details(ID, managed(TAKEN, b"old file"));
    let server = Server::new(|request| {
        if request.contains("/original") {
            return response("200 OK", &["Content-Length: 8"], b"new file");
        }
        let now = managed(LATER, b"new file");
        let checksum = now.checksum.unwrap();
        asset_answer(
            ID,
            &format!(r#""checksum":"{checksum}","fileModifiedAt":"{LATER}""#),
        )
    })
    .await;
    let folder = tempfile::tempdir().unwrap();
    assert_eq!(
        store(&server, ID, folder.path()).await.unwrap(),
        b"new file"
    );
    assert_eq!(server.asked(&format!("GET /api/assets/{ID}/original")), 1);
    // The next opening finds nothing newer.
    let photo = folder.path().join("IMG_1.ARW");
    assert!(!files::is_replaced(&photo, ID).await);
}

fn set_date(photo: &Path, date: &str) {
    let date = chrono::DateTime::parse_from_rfc3339(date).unwrap();
    let file = std::fs::File::options().write(true).open(photo).unwrap();
    file.set_modified(date.into()).unwrap();
}

/// Downloads `content`, the file of a photo from `TAKEN`, and gives its path.
async fn downloaded(id: &str, content: &'static [u8], folder: &Path) -> PathBuf {
    registry::set_details(id, external(TAKEN));
    let server = Server::new(move |_| {
        let length = format!("Content-Length: {}", content.len());
        response("200 OK", &[&length], content)
    })
    .await;
    store(&server, id, folder).await.unwrap();
    folder.join("IMG_1.ARW")
}

// #1411
#[tokio::test]
async fn only_a_photo_that_changed_there_and_not_here_is_fetched_again() {
    const ID: &str = "00000000-0000-4000-8000-000000001415";
    let folder = tempfile::tempdir().unwrap();
    let photo = downloaded(ID, b"photo", folder.path()).await;
    let replaced = async |details| {
        registry::set_details(ID, details);
        files::is_replaced(&photo, ID).await
    };
    assert!(!replaced(external(TAKEN)).await);
    assert!(replaced(external(LATER)).await);
    assert!(replaced(managed(LATER, b"other")).await);
    // The same file with another date: that is noted, so that it is not read each time.
    assert!(!replaced(managed(LATER, b"photo")).await);
    assert!(!replaced(external(LATER)).await);
    // Another program changed a letter and kept the date.
    std::fs::write(&photo, b"Photo").unwrap();
    set_date(&photo, TAKEN);
    assert!(!replaced(external(TAKEN)).await);
    assert!(!replaced(managed(TAKEN, b"other")).await);
}

// #1411: a restored backup or a new disk gives the files new creation dates and keeps the others.
#[tokio::test]
async fn a_file_that_was_changed_here_stays_when_its_folder_is_restored() {
    const ID: &str = "00000000-0000-4000-8000-000000001419";
    let folder = tempfile::tempdir().unwrap();
    let photo = downloaded(ID, b"photo", folder.path()).await;
    std::fs::remove_file(&photo).unwrap();
    std::fs::write(&photo, b"changed here").unwrap();
    set_date(&photo, "2025-08-01T10:00:00.000Z");
    assert!(!files::is_replaced(&photo, ID).await);
    registry::set_details(ID, external(LATER));
    assert!(!files::is_replaced(&photo, ID).await);
}

// #1411
#[tokio::test]
async fn a_file_that_is_changed_here_during_the_download_stays() {
    const ID: &str = "00000000-0000-4000-8000-000000001418";
    let folder = tempfile::tempdir().unwrap();
    let photo = downloaded(ID, b"photo", folder.path()).await;
    registry::set_details(ID, external(LATER));
    assert!(files::is_replaced(&photo, ID).await);
    let here = photo.clone();
    let server = Server::new(move |_| {
        std::fs::write(&here, b"changed here").unwrap();
        response("200 OK", &["Content-Length: 3"], b"new")
    })
    .await;
    let kept = store(&server, ID, folder.path()).await.unwrap();
    assert_eq!(kept, b"changed here");
}

// #1411
#[test]
fn a_photo_turned_in_immich_gets_a_new_picture() {
    const ID: &str = "00000000-0000-4000-8000-000000001416";
    let files = || thumbnails::cache_files(Path::new("/thumbs"), ID);
    let unknown = files();
    registry::set_picture(ID, Some("3OcRJYB4d3h/iIeHeEh3eIhw+j2w"));
    let upright = files();
    assert_eq!(upright, files());
    registry::set_picture(ID, Some("1QcSHQRnh493V4dIh4eXh1h4kJUI"));
    assert!(upright != files() && unknown != files() && upright[0] != upright[1]);
}

// #1415: a photo and its virtual copy. Immich takes a photo out of the stack it is in, and brings
// the rest of that stack only for its first one (`stack.repository.ts`, 2.5 to 4.0).
#[tokio::test(flavor = "multi_thread")]
async fn two_exports_of_one_photo_end_up_in_one_stack() {
    let stack = Arc::new(Mutex::new(Vec::<String>::new()));
    let kept = stack.clone();
    let server = Server::new(move |request| {
        let mut stack = kept.lock().unwrap();
        if request.starts_with("POST /api/stacks") {
            let body = request.split_once("\r\n\r\n").unwrap().1;
            let body: serde_json::Value = serde_json::from_str(body).unwrap();
            let ids = body["assetIds"].as_array().unwrap();
            let mut ids: Vec<String> = ids
                .iter()
                .map(|id| id.as_str().unwrap().to_string())
                .collect();
            if stack.first().is_some_and(|first| ids.contains(first)) {
                ids.extend(stack.drain(..));
                let mut seen = HashSet::new();
                ids.retain(|id| seen.insert(id.clone()));
            }
            *stack = ids;
            return json_answer("{}");
        }
        if stack.is_empty() {
            return json_answer("[]");
        }
        let assets: Vec<_> = stack
            .iter()
            .map(|id| format!(r#"{{"id":"{id}","type":"IMAGE","originalFileName":"a.jpg"}}"#))
            .collect();
        let (first, assets) = (&stack[0], assets.join(","));
        json_answer(&format!(
            r#"[{{"primaryAssetId":"{first}","assets":[{assets}]}}]"#
        ))
    })
    .await;
    let export = |id| uploads::place_export(&server.client, id, None, Some(ONE.to_string()));
    let (first, second) = tokio::join!(export(NEW), export(NEWER));
    first.and(second).unwrap();
    let mut stack = stack.lock().unwrap().clone();
    stack.sort();
    assert_eq!(stack, [ONE, NEW, NEWER]);
}

// #1416
#[tokio::test]
async fn a_photo_that_immich_refuses_to_delete_stays_a_photo_of_immich() {
    const ID: &str = "00000000-0000-4000-8000-000000001417";
    let photo = PathBuf::from("/cache/1416/IMG_1.ARW");
    let list = || {
        registry::insert(
            photo.clone(),
            registry::RemoteImage {
                asset_id: ID.into(),
                listed_asset_id: ID.into(),
                album_id: None,
            },
        );
    };
    list();
    let sent = async |status: &'static str| {
        let server = Server::new(move |_| response(status, &["Content-Length: 0"], b"")).await;
        trash::send(&server.client, std::slice::from_ref(&photo), false).await
    };
    assert!(sent("400 Bad Request").await.is_err());
    assert!(registry::get(&photo).is_some());
    assert_eq!(sent("204 No Content").await, Ok(()));
    assert!(registry::get(&photo).is_none());
}

// #1416
#[tokio::test]
async fn a_photo_with_a_hidden_video_is_listed_as_in_no_album() {
    let listed = async |more: &'static str| {
        let server = Server::new(move |request| {
            let photo = format!(r#"{{"id":"{ONE}","type":"IMAGE","originalFileName":"a.jpg"}}"#);
            json_answer(&if request.starts_with("GET /api/stacks") {
                let other = format!(
                    r#"{{"id":"{TWO}","type":"VIDEO","originalFileName":"a.mov","visibility":"{more}"}}"#
                );
                format!(r#"[{{"primaryAssetId":"{ONE}","assets":[{photo},{other}]}}]"#)
            } else {
                format!(r#"{{"assets":{{"items":[{photo}],"nextPage":null}}}}"#)
            })
        })
        .await;
        let filter = resolve::Filter {
            not_in_album: true,
            ..Default::default()
        };
        let found = resolve::listing(&server.client, &filter, Path::new("/cache")).await;
        found.unwrap().len()
    };
    assert_eq!(listed("hidden").await, 1);
    assert_eq!(listed("archive").await, 1);
    // That one is in an album.
    assert_eq!(listed("timeline").await, 0);
}

// #1416: the list is read again during a slow delete, which Immich then refuses.
#[tokio::test(flavor = "multi_thread")]
async fn a_photo_stays_in_the_list_until_immich_has_deleted_it() {
    let photo = PathBuf::from("/cache/1416-slow/IMG_1.ARW");
    registry::insert(
        photo.clone(),
        registry::RemoteImage {
            asset_id: TWO.into(),
            listed_asset_id: TWO.into(),
            album_id: None,
        },
    );
    let server = Server::new(|request| {
        if request.starts_with("DELETE") {
            std::thread::sleep(std::time::Duration::from_millis(500));
            return response("400 Bad Request", &["Content-Length: 0"], b"");
        }
        json_answer(&if request.starts_with("GET /api/stacks") {
            "[]".into()
        } else {
            let photo = format!(r#"{{"id":"{TWO}","type":"IMAGE","originalFileName":"a.jpg"}}"#);
            format!(r#"{{"assets":{{"items":[{photo}],"nextPage":null}}}}"#)
        })
    })
    .await;
    let filter = resolve::Filter::default();
    let (deleted, listed) = tokio::join!(
        trash::send(&server.client, std::slice::from_ref(&photo), false),
        resolve::listing(&server.client, &filter, Path::new("/cache")),
    );
    assert!(deleted.is_err());
    assert_eq!(listed.unwrap().len(), 1);
    registry::remove(&photo);
}
