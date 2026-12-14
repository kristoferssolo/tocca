//! Tokens in the login Keychain, read and written through `/usr/bin/security`.
//!
//! A Keychain item trusts the program that created it. Items created by a
//! tocca build would trust only that build's code signature, and every rebuild
//! is unsigned and different, so macOS would ask for the login password once
//! per token after each rebuild. Going through Apple's `security` tool makes
//! it the creator and the reader, so the item's access list stays valid across
//! rebuilds and reads never prompt.
//!
//! The tradeoff: any program running as the user can read the tokens without
//! a prompt by running `security find-generic-password -s tocca -w`.

use crate::config::secrets::{SecretError, SecretStore, SecretToken, TokenKind};
use std::{
    env,
    io::Write,
    path::PathBuf,
    process::{Command, Output, Stdio},
};

const SERVICE: &str = "tocca";
/// Names another Keychain service in a debug build, so development never
/// touches the real tokens
const SERVICE_VAR: &str = "TOCCA_KEYCHAIN_SERVICE";
const SECURITY: &str = "/usr/bin/security";
/// `security` exits with this when no matching item exists.
const ITEM_NOT_FOUND: i32 = 44;

/// Generic passwords in the user's macOS login Keychain
pub struct LoginKeychain {
    program: PathBuf,
    keychain: PathBuf,
    service: String,
}

impl LoginKeychain {
    /// Names the login Keychain explicitly so the user's configured default
    /// Keychain cannot redirect tocca credentials to another store
    ///
    /// # Errors
    /// Returns a credential error if the home directory is unavailable.
    pub fn open() -> Result<Self, SecretError> {
        let home = env::home_dir().ok_or(SecretError::NoHomeDirectory)?;
        let service = service(env::var(SERVICE_VAR).ok(), cfg!(debug_assertions))?;
        Ok(Self {
            program: PathBuf::from(SECURITY),
            keychain: home.join("Library/Keychains/login.keychain-db"),
            service,
        })
    }

    fn find(&self, kind: TokenKind) -> Result<Output, SecretError> {
        Command::new(&self.program)
            .args([
                "find-generic-password",
                "-s",
                &self.service,
                "-a",
                kind.account(),
                "-w",
            ])
            .arg(&self.keychain)
            .stdin(Stdio::null())
            .output()
            .map_err(|source| SecretError::KeychainTool { kind, source })
    }
}

impl SecretStore for LoginKeychain {
    fn read(&self, kind: TokenKind) -> Result<SecretToken, SecretError> {
        let output = self.find(kind)?;
        if output.status.code() == Some(ITEM_NOT_FOUND) {
            return Err(SecretError::Missing { kind });
        }
        if !output.status.success() {
            return Err(keychain_error("read", kind, &output));
        }
        let value = String::from_utf8(output.stdout).map_err(|_| SecretError::InvalidToken {
            kind,
            reason: "expected UTF-8 text in the login Keychain",
        })?;
        SecretToken::new(kind, value.trim_end_matches('\n').to_owned())
    }

    /// Sends the command on stdin to `security -i`, so the token never
    /// appears in a process's arguments, then reads it back to confirm,
    /// because `security -i` exits 0 even when a command fails.
    fn write(&self, token: &SecretToken) -> Result<(), SecretError> {
        let kind = token.kind();
        let value = token.expose_secret();
        if value.contains(['"', '\\']) {
            return Err(SecretError::InvalidToken {
                kind,
                reason: "expected no quotes or backslashes",
            });
        }
        let command = format!(
            "add-generic-password -U -s {} -a {} -w \"{value}\" \"{}\"\n",
            self.service,
            kind.account(),
            self.keychain.display(),
        );
        let mut child = Command::new(&self.program)
            .arg("-i")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|source| SecretError::KeychainTool { kind, source })?;
        let written = child
            .stdin
            .take()
            .map(|mut stdin| stdin.write_all(command.as_bytes()));
        let output = child
            .wait_with_output()
            .map_err(|source| SecretError::KeychainTool { kind, source })?;
        if let Some(Err(source)) = written {
            return Err(SecretError::KeychainTool { kind, source });
        }
        if !output.status.success() {
            return Err(keychain_error("store", kind, &output));
        }
        let stored = self.read(kind)?;
        if stored.expose_secret() != value {
            return Err(keychain_error("store", kind, &output));
        }
        Ok(())
    }
}

/// A service name that needs no quoting in a `security -i` command
/// The Keychain service: the `requested` override in a `debug` build,
/// otherwise the real one
///
/// An override that is not a service name is refused rather than ignored, so
/// a typo cannot point development at the real tokens.
fn service(requested: Option<String>, debug: bool) -> Result<String, SecretError> {
    match requested {
        Some(requested) if debug && is_service_name(&requested) => Ok(requested),
        Some(_) if debug => Err(SecretError::InvalidService),
        _ => Ok(SERVICE.to_owned()),
    }
}

fn is_service_name(service: &str) -> bool {
    !service.is_empty()
        && service
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

fn keychain_error(operation: &'static str, kind: TokenKind, output: &Output) -> SecretError {
    SecretError::Keychain {
        operation,
        kind,
        detail: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use claims::{assert_err, assert_ok};
    use rstest::{fixture, rstest};
    use std::{assert_matches, fs, os::unix::fs::PermissionsExt, path::Path};
    use tempfile::TempDir;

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
        let chosen = service(requested.map(str::to_owned), debug);

        match expected {
            Ok(name) => assert_eq!(assert_ok!(chosen), name),
            Err(()) => assert_matches!(chosen, Err(SecretError::InvalidService)),
        }
    }

    /// A stand-in for `security` that keeps one item per account as a file,
    /// and logs its arguments and stdin so tests can see what it was given.
    const FAKE_SECURITY: &str = r#"#!/bin/sh
dir="$(dirname "$0")"
printf '%s\n' "$*" >> "$dir/args.log"
case "$1" in
find-generic-password)
    file="$dir/item-$5"
    [ -f "$file" ] || exit 44
    cat "$file"
    ;;
-i)
    line="$(cat)"
    printf '%s\n' "$line" >> "$dir/stdin.log"
    account="$(printf '%s' "$line" | sed -n 's/.* -a \([a-z]*\) .*/\1/p')"
    value="$(printf '%s' "$line" | sed -n 's/.* -w "\([^"]*\)".*/\1/p')"
    printf '%s\n' "$value" > "$dir/item-$account"
    ;;
*)
    exit 2
    ;;
esac
"#;

    #[fixture]
    fn dir() -> TempDir {
        let dir = TempDir::new().unwrap();
        let program = dir.path().join("security");
        fs::write(&program, FAKE_SECURITY).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        dir
    }

    fn keychain(dir: &Path) -> LoginKeychain {
        LoginKeychain {
            program: dir.join("security"),
            keychain: dir.join("login.keychain-db"),
            service: SERVICE.to_owned(),
        }
    }

    fn token(kind: TokenKind, value: &str) -> SecretToken {
        SecretToken::new(kind, value.to_owned()).unwrap()
    }

    #[rstest]
    fn a_missing_item_is_a_missing_token(dir: TempDir) {
        let error = assert_err!(keychain(dir.path()).read(TokenKind::Jira));
        assert_matches!(
            error,
            SecretError::Missing {
                kind: TokenKind::Jira
            }
        );
    }

    #[rstest]
    #[case::jira(TokenKind::Jira, "ATATT3xFf-fixture_token=")]
    #[case::github(TokenKind::GitHub, "gho_fixture")]
    #[case::slack(TokenKind::Slack, "xoxp-1-2-3-fixture")]
    fn a_written_token_reads_back(dir: TempDir, #[case] kind: TokenKind, #[case] value: &str) {
        let store = keychain(dir.path());
        assert_ok!(store.write(&token(kind, value)));

        assert_eq!(assert_ok!(store.read(kind)).expose_secret(), value);
    }

    #[rstest]
    fn the_token_goes_through_stdin_not_arguments(dir: TempDir) {
        assert_ok!(keychain(dir.path()).write(&token(TokenKind::GitHub, "gho_secret")));

        let args = fs::read_to_string(dir.path().join("args.log")).unwrap();
        let stdin = fs::read_to_string(dir.path().join("stdin.log")).unwrap();
        assert!(!args.contains("gho_secret"), "{args}");
        assert!(stdin.contains("-w \"gho_secret\""), "{stdin}");
    }

    #[rstest]
    #[case::quote("abc\"def")]
    #[case::backslash("abc\\def")]
    fn tokens_that_cannot_be_quoted_are_rejected(dir: TempDir, #[case] value: &str) {
        let error = assert_err!(keychain(dir.path()).write(&token(TokenKind::Jira, value)));
        assert_matches!(error, SecretError::InvalidToken { .. });
    }

    #[rstest]
    fn a_tool_failure_is_a_keychain_error(dir: TempDir) {
        let store = LoginKeychain {
            program: dir.path().join("missing-security"),
            keychain: dir.path().join("login.keychain-db"),
            service: SERVICE.to_owned(),
        };
        let error = assert_err!(store.read(TokenKind::Slack));
        assert_matches!(error, SecretError::KeychainTool { .. });
    }
}
