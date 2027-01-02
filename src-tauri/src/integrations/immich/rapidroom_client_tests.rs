use super::*;
use crate::integrations::immich::rapidroom_test_server::{ID, TestServer, answer, redirect};

const KEY: &str = "test-key";

fn client(server: &str) -> ImmichClient {
    ImmichClient::new(server, KEY).unwrap()
}

#[tokio::test]
async fn every_request_stays_at_the_server_that_was_entered() {
    let other = TestServer::start(|_| answer(200, "{}")).await;
    let other_host = other.url.replace("127.0.0.1", "localhost");
    let dir = tempfile::tempdir().unwrap();
    let photo = dir.path().join("IMG.jpg");
    std::fs::write(&photo, b"photo").unwrap();
    let date = "2026-01-01T00:00:00Z";
    for status in [301, 302, 303, 307, 308] {
        let to = format!("{other_host}/start?rd=immich");
        let server = TestServer::start(move |_| redirect(status, &to)).await;
        let client = client(&server.url);
        let value = json!({ "rating": 1 });
        let errors = [
            client.me().await.unwrap_err(),
            client.version_numbers().await.unwrap_err(),
            client.metadata(ID, "rapidraw").await.unwrap_err(),
            client
                .set_metadata(ID, "rapidraw", &value)
                .await
                .unwrap_err(),
            client.thumbnail(ID, "preview").await.unwrap_err(),
            client
                .download_original(ID, &dir.path().join("part"), false, |_, _| {})
                .await
                .unwrap_err(),
            client
                .upload(&photo, date, date, |_, _| {})
                .await
                .unwrap_err(),
        ];
        for error in errors {
            assert!(error.contains(&other_host), "{status}: {error}");
        }
    }
    assert_eq!(other.requests(), Vec::<String>::new());
}

#[tokio::test]
async fn a_redirect_within_the_server_is_followed() {
    let server = TestServer::start(|request| {
        if request.starts_with("GET /immich/") {
            answer(200, r#"{"id": "u", "name": "Name", "email": "a@b.test"}"#)
        } else {
            redirect(302, "/immich/api/users/me")
        }
    })
    .await;
    assert_eq!(client(&server.url).me().await.unwrap().name, "Name");
    assert!(server.requests()[1].contains(KEY));

    // Another port is another server, and so is http after https.
    let same_host = TestServer::start(|_| answer(200, "{}")).await;
    let to = same_host.url.clone();
    let server = TestServer::start(move |_| redirect(302, &to)).await;
    assert!(client(&server.url).me().await.is_err());
    assert_eq!(same_host.requests(), Vec::<String>::new());
}

#[test]
fn only_the_usual_change_to_https_counts_as_the_same_server() {
    let url = |url: &str| Url::parse(url).unwrap();
    for (from, to, same) in [
        ("http://nas/immich/api", "https://nas/immich/api", true),
        ("http://nas:2283/api", "https://nas:2283/api", true),
        ("http://nas:2283/api", "https://nas/api", false),
        ("http://nas/api", "https://nas:8443/api", false),
        ("http://nas/api", "https://login.nas/api", false),
        ("https://nas/api", "http://nas/api", false),
        ("http://NAS:80/api", "https://nas:443/api", true),
        ("http://name:word@nas/api", "https://nas/api", true),
        ("http://[fd00::1]/api", "https://[fd00::1]/api", true),
        ("http://[fd00::1]/api", "https://[fd00::2]/api", false),
    ] {
        assert_eq!(is_https_of(&url(from), &url(to)), same, "{from} {to}");
    }
}

/// The stand-in server speaks no TLS. What arrives there shows that https was tried.
#[tokio::test]
async fn an_address_that_changed_to_https_is_asked_there_from_then_on() {
    let server = TestServer::start(|request| {
        let to = |line: &str| {
            let host = line.split("host: ").nth(1).unwrap();
            format!("https://{}/", host.lines().next().unwrap())
        };
        redirect(301, &to(request))
    })
    .await;
    let client = client(&format!("{}/immich/", server.url));
    let value = json!({ "rating": 1 });
    assert!(client.set_metadata(ID, "rapidraw", &value).await.is_err());
    let asked = server.requests();
    assert!(asked[0].starts_with(&format!("PUT /immich/api/assets/{ID}/metadata HTTP")));
    assert!(asked[1].starts_with("TLS"), "{}", asked[1]);
    let https = server.url.replace("http:", "https:") + "/immich";
    assert_eq!(client.https.get(), Some(&https));
    assert!(client.me().await.is_err());
    assert!(server.requests()[2..].iter().all(|r| r.starts_with("TLS")));
}

#[tokio::test]
async fn a_message_does_not_show_the_key_that_a_server_repeats() {
    let server = TestServer::start(|request| answer(500, request)).await;
    let error = client(&server.url).me().await.unwrap_err();
    assert!(error.contains("GET /api/users/me"), "{error}");
    assert!(!error.contains(KEY), "{error}");
}

// #1412: a server that takes the connection and then says nothing does not hold up a photo for long.
#[tokio::test]
async fn a_server_that_says_nothing_is_not_there() {
    let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let client = client(&format!("http://{}", server.local_addr().unwrap()));
    let asked = Instant::now();
    assert!(!client.is_there().await);
    assert!(asked.elapsed() < Duration::from_secs(5));
}

/// The value of a field in the form of an upload.
fn field<'a>(request: &'a str, name: &str) -> &'a str {
    let start = format!("name=\"{name}\"\r\n\r\n");
    let value = request.split_once(&start).map_or("", |(_, rest)| rest);
    value.lines().next().unwrap_or_default()
}

// #1441: Immich 2.5 to 2.7 took no upload and no export.
#[tokio::test]
async fn an_upload_has_the_fields_that_immich_2_5_asks_for() {
    let server = TestServer::start(|request| {
        if request.starts_with("POST /api/assets ") {
            let missing: Vec<_> = ["deviceAssetId", "deviceId"]
                .into_iter()
                .filter(|name| field(request, name).is_empty())
                .flat_map(|name| {
                    ["must be a string", "should not be empty"]
                        .map(|fault| format!("{name} {fault}"))
                })
                .collect();
            if !missing.is_empty() {
                let body = json!({
                    "message": missing, "error": "Bad Request", "statusCode": 400,
                    "correlationId": "6mbk5dbj",
                });
                return answer(400, &body.to_string());
            }
        }
        answer(201, &format!(r#"{{"id":"{ID}","status":"created"}}"#))
    })
    .await;
    let client = client(&server.url);
    let dir = tempfile::tempdir().unwrap();
    let (one, two) = (dir.path().join("one.jpg"), dir.path().join("two.jpg"));
    for photo in [&one, &one, &two] {
        std::fs::write(photo, b"photo").unwrap();
        let date = "2026-01-01T00:00:00Z";
        client.upload(photo, date, date, |_, _| {}).await.unwrap();
    }
    let requests = server.requests();
    let [first, again, other] = [0, 1, 2].map(|n| field(&requests[n], "deviceAssetId"));
    assert_eq!(first, again);
    assert_ne!(first, other);
    assert!(first.chars().all(|c| c.is_ascii_hexdigit()), "{first}");
    assert_eq!(field(&requests[0], "deviceId"), "RapidRoom");
}
