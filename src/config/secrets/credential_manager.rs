//! Tokens in Windows Credential Manager, as generic credentials of the
//! signed-in user.
//!
//! Each credential is named `<account>.<service>` and stays on this machine:
//! the default persistence would copy it to other machines of a roaming
//! profile.
//!
//! The tradeoff matches the other platforms: any program running as the user
//! can read the tokens without a prompt.

use crate::config::secrets::{
    SERVICE_VAR, SecretError, SecretStore, SecretToken, TokenKind, service_name,
};
use keyring_core::{Entry, Error as StoreError, api::CredentialStoreApi};
use std::{collections::HashMap, env, sync::Arc};
use windows_native_keyring_store::Store;

/// Generic credentials in the user's Windows Credential Manager
pub struct CredentialManager {
    store: Arc<Store>,
    service: String,
}

impl CredentialManager {
    /// # Errors
    /// Returns a credential error for a malformed service override.
    pub fn open() -> Result<Self, SecretError> {
        let service = service_name(env::var_os(SERVICE_VAR), cfg!(debug_assertions))?;
        Self::new(service)
    }

    fn new(service: String) -> Result<Self, SecretError> {
        let store = Store::new().map_err(|error| SecretError::CredentialStore {
            detail: error.to_string(),
        })?;
        Ok(Self { store, service })
    }

    fn entry(&self, kind: TokenKind) -> Result<Entry, StoreError> {
        let modifiers = HashMap::from([("persistence", "Local")]);
        self.store
            .build(&self.service, kind.account(), Some(&modifiers))
    }
}

impl SecretStore for CredentialManager {
    fn read(&self, kind: TokenKind) -> Result<SecretToken, SecretError> {
        let value = self
            .entry(kind)
            .and_then(|entry| entry.get_password())
            .map_err(|error| match error {
                StoreError::NoEntry => SecretError::Missing { kind },
                error => credential_error("read", kind, &error),
            })?;
        SecretToken::new(kind, value)
    }

    fn write(&self, token: &SecretToken) -> Result<(), SecretError> {
        let kind = token.kind();
        self.entry(kind)
            .and_then(|entry| entry.set_password(token.expose_secret()))
            .map_err(|error| credential_error("store", kind, &error))
    }
}

/// Keeps only the message, as some store errors carry the stored bytes
fn credential_error(operation: &'static str, kind: TokenKind, error: &StoreError) -> SecretError {
    SecretError::Credential {
        operation,
        kind,
        detail: error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use claims::{assert_err, assert_ok};
    use std::{assert_matches, process};

    /// Removes the test's credentials even when an assertion fails
    struct Cleanup<'a>(&'a CredentialManager);

    impl Drop for Cleanup<'_> {
        fn drop(&mut self) {
            for kind in [TokenKind::Jira, TokenKind::GitHub] {
                let _ = self
                    .0
                    .entry(kind)
                    .and_then(|entry| entry.delete_credential());
            }
        }
    }

    #[test]
    fn tokens_are_replaced_without_touching_other_sources() {
        let store = assert_ok!(CredentialManager::new(format!(
            "tocca-test-{}",
            process::id()
        )));
        let _cleanup = Cleanup(&store);
        let write = |kind, value: &str| {
            assert_ok!(store.write(&assert_ok!(SecretToken::new(kind, value.to_owned()))));
        };
        let missing = assert_err!(store.read(TokenKind::Jira));
        assert_matches!(
            missing,
            SecretError::Missing {
                kind: TokenKind::Jira
            }
        );

        write(TokenKind::Jira, "jira-old");
        write(TokenKind::GitHub, "github-fixture");
        write(TokenKind::Jira, "jira-new");

        assert_eq!(
            assert_ok!(store.read(TokenKind::Jira)).expose_secret(),
            "jira-new"
        );
        assert_eq!(
            assert_ok!(store.read(TokenKind::GitHub)).expose_secret(),
            "github-fixture"
        );
    }
}
