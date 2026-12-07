
use super::*;
use std::net::TcpListener;

/// Answers with the headers and a few bytes of a 1000-byte body, then goes silent.
fn stalling_server() -> (String, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/model.onnx", listener.local_addr().unwrap());
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = [0u8; 1024];
        let _ = std::io::Read::read(&mut stream, &mut request);
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\nabcdefghij")
            .unwrap();
        stream.flush().unwrap();
        std::thread::sleep(Duration::from_secs(8));
    });
    (url, handle)
}

#[tokio::test]
async fn a_stalled_download_fails_and_removes_its_partial_file() {
    let dir = tempfile::tempdir().unwrap();
    let tmp_path = dir.path().join(".model.onnx.download");
    let (url, _server) = stalling_server();
    let started = Instant::now();
    let error = fetch_to_file(
        &url,
        &tmp_path,
        Duration::from_millis(300),
        &|| false,
        |_, _| {},
    )
    .await
    .unwrap_err();
    assert!(error.to_string().contains("stalled"), "{error}");
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(!tmp_path.exists());
}
