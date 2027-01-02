use reqwest::StatusCode;

pub const OTHER: &str = "immich:other";

/// Immich answers 400 both for a photo that is gone ("Not found or no asset.read access") and for a full
/// account ("Quota has been exceeded!"), so its text decides there.
pub fn error_code(status: Option<StatusCode>, detail: &str) -> &'static str {
    match status {
        Some(StatusCode::BAD_REQUEST) if detail.to_lowercase().contains("not found") => {
            "immich:not-found"
        }
        Some(StatusCode::BAD_REQUEST) if detail.to_lowercase().contains("quota") => {
            "immich:no-room"
        }
        None => "immich:not-reachable",
        Some(StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) => "immich:key-refused",
        Some(StatusCode::NOT_FOUND) => "immich:not-found",
        Some(StatusCode::INSUFFICIENT_STORAGE) => "immich:no-room",
        Some(
            StatusCode::REQUEST_TIMEOUT
            | StatusCode::TOO_MANY_REQUESTS
            | StatusCode::INTERNAL_SERVER_ERROR
            | StatusCode::BAD_GATEWAY
            | StatusCode::SERVICE_UNAVAILABLE
            | StatusCode::GATEWAY_TIMEOUT,
        ) => "immich:busy",
        Some(_) => OTHER,
    }
}

pub fn redacted(text: &str, api_key: &str, server_url: &str) -> String {
    let mut clean = if api_key.is_empty() {
        text.to_string()
    } else {
        text.replace(api_key, "[redacted]")
    };
    if let Ok(url) = reqwest::Url::parse(server_url)
        && let Some(password) = url.password().filter(|password| !password.is_empty())
    {
        clean = clean.replace(password, "[redacted]");
    }
    clean
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_failures_have_a_small_set_of_stable_causes() {
        assert_eq!(error_code(None, ""), "immich:not-reachable");
        for status in [401, 403] {
            assert_eq!(
                error_code(Some(StatusCode::from_u16(status).unwrap()), ""),
                "immich:key-refused"
            );
        }
        assert_eq!(
            error_code(Some(StatusCode::NOT_FOUND), ""),
            "immich:not-found"
        );
        assert_eq!(
            error_code(Some(StatusCode::INSUFFICIENT_STORAGE), ""),
            "immich:no-room"
        );
        for status in [408, 429, 500, 502, 503, 504] {
            assert_eq!(
                error_code(Some(StatusCode::from_u16(status).unwrap()), ""),
                "immich:busy"
            );
        }
        for status in [200, 400, 409, 501] {
            assert_eq!(
                error_code(Some(StatusCode::from_u16(status).unwrap()), ""),
                OTHER
            );
        }
    }

    #[test]
    fn the_text_of_a_bad_request_says_what_is_missing() {
        let code = |detail| error_code(Some(StatusCode::BAD_REQUEST), detail);
        assert_eq!(
            code(r#"{"message":"Not found or no asset.read access"}"#),
            "immich:not-found"
        );
        assert_eq!(
            code(r#"{"message":"Quota has been exceeded!"}"#),
            "immich:no-room"
        );
    }

    #[tokio::test]
    async fn a_raw_http_answer_only_reaches_the_interface_as_a_cause_code() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0; 1024];
            let _ = socket.read(&mut request).await.unwrap();
            let body = r#"{"message":"down"}"#;
            let response = format!(
                "HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(response.as_bytes()).await.unwrap();
        });
        let client =
            super::super::client::ImmichClient::new(&format!("http://{address}"), "test-key")
                .unwrap();

        let error = client.version_numbers().await.unwrap_err();

        assert_eq!(error, "immich:busy");
        assert!(!error.contains("down"));
        server.await.unwrap();
    }

    #[test]
    fn raw_details_are_logged_without_the_key_or_url_password() {
        let clean = redacted(
            "answer with api-key and address-password",
            "api-key",
            "https://user:address-password@photos.example.com",
        );
        assert_eq!(clean, "answer with [redacted] and [redacted]");
        assert_eq!(
            redacted("unchanged", "", "https://photos.example.com"),
            "unchanged"
        );
    }
}
