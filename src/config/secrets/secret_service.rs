//! Tokens in the desktop Secret Service (GNOME Keyring, `KWallet`,
//! `KeePassXC`), read and written through libsecret's `secret-tool`.
//!
//! Running the tool keeps tocca free of a D-Bus client dependency. A token
//! goes to `secret-tool store` on stdin and comes back on the stdout of
//! `secret-tool lookup`, never in arguments, the environment, or logs. Items
//! match on fixed `application`, `service`, and `account` attributes, so a
//! store replaces only the item for that one token.
//!
//! The service may show an unlock prompt and wait for the user, or never
//! answer, so every call gives up after [`TIMEOUT`]. A store whose service is
//! missing, locked, or silent answers its later calls with that problem
//! instead of asking again.

#[cfg(target_os = "linux")]
use crate::config::secrets::{SERVICE_VAR, service_name};
use crate::config::secrets::{
    SecretError, SecretStore, SecretToken, ServiceProblem, TokenKind,
    tool::{self, Finished, ToolError},
};
#[cfg(target_os = "linux")]
use std::env;
use std::{cell::Cell, mem, path::PathBuf, process::Command, time::Duration};
use zeroize::Zeroizing;

#[cfg(target_os = "linux")]
const PROGRAM: &str = "secret-tool";
/// How long one `secret-tool` run may take, including an unlock prompt
#[cfg(target_os = "linux")]
const TIMEOUT: Duration = Duration::from_secs(30);
/// Marks tocca's items alongside the service and account attributes
const APPLICATION: &str = "tocca";

/// Generic secrets in the default collection of the desktop Secret Service
pub struct SecretService {
    program: PathBuf,
    service: String,
    timeout: Duration,
    /// A problem with the service itself, which later calls repeat rather
    /// than asking the service, and maybe the user, again
    failed: Cell<Option<ServiceProblem>>,
}

impl SecretService {
    /// Uses `secret-tool` from `PATH`. Nothing runs until the first read or
    /// write, so opening never waits on the service.
    ///
    /// # Errors
    /// Returns a credential error for a malformed service override.
    #[cfg(target_os = "linux")]
    pub fn open() -> Result<Self, SecretError> {
        let service = service_name(env::var_os(SERVICE_VAR), cfg!(debug_assertions))?;
        Ok(Self::new(PathBuf::from(PROGRAM), service, TIMEOUT))
    }

    const fn new(program: PathBuf, service: String, timeout: Duration) -> Self {
        Self {
            program,
            service,
            timeout,
            failed: Cell::new(None),
        }
    }

    fn attributes(&self, kind: TokenKind) -> [&str; 6] {
        [
            "application",
            APPLICATION,
            "service",
            &self.service,
            "account",
            kind.account(),
        ]
    }

    /// Runs `secret-tool` with `args`, writing `input` to its stdin, unless
    /// the service already failed
    fn run(
        &self,
        operation: &'static str,
        kind: TokenKind,
        args: &[&str],
        input: Option<Zeroizing<Vec<u8>>>,
    ) -> Result<Finished, SecretError> {
        if let Some(problem) = self.failed.get() {
            return Err(SecretError::SecretService {
                operation,
                kind,
                problem,
            });
        }
        let mut command = Command::new(&self.program);
        // Untranslated messages, so failures can be told apart
        command.args(args).env("LC_ALL", "C");
        tool::run(&mut command, input, self.timeout).map_err(|error| match error {
            ToolError::Io(source) => SecretError::SecretTool { kind, source },
            ToolError::TimedOut => self.fail(operation, kind, ServiceProblem::TimedOut),
        })
    }

    /// Classify errors without forwarding the tool's output to the UI
    fn failure(&self, operation: &'static str, kind: TokenKind, run: &Finished) -> SecretError {
        let lower = String::from_utf8_lossy(&run.stderr).to_ascii_lowercase();
        // A whole word, since "blocked" and "unlocked" mean something else
        if lower
            .split(|letter: char| !letter.is_ascii_alphanumeric())
            .any(|word| word == "locked")
        {
            return self.fail(operation, kind, ServiceProblem::Locked);
        }
        if [
            "org.freedesktop.secrets",
            "dbus",
            "d-bus",
            "could not connect",
        ]
        .iter()
        .any(|marker| lower.contains(marker))
        {
            return self.fail(operation, kind, ServiceProblem::Unavailable);
        }
        SecretError::SecretService {
            operation,
            kind,
            problem: ServiceProblem::Failed,
        }
    }

    /// An unanswered unlock prompt can give the same silent exit 1 as a
    /// missing item. Search without --unlock to see if the item still exists.
    /// Neither output stream is safe to show, even for a successful search.
    fn missing_or_locked(&self, kind: TokenKind) -> SecretError {
        let [k1, v1, k2, v2, k3, v3] = self.attributes(kind);
        let args = ["search", k1, v1, k2, v2, k3, v3];
        match self.run("read", kind, &args, None) {
            Err(error) => error,
            Ok(run) if !run.status.success() => self.failure("read", kind, &run),
            Ok(run) if run.stdout.is_empty() && run.stderr.is_empty() => {
                SecretError::Missing { kind }
            }
            Ok(_) => self.fail("read", kind, ServiceProblem::Locked),
        }
    }

    fn fail(
        &self,
        operation: &'static str,
        kind: TokenKind,
        problem: ServiceProblem,
    ) -> SecretError {
        self.failed.set(Some(problem));
        SecretError::SecretService {
            operation,
            kind,
            problem,
        }
    }
}

impl SecretStore for SecretService {
    fn read(&self, kind: TokenKind) -> Result<SecretToken, SecretError> {
        let [k1, v1, k2, v2, k3, v3] = self.attributes(kind);
        let args = ["lookup", k1, v1, k2, v2, k3, v3];
        let mut run = self.run("read", kind, &args, None)?;
        if !run.status.success() {
            if run.status.code() == Some(1) && run.stdout.is_empty() && run.stderr.is_empty() {
                return Err(self.missing_or_locked(kind));
            }
            return Err(self.failure("read", kind, &run));
        }
        // The tool adds no newline when stdout is a pipe, so the bytes are
        // the token exactly; anything else fails validation.
        let value = String::from_utf8(mem::take(&mut *run.stdout)).map_err(|error| {
            drop(Zeroizing::new(error.into_bytes()));
            SecretError::InvalidToken {
                kind,
                reason: "expected UTF-8 text in the Secret Service",
            }
        })?;
        SecretToken::new(kind, value)
    }

    /// Replaces the item through `secret-tool store`, which reads the token
    /// from stdin until EOF, then reads it back to confirm
    fn write(&self, token: &SecretToken) -> Result<(), SecretError> {
        let kind = token.kind();
        let label = format!("--label={} {} token", self.service, kind.account());
        let [k1, v1, k2, v2, k3, v3] = self.attributes(kind);
        let args = ["store", label.as_str(), k1, v1, k2, v2, k3, v3];
        let input = Zeroizing::new(token.expose_secret().as_bytes().to_vec());
        let run = self.run("store", kind, &args, Some(input))?;
        if !run.status.success() {
            return Err(self.failure("store", kind, &run));
        }
        let unconfirmed = || SecretError::SecretService {
            operation: "store",
            kind,
            problem: ServiceProblem::Unconfirmed,
        };
        match self.read(kind) {
            Ok(stored) if stored.expose_secret() == token.expose_secret() => Ok(()),
            Ok(_) | Err(SecretError::Missing { .. }) => Err(unconfirmed()),
            Err(error) => Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use claims::{assert_err, assert_ok};
    use rstest::{fixture, rstest};
    use std::{assert_matches, fs, io, os::unix::fs::PermissionsExt, path::Path, time::Instant};
    use tempfile::TempDir;

    /// A stand-in for `secret-tool` that keeps one item per account as a
    /// file of the exact bytes it was given, and logs its arguments and
    /// locale
    const FAKE: &str = r#"#!/bin/sh
dir="$(dirname "$0")"
printf '%s\n' "$*" >> "$dir/args.log"
printf '%s\n' "${LC_ALL-unset}" >> "$dir/locale.log"
action="$1"
shift
account=""
while [ "$#" -gt 0 ]; do
    [ "$1" = account ] && account="$2"
    shift
done
case "$action" in
lookup)
    [ -f "$dir/item-$account" ] || exit 1
    cat "$dir/item-$account"
    ;;
search)
    if [ -f "$dir/locked-$account" ]; then
        printf '[/1]\nlabel = tocca %s token\n' "$account"
    fi
    ;;
store)
    cat > "$dir/item-$account"
    ;;
*)
    exit 2
    ;;
esac
"#;

    #[fixture]
    fn dir() -> TempDir {
        assert_ok!(TempDir::new())
    }

    fn install(dir: &Path, script: &str) -> SecretService {
        let program = dir.join("secret-tool");
        assert_ok!(fs::write(&program, script));
        assert_ok!(fs::set_permissions(
            &program,
            fs::Permissions::from_mode(0o755)
        ));
        SecretService::new(program, "tocca".to_owned(), Duration::from_secs(5))
    }

    fn failing(stderr: &str) -> String {
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$(dirname \"$0\")/args.log\"\nprintf '%s\\n' '{stderr}' >&2\nexit 1\n"
        )
    }

    fn token(kind: TokenKind, value: &str) -> SecretToken {
        assert_ok!(SecretToken::new(kind, value.to_owned()))
    }

    fn log(dir: &Path, name: &str) -> String {
        assert_ok!(fs::read_to_string(dir.join(name)))
    }

    #[rstest]
    fn a_written_token_reads_back_byte_for_byte(dir: TempDir) {
        let store = install(dir.path(), FAKE);
        let value = "xoxp-1-2-3-fixture";
        assert_ok!(store.write(&token(TokenKind::Slack, value)));

        let item = assert_ok!(fs::read(dir.path().join("item-slack")));
        assert_eq!(item, value.as_bytes());
        assert_eq!(
            assert_ok!(store.read(TokenKind::Slack)).expose_secret(),
            value
        );
    }

    #[rstest]
    fn the_token_goes_through_stdin_with_matching_attributes(dir: TempDir) {
        assert_ok!(install(dir.path(), FAKE).write(&token(TokenKind::GitHub, "gho_secret")));

        assert_eq!(
            log(dir.path(), "args.log"),
            "store --label=tocca github token application tocca service tocca account github\n\
             lookup application tocca service tocca account github\n"
        );
        assert_eq!(log(dir.path(), "locale.log"), "C\nC\n");
    }

    #[rstest]
    fn writing_one_token_keeps_the_others(dir: TempDir) {
        let store = install(dir.path(), FAKE);
        assert_ok!(store.write(&token(TokenKind::Jira, "jira-old")));
        assert_ok!(store.write(&token(TokenKind::GitHub, "gho_kept")));
        assert_ok!(store.write(&token(TokenKind::Jira, "jira-new")));

        assert_eq!(
            assert_ok!(store.read(TokenKind::Jira)).expose_secret(),
            "jira-new"
        );
        assert_eq!(
            assert_ok!(store.read(TokenKind::GitHub)).expose_secret(),
            "gho_kept"
        );
        assert_matches!(
            store.read(TokenKind::Slack),
            Err(SecretError::Missing { .. })
        );
    }

    #[rstest]
    fn a_dismissed_unlock_prompt_does_not_make_a_stored_token_look_missing(dir: TempDir) {
        let store = install(dir.path(), FAKE);
        assert_ok!(fs::write(dir.path().join("locked-jira"), ""));
        assert_matches!(
            store.read(TokenKind::Jira),
            Err(SecretError::SecretService {
                problem: ServiceProblem::Locked,
                ..
            })
        );
        assert_eq!(
            log(dir.path(), "args.log"),
            "lookup application tocca service tocca account jira\nsearch application tocca service tocca account jira\n"
        );
    }

    #[rstest]
    #[case::trailing_newline(b"gho_fixture\n".as_slice())]
    #[case::empty(b"".as_slice())]
    #[case::not_utf8(b"gho_\xff".as_slice())]
    fn malformed_output_is_an_invalid_token(dir: TempDir, #[case] item: &[u8]) {
        let store = install(dir.path(), FAKE);
        assert_ok!(fs::write(dir.path().join("item-github"), item));

        let error = assert_err!(store.read(TokenKind::GitHub));
        assert_matches!(
            error,
            SecretError::InvalidToken {
                kind: TokenKind::GitHub,
                ..
            }
        );
    }

    #[rstest]
    #[case::locked(
        "secret-tool: Cannot get secret of a locked object",
        Some(ServiceProblem::Locked)
    )]
    #[case::no_provider(
        "secret-tool: The name org.freedesktop.secrets was not provided by any .service files",
        Some(ServiceProblem::Unavailable)
    )]
    #[case::no_session_bus(
        "secret-tool: Cannot autolaunch D-Bus without X11 $DISPLAY",
        Some(ServiceProblem::Unavailable)
    )]
    #[case::blocked("secret-tool: The operation was blocked", None)]
    #[case::other("secret-tool: Something unexpected", None)]
    fn failures_say_whether_the_service_is_usable(
        dir: TempDir,
        #[case] stderr: &str,
        #[case] expected: Option<ServiceProblem>,
    ) {
        let store = install(dir.path(), &failing(stderr));

        let first = assert_err!(store.read(TokenKind::Jira));
        let second = assert_err!(store.read(TokenKind::Slack));

        let runs = log(dir.path(), "args.log").lines().count();
        if let Some(expected) = expected {
            assert_matches!(first, SecretError::SecretService { problem, .. } if problem == expected);
            assert_matches!(second, SecretError::SecretService { kind: TokenKind::Slack, problem, .. } if problem == expected);
            assert_eq!(runs, 1, "a broken service is asked only once");
        } else {
            assert_matches!(
                first,
                SecretError::SecretService {
                    problem: ServiceProblem::Failed,
                    ..
                }
            );
            assert_matches!(
                second,
                SecretError::SecretService {
                    problem: ServiceProblem::Failed,
                    ..
                }
            );
            assert_eq!(runs, 2);
        }
    }

    #[rstest]
    fn a_failed_store_never_echoes_the_token(dir: TempDir) {
        let store = install(dir.path(), "#!/bin/sh\ncat >&2\nexit 1\n");
        let error = assert_err!(store.write(&token(TokenKind::Jira, "jira-secret")));

        assert_matches!(
            error,
            SecretError::SecretService {
                problem: ServiceProblem::Failed,
                ..
            }
        );
        let shown = format!("{error} {error:?}");
        assert!(!shown.contains("jira-secret"), "{shown}");
    }

    #[rstest]
    fn a_store_that_does_not_read_back_fails(dir: TempDir) {
        let script = FAKE.replace(
            "cat > \"$dir/item-$account\"",
            "cat > /dev/null; printf other > \"$dir/item-$account\"",
        );
        let error =
            assert_err!(install(dir.path(), &script).write(&token(TokenKind::Jira, "jira-x")));
        assert_matches!(
            error,
            SecretError::SecretService {
                problem: ServiceProblem::Unconfirmed,
                ..
            }
        );
    }

    #[rstest]
    fn a_missing_tool_is_a_tool_error(dir: TempDir) {
        let store = SecretService::new(
            dir.path().join("missing-secret-tool"),
            "tocca".to_owned(),
            Duration::from_secs(5),
        );
        let error = assert_err!(store.read(TokenKind::Slack));
        assert_matches!(error, SecretError::SecretTool { ref source, .. } if source.kind() == io::ErrorKind::NotFound);
    }

    #[rstest]
    fn a_silent_service_times_out_once(dir: TempDir) {
        // The orphaned sleep keeps the output pipes open after the kill
        let mut store = install(dir.path(), "#!/bin/sh\nsleep 3\nexit 1\n");
        store.timeout = Duration::from_millis(200);
        let started = Instant::now();

        let first = assert_err!(store.read(TokenKind::Jira));
        // A second invocation would now fail with a missing tool.
        assert_ok!(fs::remove_file(&store.program));
        let second = assert_err!(store.write(&token(TokenKind::Jira, "jira-x")));

        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
        for error in [first, second] {
            assert_matches!(
                error,
                SecretError::SecretService {
                    problem: ServiceProblem::TimedOut,
                    ..
                }
            );
        }
    }
}
