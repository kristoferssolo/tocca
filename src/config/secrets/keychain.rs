use std::env;
use std::str;

use security_framework::base;
use security_framework::os::macos::keychain::SecKeychain;
use security_framework_sys::base::{errSecDuplicateItem, errSecItemNotFound};

use crate::config::secrets::{SecretError, SecretStore, SecretToken, TokenKind};

const SERVICE: &str = "tocca";

/// Generic passwords stored in the user's macOS login Keychain
///
/// Security.framework transfers passwords directly to Keychain Services
/// without passing them through a subprocess.
pub struct LoginKeychain(SecKeychain);

impl LoginKeychain {
    /// Opens the login Keychain explicitly so the user's configured default
    /// Keychain cannot redirect tocca credentials to another store
    ///
    /// # Errors
    /// Returns a credential error if the home directory or login Keychain is unavailable.
    pub fn open() -> Result<Self, SecretError> {
        let home = env::home_dir().ok_or(SecretError::NoHomeDirectory)?;
        SecKeychain::open(home.join("Library/Keychains/login.keychain-db"))
            .map(Self)
            .map_err(SecretError::OpenKeychain)
    }
}

impl SecretStore for LoginKeychain {
    fn read(&self, kind: TokenKind) -> Result<SecretToken, SecretError> {
        let (password, _) = self
            .0
            .find_generic_password(SERVICE, kind.account())
            .map_err(|source| {
                if source.code() == errSecItemNotFound {
                    SecretError::Missing { kind }
                } else {
                    keychain_error("read", kind, source)
                }
            })?;
        let value = str::from_utf8(password.as_ref()).map_err(|_| SecretError::InvalidToken {
            kind,
            reason: "expected UTF-8 text in the login Keychain",
        })?;
        SecretToken::new(kind, value.to_owned())
    }

    fn write(&self, token: &SecretToken) -> Result<(), SecretError> {
        let kind = token.kind();
        let account = kind.account();
        let value = token.expose_secret().as_bytes();
        // Adding first lets Keychain enforce uniqueness if two auth calls race
        match self.0.add_generic_password(SERVICE, account, value) {
            Err(error) if error.code() == errSecDuplicateItem => self
                .0
                .find_generic_password(SERVICE, account)
                .and_then(|(_, mut item)| item.set_password(value)),
            result => result,
        }
        .map_err(|source| keychain_error("store", kind, source))
    }
}

const fn keychain_error(
    operation: &'static str,
    kind: TokenKind,
    source: base::Error,
) -> SecretError {
    SecretError::Keychain {
        operation,
        kind,
        source,
    }
}
