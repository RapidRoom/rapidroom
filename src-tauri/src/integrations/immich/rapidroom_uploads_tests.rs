use super::*;
use crate::catalog::keywords::{KeywordFlags, Node, Tree, path_key};
use crate::metadata::xmp::rapidroom_tests::RULES;
use crate::metadata::xmp::rapidroom_tests::seed::{Listed, xmp_sync};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[test]
fn failed_photo_upload_keeps_the_output_and_success_removes_it() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("photo.jpg");
    std::fs::write(&output, b"rendered").unwrap();
    let error = complete_export(&output, Err("network unavailable".into())).unwrap_err();
    assert!(output.exists());
    assert!(error.contains("network unavailable"));
    assert!(error.contains(&output.to_string_lossy().into_owned()));

    complete_export(&output, Ok(())).unwrap();
    assert!(!output.exists());
}

#[test]
fn finishing_an_empty_export_releases_its_target_and_folder() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("batch");
    std::fs::create_dir(&folder).unwrap();
    EXPORT_TARGETS.lock().unwrap().insert(
        folder.clone(),
        ExportTarget {
            album: ExportAlbum::None,
            with_original: false,
        },
    );
    assert!(export_target(&folder.join("photo.jpg")).is_some());
    finish_export(&folder);
    assert!(export_target(&folder.join("photo.jpg")).is_none());
    assert!(!folder.exists());
}

#[tokio::test]
async fn uploaded_cache_path_uses_the_server_asset_name() {
    const ID: &str = "00000000-0000-0000-0000-000000000001";
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut request = [0; 2048];
        let _ = stream.read(&mut request).await.unwrap();
        let body =
            format!(r#"{{"id":"{ID}","type":"IMAGE","originalFileName":"Server:Name.ARW"}}"#);
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(response.as_bytes()).await.unwrap();
    });
    let cache_dir = tempfile::tempdir().unwrap();
    let session = Session {
        settings: crate::integrations::immich::ImmichSettings::default(),
        client: Arc::new(ImmichClient::new(&format!("http://{address}"), "test-key").unwrap()),
        server: "test".into(),
        cache_dir: cache_dir.path().to_path_buf(),
    };

    let target = uploaded_cache_path(&session, ID).await.unwrap();
    assert_eq!(target, cache_dir.path().join(ID).join("Server_Name.ARW"));
    server.await.unwrap();
}

#[tokio::test]
async fn an_upload_with_a_sidecar_sends_the_packet_too() {
    let dir = tempfile::tempdir().unwrap();
    let photo = dir.path().join("IMG.jpg");
    std::fs::write(&photo, b"photo").unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        let mut chunk = [0; 4096];
        while !String::from_utf8_lossy(&request).contains("<xmp-packet/>") {
            let read = stream.read(&mut chunk).await.unwrap();
            assert!(read > 0, "the request ended without the packet");
            request.extend_from_slice(&chunk[..read]);
        }
        let body = r#"{"id":"00000000-0000-0000-0000-000000000001","status":"created"}"#;
        let response = format!(
            "HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(response.as_bytes()).await.unwrap();
        String::from_utf8_lossy(&request).into_owned()
    });

    let client = ImmichClient::new(&format!("http://{address}"), "test-key").unwrap();
    let sidecar = Some("<xmp-packet/>".to_string());
    let date = "2026-01-01T00:00:00Z";
    client
        .upload_with_sidecar(&photo, sidecar, date, date, |_, _| {})
        .await
        .unwrap();
    let request = server.await.unwrap();
    assert!(request.contains(r#"name="sidecarData"; filename="IMG.jpg.xmp""#));
}

/// Another program's `.xmp`, newer than what RapidRoom recorded.
const OUTSIDE: &str = r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:lr="http://ns.adobe.com/lightroom/1.0/" xmlns:photoshop="http://ns.adobe.com/photoshop/1.0/"><rdf:Description rdf:about="" xmp:Rating="3" photoshop:City="Hilo"><dc:subject><rdf:Bag><rdf:li>Lava</rdf:li><rdf:li>Family</rdf:li><rdf:li>Anna</rdf:li></rdf:Bag></dc:subject><lr:hierarchicalSubject><rdf:Bag><rdf:li>Family|Anna</rdf:li></rdf:Bag></lr:hierarchicalSubject><dc:title><rdf:Alt><rdf:li xml:lang="x-default">Outside title</rdf:li></rdf:Alt></dc:title><dc:creator><rdf:Seq><rdf:li>Some Author</rdf:li></rdf:Seq></dc:creator></rdf:Description></rdf:RDF>"#;

#[test]
fn private_keywords_that_only_the_xmp_has_stay_home() {
    let p = Listed::new("IMG.ARW");
    std::fs::write(&p.xmp, OUTSIDE).unwrap();
    let path = vec!["Family".to_string()];
    let id = path_key(&path);
    let node = Node {
        id: id.clone(),
        name: path[0].clone(),
        path,
        flags: KeywordFlags {
            private: true,
            ..Default::default()
        },
        synonyms: Vec::new(),
        parent: None,
        children: Vec::new(),
    };
    let mut tree = Tree::default();
    tree.nodes.insert(id, node);
    RULES.with(|rules| rules.replace(Some(std::sync::Arc::new(tree))));
    let sent = xmp_to_send(&p.photo);
    RULES.with(|rules| rules.replace(None));
    let sent = sent.unwrap();
    assert!(sent.contains(">Lava<"), "{sent}");
    assert!(!sent.contains("Family") && !sent.contains("Anna"), "{sent}");
}

#[test]
fn a_cleared_title_and_a_removed_location_stay_home() {
    let p = Listed::new("IMG.ARW");
    std::fs::write(&p.xmp, OUTSIDE).unwrap();
    // Read first, as when the photo was on screen before the user removed the values.
    let sent = xmp_to_send(&p.photo).unwrap();
    assert!(
        sent.contains("Outside title") && sent.contains("Hilo"),
        "{sent}"
    );
    crate::metadata::sidecar::update_sidecar_file(&p.sidecar, |metadata| {
        metadata.meta.title.clear();
        metadata.meta.location = None;
        metadata.meta.cleared = vec!["title".into(), "location".into()];
        metadata.meta.caption = "Not yet in the .xmp".into();
    })
    .unwrap();
    let sent = xmp_to_send(&p.photo).unwrap();
    assert!(!sent.contains("Outside title"), "{sent}");
    assert!(!sent.contains("Hilo"), "{sent}");
    assert!(sent.contains(">Some Author<"), "{sent}");
    assert!(sent.contains(">Not yet in the .xmp<"), "{sent}");
}

#[test]
fn an_xmp_that_cannot_be_used_is_left_out() {
    let p = Listed::new("IMG.ARW");
    assert!(xmp_to_send(&p.photo).is_some());
    std::fs::write(&p.xmp, "<rdf:RDF").unwrap();
    assert_eq!(xmp_to_send(&p.photo), None);
    let huge = std::fs::File::create(&p.xmp).unwrap();
    huge.set_len(crate::metadata::xmp_dom::MAX_BYTES as u64 + 1)
        .unwrap();
    assert_eq!(xmp_to_send(&p.photo), None);
    std::fs::remove_file(&p.xmp).unwrap();
    std::fs::create_dir(&p.xmp).unwrap();
    assert_eq!(xmp_to_send(&p.photo), None);
}

#[test]
fn no_xmp_goes_to_immich_while_xmp_sync_is_off() {
    let p = Listed::new("IMG.ARW");
    xmp_sync(false);
    assert_eq!(xmp_to_send(&p.photo), None);
}

// #1303: Immich answers "duplicate" for a file whose photo lies in its trash too.
#[tokio::test]
async fn an_upload_of_a_photo_in_immichs_trash_takes_it_out() {
    let dir = tempfile::tempdir().unwrap();
    let photo = dir.path().join("IMG.jpg");
    std::fs::write(&photo, b"photo").unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    const ID: &str = "00000000-0000-0000-0000-000000000001";
    let server = tokio::spawn(async move {
        let asset = format!(
            r#"{{"id":"{ID}","type":"IMAGE","originalFileName":"IMG.jpg","isTrashed":true}}"#
        );
        let duplicate = format!(r#"{{"id":"{ID}","status":"duplicate"}}"#);
        let mut asked = Vec::new();
        for (body, end) in [
            (duplicate, "--\r\n"),
            (asset, "\r\n\r\n"),
            ("{}".into(), "]}"),
        ] {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut chunk = [0; 4096];
            while !String::from_utf8_lossy(&request).ends_with(end) {
                let read = stream.read(&mut chunk).await.unwrap();
                assert!(read > 0, "the request ended early");
                request.extend_from_slice(&chunk[..read]);
            }
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).await.unwrap();
            let request = String::from_utf8_lossy(&request).into_owned();
            asked.push(request.lines().next().unwrap().to_string());
        }
        asked
    });

    let client = ImmichClient::new(&format!("http://{address}"), "test-key").unwrap();
    let date = "2026-01-01T00:00:00Z";
    let uploaded = client.upload(&photo, date, date, |_, _| {}).await.unwrap();
    assert_eq!(uploaded.id, ID);
    let asked = tokio::time::timeout(Duration::from_secs(20), server)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(asked[2], "POST /api/trash/restore/assets HTTP/1.1");
}

#[tokio::test]
async fn an_export_without_a_date_inside_goes_to_the_day_it_was_taken() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("IMG.jpg");
    std::fs::write(&source, b"photo").unwrap();
    let sidecar = crate::metadata::sidecar::get_primary_sidecar_path(&source);
    std::fs::write(
        &sidecar,
        r#"{"version":1,"rating":0,"adjustments":{},"exif":{"DateTimeOriginal":"2025:06:01 20:15:00","OffsetTimeOriginal":"-10:00"}}"#,
    )
    .unwrap();
    let output = dir.path().join("IMG_edited.avif");
    std::fs::write(&output, b"rendered-avif").unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        let mut chunk = [0; 4096];
        while !String::from_utf8_lossy(&request).contains("rendered-avif") {
            let read = stream.read(&mut chunk).await.unwrap();
            assert!(read > 0, "the request ended without the photo");
            request.extend_from_slice(&chunk[..read]);
        }
        let body = r#"{"id":"00000000-0000-0000-0000-000000000001","status":"created"}"#;
        let response = format!(
            "HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(response.as_bytes()).await.unwrap();
        String::from_utf8_lossy(&request).into_owned()
    });

    let client = ImmichClient::new(&format!("http://{address}"), "test-key").unwrap();
    send_photo(&client, &source, &output).await.unwrap();
    let request = server.await.unwrap();
    let created = request.split(r#"name="fileCreatedAt""#).nth(1).unwrap();
    // The evening of the first of June, not ten hours later on the second.
    assert!(
        created.trim_start().starts_with("2025-06-01T20:15:00"),
        "{}",
        &created[..60]
    );
}

// #1414: without the name, a PNG could be one that was made here from the photo.
#[test]
fn an_uploaded_png_is_known_as_the_photo_of_its_folder() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("scan.png");
    std::fs::write(&source, b"png").unwrap();
    let target = dir.path().join("asset").join("scan.png");
    copy_to_cache(&source, &target).unwrap();
    let name = crate::integrations::immich::files::original_name(target.parent().unwrap());
    assert_eq!(name.as_deref(), Some("scan.png"));
}

// #1415
#[test]
fn an_export_stays_with_the_album_it_was_started_in() {
    let photo = Path::new("/cache/1415/IMG_1.ARW");
    let list = |album: Option<&str>| {
        registry::insert(
            photo.to_path_buf(),
            RemoteImage {
                asset_id: "1".into(),
                listed_asset_id: "1".into(),
                album_id: album.map(str::to_string),
            },
        );
    };
    list(Some("here"));
    let target = ExportTarget {
        album: ExportAlbum::new("source"),
        with_original: false,
    };
    list(None);
    assert_eq!(target.album(photo).as_deref(), Some("here"));
    assert_eq!(target.album(Path::new("/photos/IMG_1.ARW")), None);
    registry::remove(photo);
}
