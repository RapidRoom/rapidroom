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
