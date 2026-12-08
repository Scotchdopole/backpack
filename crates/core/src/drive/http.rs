//! [`DriveApi`] over Google Drive API v3.

use std::time::Duration;

use reqwest::{Method, RequestBuilder, Response, StatusCode};
use serde::Deserialize;
use serde::de::DeserializeOwned;

use super::retry::{RetryPolicy, is_transient};
use super::{DriveApi, DriveError, DriveId, FOLDER_MIME_TYPE, Page, RemoteItem};
use crate::auth::AccessTokens;

const DRIVE_API: &str = "https://www.googleapis.com/drive/v3";
const ITEM_FIELDS: &str = "id,name,mimeType,trashed,parents,md5Checksum";

pub struct HttpDrive<T: AccessTokens> {
    http: reqwest::Client,
    tokens: T,
    base: String,
    retry: RetryPolicy,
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
        Self { http, tokens, base: DRIVE_API.into(), retry: RetryPolicy::default() }
    }

    /// For tests: a mock server and a retry policy that does not sleep.
    pub fn with_base(http: reqwest::Client, tokens: T, base: String, retry: RetryPolicy) -> Self {
        Self { http, tokens, base, retry }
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
        let mut attempt = 0;
        let mut refreshed = false;
        loop {
            attempt += 1;
            let token = self.tokens.access_token().await?;
            let result = build(&self.http).bearer_auth(token).send().await;
            let response = match result {
                Ok(response) => response,
                Err(error) if attempt < self.retry.max_attempts && (error.is_timeout() || error.is_connect()) => {
                    tokio::time::sleep(self.retry.delay(attempt, None)).await;
                    continue;
                }
                Err(error) => return Err(DriveError::Network(error)),
            };

            let status = response.status();
            if status.is_success() {
                return response.json().await.map_err(DriveError::Network);
            }
            if status == StatusCode::UNAUTHORIZED && !refreshed {
                refreshed = true;
                self.tokens.invalidate().await;
                continue;
            }
            let retry_after = retry_after(&response);
            let reason = error_reason(response).await;
            if is_transient(status.as_u16(), &reason) {
                if attempt < self.retry.max_attempts {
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
        self.send(|http| http.request(Method::POST, &url).query(&[("fields", ITEM_FIELDS)]).json(&body)).await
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

    #[test]
    fn ids_cannot_escape_the_request_path() {
        assert_eq!(urlencode_path("1AbC-_9"), "1AbC-_9");
        assert_eq!(urlencode_path("../x?y"), "%2E%2E%2Fx%3Fy");
    }
}
