use reqwest::header::{CONTENT_RANGE, CONTENT_TYPE, ETAG, HeaderName, LOCATION, RANGE};
use reqwest::multipart::{Form, Part};
use reqwest::redirect::Policy;
use reqwest::{Body, Client, ClientBuilder, Method, RequestBuilder, Response, StatusCode, Url};
use serde::de::{DeserializeOwned, Deserializer, Error as _};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn with_cause(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        text.push_str(&format!(": {cause}"));
        source = cause.source();
    }
    text
}

fn range_start(response: &Response) -> Option<u64> {
    let range = response.headers().get(CONTENT_RANGE)?.to_str().ok()?;
    range
        .strip_prefix("bytes ")?
        .split('-')
        .next()?
        .trim()
        .parse()
        .ok()
}

fn header(response: &Response, name: HeaderName) -> Option<&str> {
    response.headers().get(name)?.to_str().ok()
}

/// Immich sends a photo or a video as such. Text is the page of a login or of a proxy (#1411).
fn is_page(response: &Response) -> bool {
    header(response, CONTENT_TYPE).is_some_and(|kind| {
        let kind = kind.trim_start().to_ascii_lowercase();
        ["text/", "application/json", "application/xhtml"]
            .iter()
            .any(|page| kind.starts_with(page))
    })
}

/// Lies beside a part of a file: the version of the file that the part is from.
pub(super) fn version_file(partial: &Path) -> PathBuf {
    partial.with_extension("etag.part")
}

#[derive(Deserialize, Debug, Clone)]
pub struct ExifInfo {
    #[serde(default, rename = "fileSizeInByte")]
    pub size: Option<u64>,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Asset {
    #[serde(deserialize_with = "asset_id")]
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub original_file_name: String,
    #[serde(default)]
    pub file_modified_at: Option<String>,
    #[serde(default)]
    pub file_created_at: Option<String>,
    /// The camera's clock at the capture, written as if it were UTC.
    #[serde(default)]
    pub local_date_time: Option<String>,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub is_trashed: bool,
    #[serde(default)]
    pub owner_id: String,
    #[serde(default)]
    pub visibility: Option<String>,
    #[serde(default)]
    pub original_path: Option<String>,
    #[serde(default)]
    pub checksum: Option<String>,
    /// Changes with the picture that Immich shows.
    #[serde(default)]
    pub thumbhash: Option<String>,
    /// Only from `ImmichClient::asset`.
    #[serde(default)]
    pub exif_info: Option<ExifInfo>,
}

#[derive(Deserialize, Serialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Album {
    pub id: String,
    pub album_name: String,
    #[serde(default)]
    pub asset_count: u64,
    #[serde(default)]
    pub album_thumbnail_asset_id: Option<String>,
    #[serde(default)]
    pub start_date: Option<String>,
    #[serde(default)]
    pub end_date: Option<String>,
    #[serde(default)]
    pub shared: bool,
}

#[derive(Deserialize, Debug, Clone)]
pub struct User {
    #[serde(default)]
    pub id: String,
    pub name: String,
    pub email: String,
}

#[derive(Deserialize, Serialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct TimelineMonth {
    pub time_bucket: String,
    pub count: u64,
}

#[derive(Deserialize, Debug, Clone)]
pub struct UploadResult {
    #[serde(deserialize_with = "asset_id")]
    pub id: String,
    #[serde(default)]
    pub status: String,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Stack {
    pub primary_asset_id: String,
    pub assets: Vec<Asset>,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct MetadataEntry {
    pub key: String,
    pub value: Value,
    pub updated_at: String,
}

/// An album answers with "OK" and says for each photo whether it did what was asked (#1413).
#[derive(Deserialize)]
struct AlbumAnswer {
    id: String,
    success: bool,
    #[serde(default)]
    error: Option<String>,
}

/// The photos of `asked` that are not as they should be. `already` is the error of those that were.
fn refused(asked: &[String], answers: &[AlbumAnswer], already: &str) -> Vec<String> {
    asked
        .iter()
        .filter(|id| {
            !answers.iter().any(|answer| {
                answer.id == **id && (answer.success || answer.error.as_deref() == Some(already))
            })
        })
        .cloned()
        .collect()
}

#[derive(Deserialize)]
struct Version {
    major: u32,
    minor: u32,
    patch: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SearchPage {
    items: Vec<Asset>,
    next_page: Option<String>,
}

#[derive(Deserialize)]
struct SearchResponse {
    assets: SearchPage,
}

pub fn is_asset_id(id: &str) -> bool {
    uuid::Uuid::parse_str(id).is_ok()
}

fn asset_id<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    let id = String::deserialize(deserializer)?;
    if is_asset_id(&id) {
        Ok(id)
    } else {
        Err(D::Error::custom(format!("invalid asset id '{id}'")))
    }
}

const PAGE_SIZE: u32 = 1000;
const PARALLEL_PAGES: u32 = 4;
const READ_TIMEOUT: Duration = Duration::from_secs(30);
const UPLOAD_CHUNK: usize = 64 * 1024;
const ANSWER_WAIT: Duration = Duration::from_secs(180);
const ANSWER_BYTES_PER_SECOND: u64 = 8 * 1024 * 1024;

const MAX_REDIRECTS: usize = 10;

/// Follows a redirect only within the server that was entered. `ImmichClient::answer` sees to the
/// others.
fn builder() -> ClientBuilder {
    let same_server = Policy::custom(|attempt| {
        if attempt.previous().len() > MAX_REDIRECTS {
            attempt.error("too many redirects")
        } else if attempt.previous()[0].origin() == attempt.url().origin() {
            attempt.follow()
        } else {
            attempt.stop()
        }
    });
    Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .redirect(same_server)
}

/// Where an answer leads to, if that is another server than the one that gave it.
fn leads_elsewhere(response: &Response) -> Option<Url> {
    if !response.status().is_redirection() {
        return None;
    }
    let location = response.headers().get(LOCATION)?.to_str().ok()?;
    let next = response.url().join(location).ok()?;
    (next.origin() != response.url().origin()).then_some(next)
}

/// The usual change from http to https: the same host, and the same port or 80 to 443.
fn is_https_of(entered: &Url, next: &Url) -> bool {
    let (from, to) = (
        entered.port_or_known_default(),
        next.port_or_known_default(),
    );
    entered.scheme() == "http"
        && next.scheme() == "https"
        && entered.host_str() == next.host_str()
        && (from == to || (from, to) == (Some(80), Some(443)))
}

fn on_https(url: &mut Url, next: &Url) {
    let _ = url.set_scheme("https");
    let _ = url.set_port(next.port());
}

struct Sending {
    at: Instant,
    done: bool,
}

pub struct ImmichClient {
    base: String,
    /// `base` with https, once the server has asked for it.
    https: OnceLock<String>,
    api_key: String,
    http: Client,
    uploads: Client,
}

impl ImmichClient {
    pub fn new(server_url: &str, api_key: &str) -> Result<Self, String> {
        let base = server_url.trim().trim_end_matches('/').to_string();
        if !base.starts_with("http://") && !base.starts_with("https://") {
            return Err("The server address must start with http:// or https://".to_string());
        }
        let http = builder()
            .read_timeout(READ_TIMEOUT)
            .build()
            .map_err(|e| e.to_string())?;
        let uploads = builder().build().map_err(|e| e.to_string())?;
        Ok(Self {
            base,
            https: OnceLock::new(),
            api_key: api_key.trim().to_string(),
            http,
            uploads,
        })
    }

    fn request(&self, method: Method, path: &str) -> RequestBuilder {
        self.request_on(&self.http, method, path)
    }

    fn request_on(&self, http: &Client, method: Method, path: &str) -> RequestBuilder {
        let base = self.https.get().unwrap_or(&self.base);
        http.request(method, format!("{base}/api{path}"))
            .header("x-api-key", &self.api_key)
            .header("Accept", "application/json")
    }

    /// The answer of the server that was entered, whatever its status. A redirect to https there is
    /// followed with the same method and content, also where the usual rules make a GET of it.
    async fn answer(&self, builder: RequestBuilder, what: &str) -> Result<Response, String> {
        let unreachable =
            |e: reqwest::Error| format!("Immich is not reachable ({what}): {}", with_cause(&e));
        let (http, request) = builder.build_split();
        let request = request.map_err(unreachable)?;
        let again = request.try_clone();
        let response = http.execute(request).await.map_err(unreachable)?;
        let Some(next) = leads_elsewhere(&response) else {
            return Ok(response);
        };
        if !is_https_of(response.url(), &next) {
            return Err(elsewhere(&next));
        }
        if let Ok(mut base) = Url::parse(&self.base) {
            on_https(&mut base, &next);
            let base = base.as_str().trim_end_matches('/').to_string();
            let _ = self.https.set(base);
        }
        // An upload can't be repeated from here: `upload_with_sidecar` starts it again.
        let Some(mut again) = again else {
            return Err(format!("Immich has moved to https ({what})"));
        };
        on_https(again.url_mut(), &next);
        let response = http.execute(again).await.map_err(unreachable)?;
        match leads_elsewhere(&response) {
            Some(next) => Err(elsewhere(&next)),
            None => Ok(response),
        }
    }

    async fn send(&self, builder: RequestBuilder, what: &str) -> Result<Response, String> {
        self.accepted(self.answer(builder, what).await?, what).await
    }

    async fn accepted(&self, response: Response, what: &str) -> Result<Response, String> {
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        let mut detail = response.text().await.unwrap_or_default();
        // The page of a proxy can repeat what it was sent.
        if !self.api_key.is_empty() {
            detail = detail.replace(&self.api_key, "…");
        }
        let detail: String = detail.chars().take(300).collect();
        Err(format!(
            "Immich rejected {what} (HTTP {}): {detail}",
            status.as_u16()
        ))
    }

    async fn json<T: DeserializeOwned>(
        &self,
        builder: RequestBuilder,
        what: &str,
    ) -> Result<T, String> {
        self.send(builder, what)
            .await?
            .json::<T>()
            .await
            .map_err(|e| format!("Unexpected answer from Immich ({what}): {e}"))
    }

    pub async fn version_numbers(&self) -> Result<(u32, u32, u32), String> {
        let v: Version = self
            .json(
                self.request(Method::GET, "/server/version"),
                "server version",
            )
            .await?;
        Ok((v.major, v.minor, v.patch))
    }

    /// Whether the server answers at all. Short: the opening of a photo waits for it.
    pub async fn is_there(&self) -> bool {
        let answer = tokio::time::timeout(Duration::from_secs(3), self.version_numbers());
        matches!(answer.await, Ok(Ok(_)))
    }

    pub async fn me(&self) -> Result<User, String> {
        self.json(self.request(Method::GET, "/users/me"), "user")
            .await
    }

    pub async fn asset(&self, asset_id: &str) -> Result<Asset, String> {
        self.json(
            self.request(Method::GET, &format!("/assets/{asset_id}")),
            "asset",
        )
        .await
    }

    pub async fn owns(&self, asset_id: &str) -> Result<bool, String> {
        Ok(self.asset(asset_id).await?.owner_id == self.me().await?.id)
    }

    pub async fn albums(&self) -> Result<Vec<Album>, String> {
        self.json(self.request(Method::GET, "/albums"), "albums")
            .await
    }

    pub async fn create_album(&self, name: &str) -> Result<Album, String> {
        self.json(
            self.request(Method::POST, "/albums")
                .json(&json!({ "albumName": name })),
            "albums",
        )
        .await
    }

    pub async fn search(&self, query: Value) -> Result<Vec<Asset>, String> {
        let (mut found, mut more) = self.search_page(&query, 1).await?;
        let mut next = 2;
        while more {
            let pages = futures::future::try_join_all(
                (next..next + PARALLEL_PAGES).map(|page| self.search_page(&query, page)),
            )
            .await?;
            for (items, has_next) in pages {
                found.extend(items);
                more = has_next;
                if !more {
                    break;
                }
            }
            next += PARALLEL_PAGES;
        }
        Ok(found)
    }

    async fn search_page(&self, query: &Value, page: u32) -> Result<(Vec<Asset>, bool), String> {
        let mut body = query.clone();
        body["page"] = json!(page);
        body["size"] = json!(PAGE_SIZE);
        let result: SearchResponse = self
            .json(
                self.request(Method::POST, "/search/metadata").json(&body),
                "search",
            )
            .await?;
        Ok((result.assets.items, result.assets.next_page.is_some()))
    }

    pub async fn stacks(&self) -> Result<Vec<Stack>, String> {
        self.json(self.request(Method::GET, "/stacks"), "stacks")
            .await
    }

    pub async fn timeline_months(&self) -> Result<Vec<TimelineMonth>, String> {
        self.json(
            self.request(Method::GET, "/timeline/buckets?visibility=timeline"),
            "timeline",
        )
        .await
    }

    pub async fn metadata(
        &self,
        asset_id: &str,
        key: &str,
    ) -> Result<Option<MetadataEntry>, String> {
        let request = self
            .request(Method::GET, &format!("/assets/{asset_id}/metadata/{key}"))
            .timeout(Duration::from_secs(5));
        let response = self.answer(request, "edits").await?;
        let status = response.status();
        if status.is_success() {
            return response
                .json::<MetadataEntry>()
                .await
                .map(Some)
                .map_err(|e| format!("Unexpected answer from Immich (edits): {e}"));
        }
        let detail = response.text().await.unwrap_or_default();
        if status == reqwest::StatusCode::NOT_FOUND
            || (status == reqwest::StatusCode::BAD_REQUEST && detail.contains("not found"))
        {
            return Ok(None);
        }
        Err(format!(
            "Immich rejected reading edits (HTTP {})",
            status.as_u16()
        ))
    }

    pub async fn set_metadata(
        &self,
        asset_id: &str,
        key: &str,
        value: &Value,
    ) -> Result<String, String> {
        let entries: Vec<MetadataEntry> = self
            .json(
                self.request(Method::PUT, &format!("/assets/{asset_id}/metadata"))
                    .json(&json!({ "items": [{ "key": key, "value": value }] })),
                "saving edits",
            )
            .await?;
        entries
            .into_iter()
            .find(|e| e.key == key)
            .map(|e| e.updated_at)
            .ok_or_else(|| "Immich did not confirm the saved edits".to_string())
    }

    fn original_request(&self, asset_id: &str, from: u64) -> RequestBuilder {
        let request = self.request(Method::GET, &format!("/assets/{asset_id}/original"));
        if from > 0 {
            request.header(RANGE, format!("bytes={from}-"))
        } else {
            request
        }
    }

    /// Goes on with the part in `target`, if that is from the same file. Without a version to tell,
    /// only if `is_checked` afterwards (#1411). Returns whether Immich said how long the file is.
    pub async fn download_original(
        &self,
        asset_id: &str,
        target: &Path,
        is_checked: bool,
        mut progress: impl FnMut(u64, Option<u64>),
    ) -> Result<bool, String> {
        const WHAT: &str = "original download";
        let version_file = version_file(target);
        let version = tokio::fs::read_to_string(&version_file).await.ok();
        let from = tokio::fs::metadata(target)
            .await
            .map_or(0, |meta| meta.len());
        let first = self
            .answer(self.original_request(asset_id, from), WHAT)
            .await?;
        let is_same_file = match (version.as_deref(), header(&first, ETAG)) {
            (Some(part), Some(now)) => part == now,
            _ => is_checked,
        };
        // For the rest of a whole file Immich 4.0 answers 404 and Immich 2.5 500 (#1430).
        let counts = match first.status() {
            StatusCode::PARTIAL_CONTENT => range_start(&first) == Some(from) && is_same_file,
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => true,
            status => status.is_success(),
        };
        let mut response = if from > 0 && !counts {
            self.send(self.original_request(asset_id, 0), WHAT).await?
        } else {
            self.accepted(first, WHAT).await?
        };
        if is_page(&response) {
            return Err("Immich sent a web page instead of the file".to_string());
        }
        let start = match response.status() {
            StatusCode::PARTIAL_CONTENT => range_start(&response)
                .filter(|start| *start == from && from > 0)
                .ok_or("Immich sent an unexpected part of the file")?,
            _ => 0,
        };
        let total = response.content_length().map(|length| start + length);
        let mut file = if start > 0 {
            tokio::fs::OpenOptions::new()
                .append(true)
                .open(target)
                .await
        } else {
            tokio::fs::File::create(target).await
        }
        .map_err(|e| format!("Cannot write '{}': {e}", target.display()))?;
        if start == 0 {
            let _ = match header(&response, ETAG) {
                Some(version) => tokio::fs::write(&version_file, version).await,
                None => tokio::fs::remove_file(&version_file).await,
            };
        }
        let mut written = start;
        progress(written, total);
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|e| format!("Download interrupted: {e}"))?
        {
            file.write_all(&chunk).await.map_err(|e| e.to_string())?;
            written += chunk.len() as u64;
            progress(written, total);
        }
        file.flush().await.map_err(|e| e.to_string())?;
        let stored = file.metadata().await.map_err(|e| e.to_string())?.len();
        if stored != written {
            drop(file);
            let _ = tokio::fs::remove_file(target).await;
            return Err("The download was damaged and has to start over".to_string());
        }
        match total {
            Some(total) if total != written => Err(format!(
                "Download interrupted after {written} of {total} bytes"
            )),
            _ => Ok(total.is_some()),
        }
    }

    pub async fn upload(
        &self,
        path: &Path,
        created_at: &str,
        modified_at: &str,
        progress: impl Fn(u64, u64) + Send + 'static,
    ) -> Result<UploadResult, String> {
        self.upload_with_sidecar(path, None, created_at, modified_at, progress)
            .await
    }

    /// Like `upload`, with an XMP packet, which Immich reads as the asset's sidecar.
    pub async fn upload_with_sidecar(
        &self,
        path: &Path,
        sidecar: Option<String>,
        created_at: &str,
        modified_at: &str,
        progress: impl Fn(u64, u64) + Send + 'static,
    ) -> Result<UploadResult, String> {
        let progress = Arc::new(Mutex::new(progress));
        let send = || {
            self.send_upload(
                path,
                sidecar.clone(),
                created_at,
                modified_at,
                progress.clone(),
            )
        };
        let was_on_https = self.https.get().is_some();
        let mut sent = send().await;
        if sent.is_err() && !was_on_https && self.base.starts_with("http://") {
            // A server can close the connection on a large file before its redirect is read.
            if self.https.get().is_none() {
                let _ = self.version_numbers().await;
            }
            if self.https.get().is_some() {
                sent = send().await;
            }
        }
        let uploaded = sent?;
        // The one that Immich already has can lie in its trash, to be deleted for good (#1303).
        if uploaded.status == "duplicate" && self.asset(&uploaded.id).await?.is_trashed {
            self.restore(std::slice::from_ref(&uploaded.id)).await?;
        }
        Ok(uploaded)
    }

    async fn send_upload(
        &self,
        path: &Path,
        sidecar: Option<String>,
        created_at: &str,
        modified_at: &str,
        progress: Arc<Mutex<impl Fn(u64, u64) + Send + 'static>>,
    ) -> Result<UploadResult, String> {
        let file_name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "export.jpg".to_string());
        let unreadable = |e: std::io::Error| format!("Cannot read '{}': {e}", path.display());
        let file = tokio::fs::File::open(path).await.map_err(unreadable)?;
        let length = file.metadata().await.map_err(unreadable)?.len();
        let sending = Arc::new(Mutex::new(Sending {
            at: Instant::now(),
            done: false,
        }));
        let touched = Arc::clone(&sending);
        let sent = move |sent: u64| {
            *touched.lock().unwrap_or_else(PoisonError::into_inner) = Sending {
                at: Instant::now(),
                done: sent >= length,
            };
            progress.lock().unwrap_or_else(PoisonError::into_inner)(sent, length);
        };
        let chunks =
            futures::stream::try_unfold((file, 0, sent), |(mut file, done, sent)| async move {
                let mut chunk = vec![0; UPLOAD_CHUNK];
                let read = file.read(&mut chunk).await?;
                if read == 0 {
                    return Ok::<_, std::io::Error>(None);
                }
                chunk.truncate(read);
                let done = done + read as u64;
                sent(done);
                Ok(Some((chunk, (file, done, sent))))
            });
        let part = Part::stream_with_length(Body::wrap_stream(chunks), length)
            .file_name(file_name.clone())
            .mime_str(mime_for(&file_name))
            .map_err(|e| e.to_string())?;
        let sidecar_name = format!("{file_name}.xmp");
        let mut form = Form::new()
            .text("deviceAssetId", file_id(&file_name, length, modified_at))
            .text("deviceId", "RapidRoom")
            .text("fileCreatedAt", created_at.to_string())
            .text("fileModifiedAt", modified_at.to_string())
            .text("filename", file_name)
            .part("assetData", part);
        if let Some(packet) = sidecar {
            form = form.part("sidecarData", Part::text(packet).file_name(sidecar_name));
        }
        let upload = self.json(
            self.request_on(&self.uploads, Method::POST, "/assets")
                .multipart(form),
            "upload",
        );
        tokio::select! {
            uploaded = upload => uploaded,
            () = stalled(&sending, ANSWER_WAIT + Duration::from_secs(length / ANSWER_BYTES_PER_SECOND)) => {
                Err("Immich stopped answering during the upload".to_string())
            }
        }
    }

    async fn restore(&self, asset_ids: &[String]) -> Result<(), String> {
        self.send(
            self.request(Method::POST, "/trash/restore/assets")
                .json(&json!({ "ids": asset_ids })),
            "restoring from the trash",
        )
        .await
        .map(|_| ())
    }

    /// Returns the photos that the album did not take.
    pub async fn add_to_album(
        &self,
        album_id: &str,
        asset_ids: &[String],
    ) -> Result<Vec<String>, String> {
        let answers: Vec<AlbumAnswer> = self
            .json(
                self.request(Method::PUT, &format!("/albums/{album_id}/assets"))
                    .json(&json!({ "ids": asset_ids })),
                "adding to album",
            )
            .await?;
        Ok(refused(asset_ids, &answers, "duplicate"))
    }

    /// Returns the photos that are still in the album.
    pub async fn remove_from_album(
        &self,
        album_id: &str,
        asset_ids: &[String],
    ) -> Result<Vec<String>, String> {
        let answers: Vec<AlbumAnswer> = self
            .json(
                self.request(Method::DELETE, &format!("/albums/{album_id}/assets"))
                    .json(&json!({ "ids": asset_ids })),
                "removing from album",
            )
            .await?;
        Ok(refused(asset_ids, &answers, "not_found"))
    }

    pub async fn create_stack(&self, asset_ids: &[String]) -> Result<(), String> {
        self.send(
            self.request(Method::POST, "/stacks")
                .json(&json!({ "assetIds": asset_ids })),
            "stacking",
        )
        .await
        .map(|_| ())
    }

    pub async fn trash(&self, asset_ids: &[String]) -> Result<(), String> {
        self.send(
            self.request(Method::DELETE, "/assets")
                .json(&json!({ "ids": asset_ids, "force": false })),
            "moving to trash",
        )
        .await
        .map(|_| ())
    }

    pub async fn thumbnail(&self, asset_id: &str, size: &str) -> Result<Vec<u8>, String> {
        let response = self
            .send(
                self.request(
                    Method::GET,
                    &format!("/assets/{asset_id}/thumbnail?size={size}"),
                ),
                "thumbnail",
            )
            .await?;
        response
            .bytes()
            .await
            .map(|b| b.to_vec())
            .map_err(|e| e.to_string())
    }
}

/// Immich 2.5 to 2.7 refuse a file without an id of the app's own (#1441). They only store it, and
/// know a file again by its checksum.
fn file_id(name: &str, length: u64, modified_at: &str) -> String {
    let file = format!("{name}\n{length}\n{modified_at}");
    blake3::hash(file.as_bytes()).to_hex()[..32].to_string()
}

fn elsewhere(next: &Url) -> String {
    format!(
        "The Immich address leads to another server, {}. RapidRoom only talks to the address in \
         Settings → Immich. If Immich is there, enter that address; if it is a login page in front \
         of Immich, let requests to /api through without it.",
        next.origin().ascii_serialization()
    )
}

fn mime_for(file_name: &str) -> &'static str {
    let ext = Path::new(file_name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "tif" | "tiff" => "image/tiff",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "jxl" => "image/jxl",
        "heic" | "heif" | "hif" => "image/heic",
        "mp4" => "video/mp4",
        "mov" => "video/quicktime",
        "mkv" => "video/x-matroska",
        "webm" => "video/webm",
        _ => "application/octet-stream",
    }
}

async fn stalled(sending: &Mutex<Sending>, answer: Duration) {
    loop {
        let (idle, limit) = {
            let sending = sending.lock().unwrap_or_else(PoisonError::into_inner);
            let limit = if sending.done { answer } else { READ_TIMEOUT };
            (sending.at.elapsed(), limit)
        };
        if idle >= limit {
            return;
        }
        tokio::time::sleep(limit - idle).await;
    }
}

#[cfg(test)]
#[path = "rapidroom_client_tests.rs"]
mod tests;
