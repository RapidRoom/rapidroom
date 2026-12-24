use super::*;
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
async fn an_upload_with_a_sidecar_sends_the_xmp_too() {
    let dir = tempfile::tempdir().unwrap();
    let photo = dir.path().join("IMG.jpg");
    let xmp = dir.path().join("IMG.xmp");
    std::fs::write(&photo, b"photo").unwrap();
    std::fs::write(&xmp, b"<xmp-packet/>").unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        let mut chunk = [0; 4096];
        while !String::from_utf8_lossy(&request).contains("<xmp-packet/>") {
            let read = stream.read(&mut chunk).await.unwrap();
            assert!(read > 0, "the request ended without the .xmp");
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
    client
        .upload_with_sidecar(
            &photo,
            Some(&xmp),
            "2026-01-01T00:00:00Z",
            "2026-01-01T00:00:00Z",
            |_, _| {},
        )
        .await
        .unwrap();
    let request = server.await.unwrap();
    assert!(request.contains(r#"name="sidecarData"; filename="IMG.xmp""#));
}
