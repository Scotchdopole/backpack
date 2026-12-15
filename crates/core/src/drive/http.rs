//! [`DriveApi`] over Google Drive API v3.

use std::time::Duration;

use bytes::Bytes;
use reqwest::header::{CONTENT_RANGE, CONTENT_TYPE, LOCATION, RANGE};
use reqwest::{Method, RequestBuilder, Response, StatusCode};
use serde::Deserialize;
use serde::de::DeserializeOwned;

use super::retry::{RetryPolicy, is_transient};
use super::{ChunkOutcome, DriveApi, DriveError, DriveId, FOLDER_MIME_TYPE, Page, RemoteItem, UploadTarget};
use crate::auth::AccessTokens;

const DRIVE_API: &str = "https://www.googleapis.com/drive/v3";
const UPLOAD_API: &str = "https://www.googleapis.com/upload/drive/v3";
/// Generous: an 8 MiB chunk needs only ~110 kbit/s to finish in time.
const UPLOAD_TIMEOUT: Duration = Duration::from_secs(600);
const ITEM_FIELDS: &str = "id,name,mimeType,trashed,parents,md5Checksum";

pub struct HttpDrive<T: AccessTokens> {
    http: reqwest::Client,
    tokens: T,
    base: String,
    upload_base: String,
    retry: RetryPolicy,
}

/// Whether repeating a request after a timeout is harmless. A create whose
/// answer was lost may already have happened; repeating it would duplicate.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Repeat {
    Safe,
    NotAfterTimeout,
}

#[derive(Deserialize)]
struct ErrorBody {
    error: ErrorDetail,
}

#[derive(Deserialize)]
struct ErrorDetail {
    #[serde(default)]
    errors: Vec<ErrorReason>,
    #[serde(default)]
    status: String,
}

#[derive(Deserialize)]
struct ErrorReason {
    reason: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListResponse {
    #[serde(default)]
    files: Vec<RemoteItem>,
    next_page_token: Option<String>,
}

impl<T: AccessTokens> HttpDrive<T> {
    pub fn new(http: reqwest::Client, tokens: T) -> Self {
        Self { http, tokens, base: DRIVE_API.into(), upload_base: UPLOAD_API.into(), retry: RetryPolicy::default() }
    }

    /// For tests: a mock server and a retry policy that does not sleep.
    pub fn with_base(http: reqwest::Client, tokens: T, base: String, retry: RetryPolicy) -> Self {
        let upload_base = format!("{base}/upload");
        Self { http, tokens, base, upload_base, retry }
    }

    pub fn tokens(&self) -> &T {
        &self.tokens
    }

    /// Sends a request built by `build`, with authorization, retries for
    /// transient failures and one token refresh on 401.
    async fn send<R: DeserializeOwned>(
        &self,
        build: impl Fn(&reqwest::Client) -> RequestBuilder,
    ) -> Result<R, DriveError> {
        self.send_raw(Repeat::Safe, self.retry.max_attempts, build).await?.json().await.map_err(DriveError::network)
    }

    /// Like [`send`](Self::send) for requests that create something.
    async fn send_create<R: DeserializeOwned>(
        &self,
        build: impl Fn(&reqwest::Client) -> RequestBuilder,
    ) -> Result<R, DriveError> {
        self.send_raw(Repeat::NotAfterTimeout, self.retry.max_attempts, build)
            .await?
            .json()
            .await
            .map_err(DriveError::network)
    }

    /// The response of a successful request (308 counts: resumable uploads use it).
    async fn send_raw(
        &self,
        repeat: Repeat,
        max_attempts: u32,
        build: impl Fn(&reqwest::Client) -> RequestBuilder,
    ) -> Result<Response, DriveError> {
        let mut attempt = 0;
        let mut refreshed = false;
        loop {
            attempt += 1;
            let token = self.tokens.access_token().await?;
            let result = build(&self.http).bearer_auth(token).send().await;
            let response = match result {
                Ok(response) => response,
                Err(error)
                    if attempt < max_attempts
                        && (error.is_connect() || (error.is_timeout() && repeat == Repeat::Safe)) =>
                {
                    tokio::time::sleep(self.retry.delay(attempt, None)).await;
                    continue;
                }
                Err(error) => return Err(DriveError::network(error)),
            };

            let status = response.status();
            if status.is_success() || status == StatusCode::PERMANENT_REDIRECT {
                return Ok(response);
            }
            if status == StatusCode::UNAUTHORIZED && !refreshed {
                refreshed = true;
                self.tokens.invalidate().await;
                continue;
            }
            let retry_after = retry_after(&response);
            let reason = error_reason(response).await;
            if is_transient(status.as_u16(), &reason) {
                if attempt < max_attempts {
                    tokio::time::sleep(self.retry.delay(attempt, retry_after)).await;
                    continue;
                }
                return Err(DriveError::Unavailable);
            }
            return Err(match (status, reason.as_str()) {
                (StatusCode::NOT_FOUND, _) => DriveError::NotFound,
                (_, "storageQuotaExceeded") => DriveError::StorageFull,
                _ => DriveError::Api { status: status.as_u16(), reason },
            });
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    /// Where content for `target` goes, and its metadata.
    fn upload_request(&self, target: &UploadTarget<'_>, upload_type: &str) -> (Method, String, serde_json::Value) {
        match target {
            UploadTarget::New { parent, name } => (
                Method::POST,
                format!("{}/files?uploadType={upload_type}&fields={ITEM_FIELDS}", self.upload_base),
                serde_json::json!({ "name": name, "parents": [parent.as_str()] }),
            ),
            UploadTarget::Existing(id) => (
                Method::PATCH,
                format!("{}/files/{}?uploadType={upload_type}&fields={ITEM_FIELDS}", self.upload_base, urlencode_path(id.as_str())),
                serde_json::json!({}),
            ),
        }
    }

    /// Reads a resumable-upload answer: done, or how many bytes Drive holds.
    async fn chunk_outcome(response: Response) -> Result<ChunkOutcome, DriveError> {
        if response.status() != StatusCode::PERMANENT_REDIRECT {
            return Ok(ChunkOutcome::Complete(response.json().await.map_err(DriveError::network)?));
        }
        // "Range: bytes=0-N" means N + 1 bytes are stored; no header means none.
        let committed = response
            .headers()
            .get(RANGE)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.rsplit('-').next())
            .and_then(|last| last.parse::<u64>().ok())
            .map_or(0, |last| last + 1);
        Ok(ChunkOutcome::Incomplete { committed })
    }
}

/// A `multipart/related` body: JSON metadata, then the content.
fn multipart(metadata: &serde_json::Value, content: &[u8]) -> Result<(String, Vec<u8>), DriveError> {
    // 18 random bytes: a collision with the content is not a practical concern.
    let boundary = format!("backpack-{}", crate::auth::random_token(18)?);
    let mut body = Vec::with_capacity(content.len() + 512);
    body.extend_from_slice(format!("--{boundary}\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n{metadata}\r\n").as_bytes());
    body.extend_from_slice(format!("--{boundary}\r\nContent-Type: application/octet-stream\r\n\r\n").as_bytes());
    body.extend_from_slice(content);
    body.extend_from_slice(format!("\r\n--{boundary}--").as_bytes());
    Ok((format!("multipart/related; boundary={boundary}"), body))
}

fn retry_after(response: &Response) -> Option<Duration> {
    let seconds = response.headers().get(reqwest::header::RETRY_AFTER)?.to_str().ok()?.parse().ok()?;
    Some(Duration::from_secs(seconds))
}

async fn error_reason(response: Response) -> String {
    match response.json::<ErrorBody>().await {
        Ok(body) => body.error.errors.into_iter().next().map(|e| e.reason).unwrap_or(body.error.status),
        Err(_) => String::new(),
    }
}

/// Escapes a value for a Drive search query string literal.
fn quote(value: &str) -> String {
    value.replace('\\', "\\\\").replace('\'', "\\'")
}

impl<T: AccessTokens> DriveApi for HttpDrive<T> {
    async fn account_email(&self) -> Result<String, DriveError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct About {
            user: User,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct User {
            email_address: String,
        }
        let url = self.url("/about");
        let about: About =
            self.send(|http| http.get(&url).query(&[("fields", "user(emailAddress)")])).await?;
        Ok(about.user.email_address)
    }

    async fn get(&self, id: &DriveId) -> Result<RemoteItem, DriveError> {
        let url = self.url(&format!("/files/{}", urlencode_path(id.as_str())));
        self.send(|http| http.get(&url).query(&[("fields", ITEM_FIELDS)])).await
    }

    async fn list_children(&self, parent: &DriveId, page_token: Option<&str>, page_size: u32) -> Result<Page, DriveError> {
        let url = self.url("/files");
        let query = format!("'{}' in parents and trashed = false", quote(parent.as_str()));
        let fields = format!("nextPageToken,files({ITEM_FIELDS})");
        let size = page_size.to_string();
        let response: ListResponse = self
            .send(|http| {
                let mut request = http.get(&url).query(&[
                    ("q", query.as_str()),
                    ("fields", fields.as_str()),
                    ("pageSize", size.as_str()),
                    ("orderBy", "createdTime"),
                    ("spaces", "drive"),
                ]);
                if let Some(token) = page_token {
                    request = request.query(&[("pageToken", token)]);
                }
                request
            })
            .await?;
        Ok(Page { items: response.files, next: response.next_page_token })
    }

    async fn find_folders(&self, parent: &DriveId, name: &str) -> Result<Vec<RemoteItem>, DriveError> {
        let url = self.url("/files");
        let query = format!(
            "'{}' in parents and name = '{}' and mimeType = '{FOLDER_MIME_TYPE}' and trashed = false",
            quote(parent.as_str()),
            quote(name)
        );
        let fields = format!("files({ITEM_FIELDS})");
        let response: ListResponse = self
            .send(|http| {
                http.get(&url).query(&[
                    ("q", query.as_str()),
                    ("fields", fields.as_str()),
                    ("orderBy", "createdTime"),
                    ("spaces", "drive"),
                    ("pageSize", "100"),
                ])
            })
            .await?;
        Ok(response.files)
    }

    async fn create_folder(&self, parent: &DriveId, name: &str) -> Result<RemoteItem, DriveError> {
        let url = self.url("/files");
        let body = serde_json::json!({ "name": name, "mimeType": FOLDER_MIME_TYPE, "parents": [parent.as_str()] });
        self.send_create(|http| http.request(Method::POST, &url).query(&[("fields", ITEM_FIELDS)]).json(&body)).await
    }

    async fn find_files(&self, parent: &DriveId, name: &str) -> Result<Vec<RemoteItem>, DriveError> {
        let url = self.url("/files");
        let query = format!(
            "'{}' in parents and name = '{}' and mimeType != '{FOLDER_MIME_TYPE}' and trashed = false",
            quote(parent.as_str()),
            quote(name)
        );
        let fields = format!("files({ITEM_FIELDS})");
        let response: ListResponse = self
            .send(|http| {
                http.get(&url).query(&[
                    ("q", query.as_str()),
                    ("fields", fields.as_str()),
                    ("orderBy", "createdTime"),
                    ("spaces", "drive"),
                    ("pageSize", "100"),
                ])
            })
            .await?;
        Ok(response.files)
    }

    async fn upload_small(&self, target: UploadTarget<'_>, content: Bytes) -> Result<RemoteItem, DriveError> {
        let (method, url, metadata) = self.upload_request(&target, "multipart");
        let (content_type, body) = multipart(&metadata, &content)?;
        let body = Bytes::from(body);
        let build = |http: &reqwest::Client| {
            http.request(method.clone(), &url)
                .header(CONTENT_TYPE, &content_type)
                .timeout(UPLOAD_TIMEOUT)
                .body(body.clone())
        };
        match target {
            UploadTarget::New { .. } => self.send_create(build).await,
            UploadTarget::Existing(_) => self.send(build).await,
        }
    }

    async fn start_resumable(&self, target: UploadTarget<'_>, size: u64) -> Result<String, DriveError> {
        let (method, url, metadata) = self.upload_request(&target, "resumable");
        // Starting a session creates nothing in Drive, so retrying is safe.
        let response = self
            .send_raw(Repeat::Safe, self.retry.max_attempts, |http| {
                http.request(method.clone(), &url)
                    .header("X-Upload-Content-Type", "application/octet-stream")
                    .header("X-Upload-Content-Length", size)
                    .json(&metadata)
            })
            .await?;
        let location = response.headers().get(LOCATION).and_then(|value| value.to_str().ok());
        location.map(str::to_owned).ok_or_else(|| DriveError::Api { status: 200, reason: "no upload session".into() })
    }

    async fn upload_chunk(&self, session: &str, offset: u64, chunk: Bytes, total: u64) -> Result<ChunkOutcome, DriveError> {
        let last = offset + chunk.len() as u64 - 1;
        let range = format!("bytes {offset}-{last}/{total}");
        // One attempt: after a failure the caller asks Drive what it holds.
        let response = self
            .send_raw(Repeat::NotAfterTimeout, 1, |http| {
                http.put(session).header(CONTENT_RANGE, &range).timeout(UPLOAD_TIMEOUT).body(chunk.clone())
            })
            .await?;
        Self::chunk_outcome(response).await
    }

    async fn upload_status(&self, session: &str, total: u64) -> Result<ChunkOutcome, DriveError> {
        let range = format!("bytes */{total}");
        let response = self
            .send_raw(Repeat::Safe, self.retry.max_attempts, |http| {
                http.put(session).header(CONTENT_RANGE, &range).header(reqwest::header::CONTENT_LENGTH, 0)
            })
            .await?;
        Self::chunk_outcome(response).await
    }

    async fn move_item(&self, id: &DriveId, from: &DriveId, to: &DriveId, name: &str) -> Result<RemoteItem, DriveError> {
        let url = self.url(&format!("/files/{}", urlencode_path(id.as_str())));
        let body = serde_json::json!({ "name": name });
        self.send(|http| {
            let mut request = http.patch(&url).query(&[("fields", ITEM_FIELDS)]).json(&body);
            if from != to {
                request = request.query(&[("addParents", to.as_str()), ("removeParents", from.as_str())]);
            }
            request
        })
        .await
    }

    async fn keep_head_revision(&self, id: &DriveId) -> Result<(), DriveError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Head {
            head_revision_id: Option<String>,
        }
        let file_url = self.url(&format!("/files/{}", urlencode_path(id.as_str())));
        let head: Head = self.send(|http| http.get(&file_url).query(&[("fields", "headRevisionId")])).await?;
        let Some(revision) = head.head_revision_id else { return Ok(()) };
        let url = self.url(&format!("/files/{}/revisions/{}", urlencode_path(id.as_str()), urlencode_path(&revision)));
        let body = serde_json::json!({ "keepForever": true });
        let _: serde_json::Value = self.send(|http| http.patch(&url).query(&[("fields", "id,keepForever")]).json(&body)).await?;
        Ok(())
    }
}

/// Drive IDs are URL-safe in practice; encode anyway so a malformed ID can
/// never change the request path.
fn urlencode_path(id: &str) -> String {
    id.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::auth::AuthError;
    use crate::drive::{ChunkOutcome, UploadTarget};
    use wiremock::matchers::{body_json, header, method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    /// Hands out "token-N", counting how often the cache was invalidated.
    #[derive(Default)]
    struct CountingTokens {
        invalidations: AtomicUsize,
    }

    impl AccessTokens for CountingTokens {
        async fn access_token(&self) -> Result<String, AuthError> {
            Ok(format!("token-{}", self.invalidations.load(Ordering::SeqCst)))
        }
        async fn invalidate(&self) {
            self.invalidations.fetch_add(1, Ordering::SeqCst);
        }
    }

    async fn drive(server: &MockServer) -> HttpDrive<CountingTokens> {
        HttpDrive::with_base(reqwest::Client::new(), CountingTokens::default(), server.uri(), RetryPolicy::immediate(3))
    }

    fn folder_json(id: &str, name: &str) -> serde_json::Value {
        serde_json::json!({ "id": id, "name": name, "mimeType": FOLDER_MIME_TYPE, "trashed": false, "parents": ["root"] })
    }

    #[tokio::test]
    async fn creates_a_folder_with_the_right_body_and_auth() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/files"))
            .and(header("authorization", "Bearer token-0"))
            .and(body_json(serde_json::json!({ "name": "Backpack", "mimeType": FOLDER_MIME_TYPE, "parents": ["root"] })))
            .respond_with(ResponseTemplate::new(200).set_body_json(folder_json("f1", "Backpack")))
            .expect(1)
            .mount(&server)
            .await;
        let item = drive(&server).await.create_folder(&DriveId::my_drive(), "Backpack").await.unwrap();
        assert_eq!(item.id, DriveId::new("f1"));
        assert!(item.is_folder());
    }

    #[tokio::test]
    async fn folder_search_escapes_quotes_in_names() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/files"))
            .and(query_param(
                "q",
                format!("'root' in parents and name = 'Jiri\\'s files' and mimeType = '{FOLDER_MIME_TYPE}' and trashed = false"),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({ "files": [folder_json("f1", "Jiri's files")] })))
            .expect(1)
            .mount(&server)
            .await;
        let found = drive(&server).await.find_folders(&DriveId::my_drive(), "Jiri's files").await.unwrap();
        assert_eq!(found.len(), 1);
    }

    #[tokio::test]
    async fn rate_limits_are_retried_then_succeed() {
        let server = MockServer::start().await;
        Mock::given(path("/files/abc"))
            .respond_with(ResponseTemplate::new(403).set_body_json(serde_json::json!({
                "error": { "code": 403, "errors": [{ "reason": "userRateLimitExceeded" }] }
            })))
            .up_to_n_times(2)
            .mount(&server)
            .await;
        Mock::given(path("/files/abc"))
            .respond_with(ResponseTemplate::new(200).set_body_json(folder_json("abc", "x")))
            .mount(&server)
            .await;
        let item = drive(&server).await.get(&DriveId::new("abc")).await.unwrap();
        assert_eq!(item.name, "x");
    }

    #[tokio::test]
    async fn persistent_server_errors_give_up_after_the_policy_limit() {
        let server = MockServer::start().await;
        Mock::given(path("/files/abc")).respond_with(ResponseTemplate::new(503)).expect(3).mount(&server).await;
        let result = drive(&server).await.get(&DriveId::new("abc")).await;
        assert!(matches!(result, Err(DriveError::Unavailable)));
    }

    #[tokio::test]
    async fn an_expired_token_is_refreshed_once() {
        let server = MockServer::start().await;
        Mock::given(path("/files/abc"))
            .and(header("authorization", "Bearer token-0"))
            .respond_with(ResponseTemplate::new(401))
            .mount(&server)
            .await;
        Mock::given(path("/files/abc"))
            .and(header("authorization", "Bearer token-1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(folder_json("abc", "x")))
            .mount(&server)
            .await;
        let drive = drive(&server).await;
        drive.get(&DriveId::new("abc")).await.unwrap();
        assert_eq!(drive.tokens().invalidations.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn permanent_errors_are_classified_not_retried() {
        let server = MockServer::start().await;
        Mock::given(path("/files/gone")).respond_with(ResponseTemplate::new(404)).expect(1).mount(&server).await;
        Mock::given(method("POST"))
            .and(path("/files"))
            .respond_with(ResponseTemplate::new(403).set_body_json(serde_json::json!({
                "error": { "code": 403, "errors": [{ "reason": "storageQuotaExceeded" }] }
            })))
            .expect(1)
            .mount(&server)
            .await;
        let drive = drive(&server).await;
        assert!(matches!(drive.get(&DriveId::new("gone")).await, Err(DriveError::NotFound)));
        assert!(matches!(drive.create_folder(&DriveId::my_drive(), "x").await, Err(DriveError::StorageFull)));
    }

    #[tokio::test]
    async fn reads_the_account_email() {
        let server = MockServer::start().await;
        Mock::given(path("/about"))
            .and(query_param("fields", "user(emailAddress)"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({ "user": { "emailAddress": "you@gmail.com" } })))
            .mount(&server)
            .await;
        assert_eq!(drive(&server).await.account_email().await.unwrap(), "you@gmail.com");
    }

    fn file_json(id: &str, name: &str, md5: &str) -> serde_json::Value {
        serde_json::json!({ "id": id, "name": name, "mimeType": "text/plain", "parents": ["p"], "md5Checksum": md5 })
    }

    #[tokio::test]
    async fn small_uploads_send_metadata_and_content_in_one_request() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/upload/files"))
            .and(query_param("uploadType", "multipart"))
            .respond_with(ResponseTemplate::new(200).set_body_json(file_json("f1", "a.txt", "abc")))
            .expect(1)
            .mount(&server)
            .await;
        let drive = drive(&server).await;
        let parent = DriveId::new("p");
        let item = drive.upload_small(UploadTarget::New { parent: &parent, name: "a.txt" }, Bytes::from_static(b"hello")).await.unwrap();
        assert_eq!(item.md5_checksum.as_deref(), Some("abc"));

        let request = &server.received_requests().await.unwrap()[0];
        let content_type = request.headers.get("content-type").unwrap().to_str().unwrap();
        let boundary = content_type.strip_prefix("multipart/related; boundary=").unwrap();
        let body = String::from_utf8(request.body.clone()).unwrap();
        assert!(body.starts_with(&format!("--{boundary}\r\nContent-Type: application/json")));
        assert!(body.contains(r#""name":"a.txt""#) && body.contains(r#""parents":["p"]"#));
        assert!(body.ends_with(&format!("\r\n\r\nhello\r\n--{boundary}--")));
    }

    #[tokio::test]
    async fn new_revisions_patch_the_existing_file() {
        let server = MockServer::start().await;
        Mock::given(method("PATCH"))
            .and(path("/upload/files/f1"))
            .and(query_param("uploadType", "multipart"))
            .respond_with(ResponseTemplate::new(200).set_body_json(file_json("f1", "a.txt", "def")))
            .expect(1)
            .mount(&server)
            .await;
        let id = DriveId::new("f1");
        drive(&server).await.upload_small(UploadTarget::Existing(&id), Bytes::from_static(b"v2")).await.unwrap();
    }

    #[tokio::test]
    async fn a_create_that_timed_out_is_not_repeated() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/upload/files"))
            .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(2)))
            .expect(1)
            .mount(&server)
            .await;
        let http = reqwest::Client::builder().timeout(Duration::from_millis(300)).build().unwrap();
        let drive = HttpDrive::with_base(http, CountingTokens::default(), server.uri(), RetryPolicy::immediate(3));
        let parent = DriveId::new("p");
        let result = drive.upload_small(UploadTarget::New { parent: &parent, name: "a" }, Bytes::from_static(b"x")).await;
        assert!(matches!(result, Err(DriveError::Network(_))));
    }

    #[tokio::test]
    async fn network_errors_never_carry_the_request_url() {
        // Nothing listens here: the chunk request fails to connect.
        let drive = HttpDrive::with_base(reqwest::Client::new(), CountingTokens::default(), "http://127.0.0.1:9".into(), RetryPolicy::immediate(1));
        let session = "http://127.0.0.1:9/upload/files?upload_id=SECRET-SESSION";
        let error = drive.upload_chunk(session, 0, Bytes::from_static(b"x"), 1).await.unwrap_err();
        assert!(matches!(error, DriveError::Network(_)));
        let text = format!("{error} {error:?}");
        assert!(!text.contains("SECRET-SESSION") && !text.contains("upload_id"), "{text}");
    }

    #[tokio::test]
    async fn resumable_uploads_report_progress_and_completion() {
        let server = MockServer::start().await;
        let session = format!("{}/session/xyz", server.uri());
        Mock::given(method("POST"))
            .and(path("/upload/files"))
            .and(query_param("uploadType", "resumable"))
            .and(header("x-upload-content-length", "10"))
            .respond_with(ResponseTemplate::new(200).insert_header("location", session.as_str()))
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path("/session/xyz"))
            .and(header("content-range", "bytes 0-5/10"))
            .respond_with(ResponseTemplate::new(308).insert_header("range", "bytes=0-3"))
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path("/session/xyz"))
            .and(header("content-range", "bytes */10"))
            .respond_with(ResponseTemplate::new(308))
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path("/session/xyz"))
            .and(header("content-range", "bytes 4-9/10"))
            .respond_with(ResponseTemplate::new(200).set_body_json(file_json("f9", "big.bin", "m")))
            .mount(&server)
            .await;

        let drive = drive(&server).await;
        let parent = DriveId::new("p");
        let uri = drive.start_resumable(UploadTarget::New { parent: &parent, name: "big.bin" }, 10).await.unwrap();
        assert_eq!(uri, session);
        let first = drive.upload_chunk(&uri, 0, Bytes::from_static(b"012345"), 10).await.unwrap();
        assert_eq!(first, ChunkOutcome::Incomplete { committed: 4 });
        let status = drive.upload_status(&uri, 10).await.unwrap();
        assert_eq!(status, ChunkOutcome::Incomplete { committed: 0 });
        let done = drive.upload_chunk(&uri, 4, Bytes::from_static(b"456789"), 10).await.unwrap();
        assert!(matches!(done, ChunkOutcome::Complete(item) if item.id == DriveId::new("f9")));
    }

    #[tokio::test]
    async fn moves_change_parents_and_name_together() {
        let server = MockServer::start().await;
        Mock::given(method("PATCH"))
            .and(path("/files/f1"))
            .and(query_param("addParents", "new"))
            .and(query_param("removeParents", "old"))
            .and(body_json(serde_json::json!({ "name": "b.txt" })))
            .respond_with(ResponseTemplate::new(200).set_body_json(file_json("f1", "b.txt", "m")))
            .expect(1)
            .mount(&server)
            .await;
        let drive = drive(&server).await;
        drive.move_item(&DriveId::new("f1"), &DriveId::new("old"), &DriveId::new("new"), "b.txt").await.unwrap();
    }

    #[tokio::test]
    async fn keeps_the_head_revision_forever() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/files/f1"))
            .and(query_param("fields", "headRevisionId"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({ "headRevisionId": "r7" })))
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .and(path("/files/f1/revisions/r7"))
            .and(body_json(serde_json::json!({ "keepForever": true })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({ "id": "r7", "keepForever": true })))
            .expect(1)
            .mount(&server)
            .await;
        drive(&server).await.keep_head_revision(&DriveId::new("f1")).await.unwrap();
    }

    #[test]
    fn ids_cannot_escape_the_request_path() {
        assert_eq!(urlencode_path("1AbC-_9"), "1AbC-_9");
        assert_eq!(urlencode_path("../x?y"), "%2E%2E%2Fx%3Fy");
    }
}
