//! Where the refresh token lives: Windows Credential Manager, nowhere else.

use std::collections::HashMap;
use std::sync::Arc;

use keyring_core::{CredentialStore, Entry};

use super::AuthError;

/// Storage for the one long-lived secret Backpack holds: the refresh token.
pub trait SecretStore: Send + Sync {
    fn load(&self) -> Result<Option<String>, AuthError>;
    fn save(&self, refresh_token: &str) -> Result<(), AuthError>;
    /// Removing a token that is not there is not an error.
    fn delete(&self) -> Result<(), AuthError>;
}

const SERVICE: &str = "Backpack";
const USER: &str = "google-refresh-token";

/// The refresh token in Windows Credential Manager, persisted for this user
/// on this machine only (`Local`, never roaming to other machines).
pub struct CredentialManager {
    entry: Entry,
}

impl CredentialManager {
    pub fn open() -> Result<Self, AuthError> {
        Self::open_as(USER)
    }

    fn open_as(user: &str) -> Result<Self, AuthError> {
        let store: Arc<CredentialStore> = windows_native_keyring_store::Store::new().map_err(secrets_error)?;
        let entry = Entry::new_in_store_with_modifiers(&store, SERVICE, user, &HashMap::from([("persistence", "Local")]))
            .map_err(secrets_error)?;
        Ok(Self { entry })
    }
}

impl SecretStore for CredentialManager {
    fn load(&self) -> Result<Option<String>, AuthError> {
        match self.entry.get_password() {
            Ok(token) => Ok(Some(token)),
            Err(keyring_core::Error::NoEntry) => Ok(None),
            Err(error) => Err(secrets_error(error)),
        }
    }

    fn save(&self, refresh_token: &str) -> Result<(), AuthError> {
        self.entry.set_password(refresh_token).map_err(secrets_error)
    }

    fn delete(&self) -> Result<(), AuthError> {
        match self.entry.delete_credential() {
            Ok(()) | Err(keyring_core::Error::NoEntry) => Ok(()),
            Err(error) => Err(secrets_error(error)),
        }
    }
}

fn secrets_error(error: keyring_core::Error) -> AuthError {
    // keyring errors never contain the secret itself.
    AuthError::Secrets(error.to_string())
}

/// In-memory store for tests.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct MemorySecrets(std::sync::Mutex<Option<String>>);

#[cfg(test)]
impl SecretStore for MemorySecrets {
    fn load(&self) -> Result<Option<String>, AuthError> {
        Ok(self.0.lock().unwrap().clone())
    }
    fn save(&self, refresh_token: &str) -> Result<(), AuthError> {
        *self.0.lock().unwrap() = Some(refresh_token.to_owned());
        Ok(())
    }
    fn delete(&self) -> Result<(), AuthError> {
        *self.0.lock().unwrap() = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Round-trips through the real Windows Credential Manager under a
    /// throwaway name, and cleans up after itself.
    #[test]
    fn credential_manager_round_trip() {
        let store = CredentialManager::open_as("backpack-test-round-trip").unwrap();
        store.delete().unwrap();
        assert_eq!(store.load().unwrap(), None);
        store.save("token-a").unwrap();
        store.save("token-b").unwrap();
        assert_eq!(store.load().unwrap().as_deref(), Some("token-b"));
        store.delete().unwrap();
        assert_eq!(store.load().unwrap(), None);
        store.delete().unwrap();
    }
}
