//! Google sign-in: OAuth 2.0 authorization code flow with PKCE and a loopback
//! redirect, as Google recommends for desktop apps. Scope: `drive.file` only.
//!
//! The refresh token is kept in Windows Credential Manager; access tokens live
//! in memory only. Nothing here logs or returns a token to the interface.

mod client;
mod loopback;
mod pkce;
mod secrets;

use std::future::Future;
use std::time::{Duration, Instant};

use reqwest::Url;
use serde::Deserialize;
use tokio::sync::Mutex;

pub use client::OAuthClient;
#[cfg(test)]
pub(crate) use secrets::MemorySecrets;
pub use secrets::{CredentialManager, SecretStore};

use loopback::Loopback;
use pkce::Pkce;
pub(crate) use pkce::random_token;

/// The only permission Backpack asks for: files it created itself.
pub const DRIVE_FILE_SCOPE: &str = "https://www.googleapis.com/auth/drive.file";

/// How long a sign-in may wait in the browser before giving up.
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// Refresh this long before Google's stated expiry.
const EXPIRY_MARGIN: Duration = Duration::from_secs(60);

#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    #[error("the Google OAuth client is not set up: {0}")]
    ClientConfig(String),
    #[error("the browser could not be opened: {0}")]
    Browser(String),
    #[error("sign-in was cancelled")]
    Cancelled,
    #[error("sign-in took too long")]
    TimedOut,
    #[error("access was not granted in the browser")]
    Denied,
    #[error("the Google Drive permission was not granted")]
    ScopeNotGranted,
    #[error("Google no longer accepts Backpack's sign-in")]
    Revoked,
    #[error("not signed in to Google")]
    NotSignedIn,
    #[error("network error while talking to Google: {0}")]
    Network(#[source] reqwest::Error),
    #[error("unexpected response from Google: {0}")]
    Protocol(String),
    #[error("Windows Credential Manager failed: {0}")]
    Secrets(String),
}

impl AuthError {
    /// Without the request URL, so nothing about the request reaches a log.
    pub(crate) fn network(error: reqwest::Error) -> Self {
        AuthError::Network(error.without_url())
    }
}

/// Google's OAuth endpoints; replaced by a mock server in tests.
#[derive(Debug, Clone)]
pub struct AuthEndpoints {
    pub authorize: String,
    pub token: String,
}

impl Default for AuthEndpoints {
    fn default() -> Self {
        Self {
            authorize: "https://accounts.google.com/o/oauth2/v2/auth".into(),
            token: "https://oauth2.googleapis.com/token".into(),
        }
    }
}

/// Something that can hand out a valid access token.
pub trait AccessTokens: Send + Sync {
    fn access_token(&self) -> impl Future<Output = Result<String, AuthError>> + Send;
    /// Forget the cached token (after Google answered 401).
    fn invalidate(&self) -> impl Future<Output = ()> + Send;
}

struct AccessToken {
    value: String,
    refresh_at: Instant,
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    expires_in: u64,
    refresh_token: Option<String>,
    scope: Option<String>,
}

#[derive(Deserialize)]
struct TokenErrorResponse {
    error: String,
}

/// A signed-in (or signing-in) Google account.
pub struct GoogleSession<S: SecretStore> {
    http: reqwest::Client,
    client: OAuthClient,
    endpoints: AuthEndpoints,
    secrets: S,
    cached: Mutex<Option<AccessToken>>,
}

impl<S: SecretStore> GoogleSession<S> {
    pub fn new(http: reqwest::Client, client: OAuthClient, endpoints: AuthEndpoints, secrets: S) -> Self {
        Self { http, client, endpoints, secrets, cached: Mutex::new(None) }
    }

    pub fn is_signed_in(&self) -> Result<bool, AuthError> {
        Ok(self.secrets.load()?.is_some())
    }

    /// Runs the full browser sign-in. `open_browser` must open the given URL in
    /// the user's default browser; `cancel` resolves if the user cancels.
    pub async fn sign_in(
        &self,
        open_browser: impl FnOnce(&Url) -> Result<(), String>,
        cancel: impl Future<Output = ()>,
    ) -> Result<(), AuthError> {
        let pkce = Pkce::generate()?;
        let state = random_token(24)?;
        let loopback = Loopback::bind().await?;
        let redirect_uri = loopback.redirect_uri().to_owned();

        let url = Url::parse_with_params(
            &self.endpoints.authorize,
            [
                ("client_id", self.client.client_id.as_str()),
                ("redirect_uri", redirect_uri.as_str()),
                ("response_type", "code"),
                ("scope", DRIVE_FILE_SCOPE),
                ("code_challenge", pkce.challenge.as_str()),
                ("code_challenge_method", "S256"),
                ("state", state.as_str()),
                ("access_type", "offline"),
                // Always show consent so Google always returns a refresh token.
                ("prompt", "consent"),
            ],
        )
        .map_err(|error| AuthError::ClientConfig(format!("invalid authorization endpoint: {error}")))?;

        open_browser(&url).map_err(AuthError::Browser)?;

        let code = tokio::select! {
            result = loopback.wait_for_code(&state) => result?,
            () = cancel => return Err(AuthError::Cancelled),
            () = tokio::time::sleep(SIGN_IN_TIMEOUT) => return Err(AuthError::TimedOut),
        };

        let tokens = self
            .request_tokens(&[
                ("grant_type", "authorization_code"),
                ("code", code.as_str()),
                ("code_verifier", pkce.verifier.as_str()),
                ("redirect_uri", redirect_uri.as_str()),
            ])
            .await?;

        // With granular consent the user can untick the Drive permission.
        let granted = tokens.scope.as_deref().unwrap_or_default();
        if !granted.split(' ').any(|scope| scope == DRIVE_FILE_SCOPE) {
            return Err(AuthError::ScopeNotGranted);
        }
        let refresh_token = tokens
            .refresh_token
            .as_deref()
            .ok_or_else(|| AuthError::Protocol("Google did not return a refresh token".into()))?;
        self.secrets.save(refresh_token)?;
        *self.cached.lock().await = Some(AccessToken::from_response(&tokens));
        Ok(())
    }

    /// Forgets the account on this computer. Nothing in Drive changes.
    pub async fn sign_out(&self) -> Result<(), AuthError> {
        *self.cached.lock().await = None;
        self.secrets.delete()
    }

    async fn refresh(&self) -> Result<AccessToken, AuthError> {
        let refresh_token = self.secrets.load()?.ok_or(AuthError::NotSignedIn)?;
        match self.request_tokens(&[("grant_type", "refresh_token"), ("refresh_token", &refresh_token)]).await {
            Ok(tokens) => {
                // Google may rotate the refresh token; keep the newest.
                if let Some(rotated) = tokens.refresh_token.as_deref() {
                    self.secrets.save(rotated)?;
                }
                Ok(AccessToken::from_response(&tokens))
            }
            Err(AuthError::Revoked) => {
                // Dead token: remove it rather than retrying it forever.
                self.secrets.delete()?;
                Err(AuthError::Revoked)
            }
            Err(error) => Err(error),
        }
    }

    async fn request_tokens(&self, grant: &[(&str, &str)]) -> Result<TokenResponse, AuthError> {
        let mut form = vec![("client_id", self.client.client_id.as_str()), ("client_secret", &self.client.client_secret)];
        form.extend_from_slice(grant);
        let response = self.http.post(&self.endpoints.token).form(&form).send().await.map_err(AuthError::network)?;
        let status = response.status();
        let body = response.bytes().await.map_err(AuthError::network)?;
        if status.is_success() {
            return serde_json::from_slice(&body)
                .map_err(|_| AuthError::Protocol("malformed token response".into()));
        }
        let reason = serde_json::from_slice::<TokenErrorResponse>(&body).map(|e| e.error).unwrap_or_default();
        Err(match reason.as_str() {
            "invalid_grant" => AuthError::Revoked,
            "invalid_client" | "unauthorized_client" => {
                AuthError::ClientConfig("Google rejected the OAuth client ID or secret".into())
            }
            _ => AuthError::Protocol(format!("token request failed with HTTP {status} ({reason})")),
        })
    }
}

impl AccessToken {
    fn from_response(tokens: &TokenResponse) -> Self {
        let lifetime = Duration::from_secs(tokens.expires_in).saturating_sub(EXPIRY_MARGIN);
        Self { value: tokens.access_token.clone(), refresh_at: Instant::now() + lifetime }
    }
}

impl<S: SecretStore> AccessTokens for GoogleSession<S> {
    async fn access_token(&self) -> Result<String, AuthError> {
        // Holding the lock across the refresh means concurrent callers wait
        // for one refresh instead of each starting their own.
        let mut cached = self.cached.lock().await;
        if let Some(token) = cached.as_ref().filter(|t| Instant::now() < t.refresh_at) {
            return Ok(token.value.clone());
        }
        let fresh = self.refresh().await?;
        let value = fresh.value.clone();
        *cached = Some(fresh);
        Ok(value)
    }

    async fn invalidate(&self) {
        *self.cached.lock().await = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{body_string_contains, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn session(server: &MockServer, secrets: MemorySecrets) -> GoogleSession<MemorySecrets> {
        GoogleSession::new(
            reqwest::Client::new(),
            OAuthClient { client_id: "cid".into(), client_secret: "csecret".into() },
            AuthEndpoints { authorize: format!("{}/auth", server.uri()), token: format!("{}/token", server.uri()) },
            secrets,
        )
    }

    fn signed_in() -> MemorySecrets {
        let secrets = MemorySecrets::default();
        secrets.save("refresh-1").unwrap();
        secrets
    }

    /// Plays the browser: follows the authorization URL straight to the redirect.
    fn fake_browser(approve: bool) -> impl FnOnce(&Url) -> Result<(), String> {
        move |url: &Url| {
            let pairs: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
            assert_eq!(pairs["scope"], DRIVE_FILE_SCOPE);
            assert_eq!(pairs["code_challenge_method"], "S256");
            assert!(pairs["redirect_uri"].starts_with("http://127.0.0.1:"));
            let query = if approve { "code=the-code" } else { "error=access_denied" };
            let target = format!("{}/?state={}&{query}", pairs["redirect_uri"], pairs["state"]);
            tokio::spawn(async move { reqwest::get(target).await.unwrap() });
            Ok(())
        }
    }

    #[tokio::test]
    async fn sign_in_exchanges_the_code_with_the_verifier_and_stores_the_refresh_token() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/token"))
            .and(body_string_contains("grant_type=authorization_code"))
            .and(body_string_contains("code=the-code"))
            .and(body_string_contains("code_verifier="))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "access_token": "access-1", "expires_in": 3599, "refresh_token": "refresh-1",
                "scope": DRIVE_FILE_SCOPE, "token_type": "Bearer"
            })))
            .expect(1)
            .mount(&server)
            .await;

        let session = session(&server, MemorySecrets::default());
        session.sign_in(fake_browser(true), std::future::pending()).await.unwrap();

        assert!(session.is_signed_in().unwrap());
        assert_eq!(session.access_token().await.unwrap(), "access-1");
    }

    #[tokio::test]
    async fn declining_in_the_browser_stores_nothing() {
        let server = MockServer::start().await;
        let session = session(&server, MemorySecrets::default());
        let result = session.sign_in(fake_browser(false), std::future::pending()).await;
        assert!(matches!(result, Err(AuthError::Denied)));
        assert!(!session.is_signed_in().unwrap());
    }

    #[tokio::test]
    async fn an_unticked_drive_permission_is_refused() {
        let server = MockServer::start().await;
        Mock::given(path("/token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "access_token": "a", "expires_in": 3599, "refresh_token": "r", "scope": "openid"
            })))
            .mount(&server)
            .await;
        let session = session(&server, MemorySecrets::default());
        let result = session.sign_in(fake_browser(true), std::future::pending()).await;
        assert!(matches!(result, Err(AuthError::ScopeNotGranted)));
        assert!(!session.is_signed_in().unwrap());
    }

    #[tokio::test]
    async fn cancelling_stops_waiting_for_the_browser() {
        let server = MockServer::start().await;
        let session = session(&server, MemorySecrets::default());
        let result = session.sign_in(|_| Ok(()), std::future::ready(())).await;
        assert!(matches!(result, Err(AuthError::Cancelled)));
    }

    #[tokio::test]
    async fn access_tokens_are_refreshed_once_and_cached() {
        let server = MockServer::start().await;
        Mock::given(path("/token"))
            .and(body_string_contains("grant_type=refresh_token"))
            .and(body_string_contains("refresh_token=refresh-1"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"access_token": "fresh", "expires_in": 3599})),
            )
            .expect(1)
            .mount(&server)
            .await;

        let session = session(&server, signed_in());
        assert_eq!(session.access_token().await.unwrap(), "fresh");
        assert_eq!(session.access_token().await.unwrap(), "fresh");
    }

    #[tokio::test]
    async fn invalidating_forces_a_new_refresh() {
        let server = MockServer::start().await;
        Mock::given(path("/token"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"access_token": "fresh", "expires_in": 3599})),
            )
            .expect(2)
            .mount(&server)
            .await;
        let session = session(&server, signed_in());
        session.access_token().await.unwrap();
        session.invalidate().await;
        session.access_token().await.unwrap();
    }

    #[tokio::test]
    async fn a_revoked_refresh_token_is_deleted_not_retried() {
        let server = MockServer::start().await;
        Mock::given(path("/token"))
            .respond_with(ResponseTemplate::new(400).set_body_json(serde_json::json!({"error": "invalid_grant"})))
            .expect(1)
            .mount(&server)
            .await;
        let session = session(&server, signed_in());
        assert!(matches!(session.access_token().await, Err(AuthError::Revoked)));
        assert!(!session.is_signed_in().unwrap());
        assert!(matches!(session.access_token().await, Err(AuthError::NotSignedIn)));
    }

    #[tokio::test]
    async fn a_rotated_refresh_token_replaces_the_old_one() {
        let server = MockServer::start().await;
        Mock::given(path("/token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "access_token": "a", "expires_in": 3599, "refresh_token": "refresh-2"
            })))
            .mount(&server)
            .await;
        let session = session(&server, signed_in());
        session.access_token().await.unwrap();
        assert_eq!(session.secrets.load().unwrap().as_deref(), Some("refresh-2"));
    }

    #[tokio::test]
    async fn sign_out_forgets_the_account() {
        let server = MockServer::start().await;
        let session = session(&server, signed_in());
        session.sign_out().await.unwrap();
        assert!(!session.is_signed_in().unwrap());
    }
}
