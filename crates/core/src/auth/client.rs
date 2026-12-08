//! The user's own OAuth client, as downloaded from Google Cloud Console.

use std::path::Path;

use serde::Deserialize;

use super::AuthError;

/// The OAuth "Desktop app" client the user created (see `docs/GOOGLE_SETUP.md`).
///
/// Google states that a desktop client's secret cannot be kept confidential;
/// it is still never logged, shown or committed.
#[derive(Clone)]
pub struct OAuthClient {
    pub(crate) client_id: String,
    pub(crate) client_secret: String,
}

impl std::fmt::Debug for OAuthClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OAuthClient")
            .field("client_id", &self.client_id)
            .field("client_secret", &"<redacted>")
            .finish()
    }
}

#[derive(Deserialize)]
struct GoogleClientFile {
    installed: Option<GoogleClientSection>,
}

#[derive(Deserialize)]
struct GoogleClientSection {
    client_id: String,
    client_secret: String,
}

impl OAuthClient {
    /// Parses the JSON file Google Cloud Console offers for a Desktop app client.
    pub fn from_google_json(json: &str) -> Result<Self, AuthError> {
        let file: GoogleClientFile = serde_json::from_str(json)
            .map_err(|_| AuthError::ClientConfig("the file is not a Google OAuth client JSON file".into()))?;
        let section = file.installed.ok_or_else(|| {
            AuthError::ClientConfig("the client must be of type \"Desktop app\" (no \"installed\" section)".into())
        })?;
        if section.client_id.trim().is_empty() || section.client_secret.trim().is_empty() {
            return Err(AuthError::ClientConfig("client_id or client_secret is empty".into()));
        }
        Ok(Self { client_id: section.client_id, client_secret: section.client_secret })
    }

    /// Reads the client file from disk.
    pub fn load(path: &Path) -> Result<Self, AuthError> {
        let json = std::fs::read_to_string(path).map_err(|error| {
            AuthError::ClientConfig(format!("cannot read {}: {error}", path.display()))
        })?;
        Self::from_google_json(&json)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_desktop_client_file() {
        let client = OAuthClient::from_google_json(
            r#"{"installed":{"client_id":"id.apps.googleusercontent.com","client_secret":"s3cret",
                "auth_uri":"https://accounts.google.com/o/oauth2/auth","redirect_uris":["http://localhost"]}}"#,
        )
        .unwrap();
        assert_eq!(client.client_id, "id.apps.googleusercontent.com");
        assert_eq!(client.client_secret, "s3cret");
    }

    #[test]
    fn rejects_web_clients_and_garbage() {
        assert!(OAuthClient::from_google_json(r#"{"web":{"client_id":"a","client_secret":"b"}}"#).is_err());
        assert!(OAuthClient::from_google_json("not json").is_err());
        assert!(OAuthClient::from_google_json(r#"{"installed":{"client_id":"","client_secret":"b"}}"#).is_err());
    }

    #[test]
    fn debug_output_never_contains_the_secret() {
        let client = OAuthClient { client_id: "id".into(), client_secret: "s3cret".into() };
        assert!(!format!("{client:?}").contains("s3cret"));
    }
}
