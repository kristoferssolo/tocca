#[cfg(unix)]
use rpassword::{Config, ConfigBuilder, prompt_password_with_config};
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
use std::ffi::OsString;
use std::{fmt, io, str::FromStr};
use thiserror::Error;
use zeroize::Zeroizing;

#[cfg(windows)]
mod credential_manager;
#[cfg(target_os = "macos")]
mod keychain;
#[cfg(any(target_os = "linux", all(test, unix)))]
mod secret_service;
#[cfg(any(target_os = "linux", all(test, unix)))]
mod tool;

#[cfg(windows)]
pub use crate::config::secrets::credential_manager::CredentialManager;
#[cfg(target_os = "macos")]
pub use crate::config::secrets::keychain::LoginKeychain;
#[cfg(target_os = "linux")]
pub use crate::config::secrets::secret_service::SecretService;

/// The service the tokens are stored under
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
const SERVICE: &str = "tocca";
/// Names another service in a debug build, so development never touches the
/// real tokens
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
const SERVICE_VAR: &str = "TOCCA_KEYCHAIN_SERVICE";

/// Opens where this platform keeps tokens: the login Keychain on macOS, the
/// desktop Secret Service on Linux, and Credential Manager on Windows
///
/// # Errors
/// Returns a credential error if the store cannot be located, the service
/// override is malformed, or the platform has no supported store.
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
pub fn open_store() -> Result<Box<dyn SecretStore>, SecretError> {
    #[cfg(target_os = "macos")]
    let store = LoginKeychain::open()?;
    #[cfg(target_os = "linux")]
    let store = SecretService::open()?;
    #[cfg(windows)]
    let store = CredentialManager::open()?;
    Ok(Box::new(store))
}

/// Tokens are stored only on macOS, Linux, and Windows
///
/// # Errors
/// Always returns [`SecretError::NoKeychain`].
#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
pub const fn open_store() -> Result<Box<dyn SecretStore>, SecretError> {
    Err(SecretError::NoKeychain)
}

/// The service name: the `requested` override in a `debug` build, otherwise
/// the real one
///
/// An override that is not a service name is refused rather than ignored, so
/// a typo cannot point development at the real tokens.
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
fn service_name(requested: Option<OsString>, debug: bool) -> Result<String, SecretError> {
    let Some(value) = requested.filter(|_| debug) else {
        return Ok(SERVICE.to_owned());
    };
    value
        .into_string()
        .ok()
        .filter(|name| is_service_name(name))
        .ok_or(SecretError::InvalidService)
}

/// A name that needs no quoting in a `security -i` command
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
fn is_service_name(service: &str) -> bool {
    !service.is_empty()
        && service
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

/// Credential account names under the tocca service
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TokenKind {
    Jira,
    GitHub,
    Slack,
}

impl TokenKind {
    #[must_use]
    pub const fn account(self) -> &'static str {
        match self {
            Self::Jira => "jira",
            Self::GitHub => "github",
            Self::Slack => "slack",
        }
    }
}

impl fmt::Display for TokenKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.account())
    }
}

impl FromStr for TokenKind {
    type Err = SecretError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "jira" => Ok(Self::Jira),
            "github" => Ok(Self::GitHub),
            "slack" => Ok(Self::Slack),
            _ => Err(SecretError::UnknownKind),
        }
    }
}

/// A token whose display and debug representations redact its value
pub struct SecretToken {
    kind: TokenKind,
    value: Zeroizing<String>,
}

impl SecretToken {
    /// Validates and takes ownership of a token
    ///
    /// # Errors
    /// Returns an error for empty or malformed values.
    pub fn new(kind: TokenKind, value: String) -> Result<Self, SecretError> {
        let value = Zeroizing::new(value);
        if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_graphic()) {
            return Err(SecretError::InvalidToken {
                kind,
                reason: "expected nonempty text without spaces or control characters",
            });
        }
        if kind == TokenKind::Slack && value.strip_prefix("xoxp-").is_none_or(str::is_empty) {
            return Err(SecretError::InvalidToken {
                kind,
                reason: "expected an xoxp- Slack user token",
            });
        }
        Ok(Self { kind, value })
    }

    #[must_use]
    pub const fn kind(&self) -> TokenKind {
        self.kind
    }

    /// Borrows the raw token when constructing an authenticated API client
    #[must_use]
    pub fn expose_secret(&self) -> &str {
        &self.value
    }
}

impl fmt::Debug for SecretToken {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, formatter)
    }
}

impl fmt::Display for SecretToken {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("[REDACTED]")
    }
}

/// Storage for the three source credentials
pub trait SecretStore {
    /// Returns the token for a source
    ///
    /// # Errors
    /// Returns a missing token error when no token exists, or a store error on failure.
    fn read(&self, kind: TokenKind) -> Result<SecretToken, SecretError>;

    /// Creates or replaces the token for its source
    ///
    /// # Errors
    /// Returns an error if the store rejects the write.
    fn write(&self, token: &SecretToken) -> Result<(), SecretError>;
}

/// Why a credential could not be read or stored
#[derive(Debug, Error)]
pub enum SecretError {
    #[error("expected a token source of jira, github, or slack")]
    UnknownKind,
    #[cfg_attr(
        unix,
        error("the {kind} token is missing. Add it in Settings or run `tocca auth {kind}`")
    )]
    #[cfg_attr(not(unix), error("the {kind} token is missing. Add it in Settings"))]
    Missing { kind: TokenKind },
    #[error("invalid {kind} token: {reason}")]
    InvalidToken {
        kind: TokenKind,
        reason: &'static str,
    },
    #[error("could not read the {kind} token from stdin")]
    Input {
        kind: TokenKind,
        #[source]
        source: io::Error,
    },
    #[error(
        "tokens are stored only in the macOS login Keychain, the Linux Secret Service, or Windows Credential Manager"
    )]
    NoKeychain,
    #[error("the credential operation was interrupted. Try again")]
    Interrupted,
    #[cfg(target_os = "macos")]
    #[error("could not find the home directory to locate the login Keychain")]
    NoHomeDirectory,
    #[cfg(any(target_os = "macos", target_os = "linux", windows))]
    #[error(
        "TOCCA_KEYCHAIN_SERVICE must be letters, digits, dots, dashes, or underscores, so tocca does not fall back to the real tokens"
    )]
    InvalidService,
    #[cfg(target_os = "macos")]
    #[error("could not run /usr/bin/security for the {kind} token")]
    KeychainTool {
        kind: TokenKind,
        #[source]
        source: io::Error,
    },
    #[cfg(target_os = "macos")]
    #[error("could not {operation} the {kind} token in the login Keychain: {detail}")]
    Keychain {
        operation: &'static str,
        kind: TokenKind,
        detail: String,
    },
    #[cfg(any(target_os = "linux", all(test, unix)))]
    #[error(
        "could not run secret-tool for the {kind} token. Install libsecret-tools (Debian, Ubuntu) or libsecret (Fedora, Arch)"
    )]
    SecretTool {
        kind: TokenKind,
        #[source]
        source: io::Error,
    },
    #[cfg(any(target_os = "linux", all(test, unix)))]
    #[error("could not {operation} the {kind} token in the Secret Service: {problem}")]
    SecretService {
        operation: &'static str,
        kind: TokenKind,
        problem: ServiceProblem,
    },
    #[cfg(windows)]
    #[error("could not open Windows Credential Manager: {detail}")]
    CredentialStore { detail: String },
    #[cfg(windows)]
    #[error("could not {operation} the {kind} token in Windows Credential Manager: {detail}")]
    Credential {
        operation: &'static str,
        kind: TokenKind,
        detail: String,
    },
}

/// What went wrong without exposing any of the tool's output
#[cfg(any(target_os = "linux", all(test, unix)))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum ServiceProblem {
    #[error(
        "no Secret Service is running in this session. Start GNOME Keyring, KWallet, or another provider"
    )]
    Unavailable,
    #[error("the keyring is locked. Unlock it and try again")]
    Locked,
    #[error("it did not answer in time. Unlock the keyring if it asks, then try again")]
    TimedOut,
    #[error("secret-tool failed. Check your desktop keyring and try again")]
    Failed,
    #[error("the saved token could not be verified")]
    Unconfirmed,
}

impl SecretError {
    /// What went wrong, safe to log where the message is not
    #[must_use]
    pub const fn category(&self) -> &'static str {
        match self {
            Self::UnknownKind => "unknown_kind",
            Self::Missing { .. } => "missing",
            Self::InvalidToken { .. } => "invalid_token",
            Self::Input { .. } => "input",
            Self::NoKeychain => "no_keychain",
            Self::Interrupted => "credential_worker",
            #[cfg(target_os = "macos")]
            Self::NoHomeDirectory => "no_home_directory",
            #[cfg(any(target_os = "macos", target_os = "linux", windows))]
            Self::InvalidService => "invalid_keychain_service",
            #[cfg(target_os = "macos")]
            Self::KeychainTool { .. } => "keychain_tool",
            #[cfg(target_os = "macos")]
            Self::Keychain { .. } => "keychain",
            #[cfg(any(target_os = "linux", all(test, unix)))]
            Self::SecretTool { .. } => "secret_tool",
            #[cfg(any(target_os = "linux", all(test, unix)))]
            Self::SecretService { problem, .. } => match problem {
                ServiceProblem::Unavailable => "secret_service_unavailable",
                ServiceProblem::Locked => "secret_service_locked",
                ServiceProblem::TimedOut => "secret_service_timeout",
                ServiceProblem::Failed | ServiceProblem::Unconfirmed => "secret_service",
            },
            #[cfg(windows)]
            Self::CredentialStore { .. } | Self::Credential { .. } => "credential_manager",
        }
    }
}

/// Prompts for the given credential on stdin without echo and stores it
///
/// The binary can call this for `tocca auth <jira|github|slack>`.
///
/// # Errors
/// Returns a credential error if input is unreadable, invalid, or the write fails.
#[cfg(unix)]
pub fn authenticate(store: &dyn SecretStore, kind: TokenKind) -> Result<(), SecretError> {
    let input = ConfigBuilder::new()
        .input_file_path("/dev/stdin")
        .output_writer(io::stderr())
        .build();
    read_and_store(store, kind, input)
}

#[cfg(unix)]
fn read_and_store(
    store: &dyn SecretStore,
    kind: TokenKind,
    input: Config,
) -> Result<(), SecretError> {
    let prompt = format!("Enter {kind} token: ");
    let value = prompt_password_with_config(prompt, input)
        .map_err(|source| SecretError::Input { kind, source })?;
    let token = SecretToken::new(kind, value)?;
    store.write(&token)
}

#[cfg(test)]
mod tests {
    use super::*;
    use claims::{assert_err, assert_ok};
    use rstest::{fixture, rstest};
    #[cfg(unix)]
    use std::os::unix::ffi::OsStringExt;
    use std::{assert_matches, cell::RefCell, collections::HashMap};

    #[derive(Default)]
    struct MemoryStore(RefCell<HashMap<TokenKind, SecretToken>>);

    impl SecretStore for MemoryStore {
        fn read(&self, kind: TokenKind) -> Result<SecretToken, SecretError> {
            let entries = self.0.borrow();
            let token = entries.get(&kind).ok_or(SecretError::Missing { kind })?;
            SecretToken::new(kind, token.expose_secret().to_owned())
        }

        fn write(&self, token: &SecretToken) -> Result<(), SecretError> {
            let copy = SecretToken::new(token.kind(), token.expose_secret().to_owned())?;
            self.0.borrow_mut().insert(token.kind(), copy);
            Ok(())
        }
    }

    #[fixture]
    fn store() -> MemoryStore {
        MemoryStore::default()
    }

    #[rstest]
    #[case::jira("jira", TokenKind::Jira)]
    #[case::github("github", TokenKind::GitHub)]
    #[case::slack("slack", TokenKind::Slack)]
    fn missing_tokens_name_where_to_add_them(
        store: MemoryStore,
        #[case] account: &str,
        #[case] kind: TokenKind,
    ) {
        assert_eq!(assert_ok!(account.parse::<TokenKind>()), kind);
        let error = assert_err!(store.read(kind));
        assert_matches!(error, SecretError::Missing { kind: missing } if missing == kind);
        assert!(error.to_string().contains("Add it in Settings"));
        // Release builds for Windows have no console to prompt in
        assert_eq!(
            error.to_string().contains(&format!("tocca auth {account}")),
            cfg!(unix)
        );
    }

    #[rstest]
    #[case::empty(TokenKind::Jira, "")]
    #[case::contains_space(TokenKind::GitHub, "example token")]
    #[case::contains_newline(TokenKind::Jira, "example\ntoken")]
    #[case::slack_bot_token(TokenKind::Slack, "xoxb-fake")]
    #[case::slack_missing_suffix(TokenKind::Slack, "xoxp-")]
    fn rejects_invalid_tokens(#[case] kind: TokenKind, #[case] value: &str) {
        let error = assert_err!(SecretToken::new(kind, value.to_owned()));
        assert_matches!(error, SecretError::InvalidToken { kind: invalid, .. } if invalid == kind);
    }

    #[cfg(any(target_os = "macos", target_os = "linux", windows))]
    #[rstest]
    #[case::unset(None, true, Ok("tocca"))]
    #[case::override_in_debug(Some("tocca-dev"), true, Ok("tocca-dev"))]
    #[case::ignored_in_release(Some("tocca-dev"), false, Ok("tocca"))]
    #[case::invalid_in_release(Some("dev/settings"), false, Ok("tocca"))]
    #[case::invalid_in_debug(Some("dev/settings"), true, Err(()))]
    #[case::empty_in_debug(Some(""), true, Err(()))]
    fn a_service_override_applies_only_to_debug_builds(
        #[case] requested: Option<&str>,
        #[case] debug: bool,
        #[case] expected: Result<&str, ()>,
    ) {
        let chosen = service_name(requested.map(OsString::from), debug);

        match expected {
            Ok(name) => assert_eq!(assert_ok!(chosen), name),
            Err(()) => assert_matches!(chosen, Err(SecretError::InvalidService)),
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_non_utf8_override_cannot_select_the_real_credentials_in_debug() {
        let invalid = OsString::from_vec(vec![0xff]);
        assert_matches!(
            service_name(Some(invalid), true),
            Err(SecretError::InvalidService)
        );
    }

    #[test]
    fn formatting_redacts_the_token() {
        let token = assert_ok!(SecretToken::new(
            TokenKind::GitHub,
            "test-fixture".to_owned()
        ));
        assert_eq!(format!("{token}"), "[REDACTED]");
        assert_eq!(format!("{token:?}"), "[REDACTED]");
        assert_eq!(format!("{token:#?}"), "[REDACTED]");
    }

    #[cfg(unix)]
    #[rstest]
    fn auth_reads_and_replaces_only_the_named_token(store: MemoryStore) {
        let input = |line: &'static str| {
            ConfigBuilder::new()
                .input_data(line.as_bytes())
                .output_discard()
                .build()
        };
        assert_ok!(read_and_store(
            &store,
            TokenKind::Jira,
            input("jira-fixture\n")
        ));
        assert_ok!(read_and_store(
            &store,
            TokenKind::GitHub,
            input("github-fixture\n")
        ));
        assert_ok!(read_and_store(
            &store,
            TokenKind::Slack,
            input("xoxp-old\n")
        ));
        assert_ok!(read_and_store(
            &store,
            TokenKind::Slack,
            input("xoxp-new\n")
        ));
        let error = assert_err!(read_and_store(
            &store,
            TokenKind::Slack,
            input("xoxb-bot\n")
        ));
        assert_matches!(
            error,
            SecretError::InvalidToken {
                kind: TokenKind::Slack,
                ..
            }
        );
        assert_eq!(
            assert_ok!(store.read(TokenKind::Jira)).expose_secret(),
            "jira-fixture"
        );
        assert_eq!(
            assert_ok!(store.read(TokenKind::GitHub)).expose_secret(),
            "github-fixture"
        );
        assert_eq!(
            assert_ok!(store.read(TokenKind::Slack)).expose_secret(),
            "xoxp-new"
        );
    }
}
