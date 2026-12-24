use crate::settings::Provider;
use serde::Deserialize;
use std::{
    env,
    ffi::OsStr,
    io,
    path::{Path, PathBuf},
    process::{ExitStatus, Stdio},
    string::FromUtf8Error,
    time::Duration,
};
use thiserror::Error;
use tokio::{io::AsyncWriteExt, process::Command, time::timeout};

/// Runs without tools, so text from other people in the prompt cannot act
const CLAUDE_ARGS: &[&str] = &[
    "--print",
    "--output-format",
    "text",
    "--restricted",
    "--safe-mode",
    "--strict-mcp-config",
    "--tools",
    "",
    "--no-session-persistence",
];

/// Codex cannot drop every tool, so this turns off commands, connected apps,
/// web access, and agents, and denies access to every file
///
/// `apply_patch` always stays. A read-only sandbox is not enough for it, as its
/// errors tell whether a guessed line is in a file. Codex refuses to start when
/// it does not know one of these settings. `--json` keeps the prompt out of its
/// errors.
const CODEX_ARGS: &[&str] = &[
    "exec",
    "--json",
    "--ephemeral",
    "--ignore-user-config",
    "--ignore-rules",
    "--skip-git-repo-check",
    "--disable=shell_tool",
    "--disable=apps",
    "--disable=plugins",
    "--disable=hooks",
    "--disable=view_image",
    "--disable=image_generation",
    "--disable=goals",
    "--config=web_search=\"disabled\"",
    "--config=default_permissions=\"standup\"",
    "--config=permissions.standup.filesystem={\":root\"=\"deny\"}",
    "--config=approval_policy=\"never\"",
    "--config=agents.enabled=false",
    "--config=project_doc_max_bytes=0",
];

/// Process creation flag from the Windows API
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Settings for one non-interactive draft request
#[derive(Debug, Clone)]
pub struct Cli {
    pub provider: Provider,
    pub executable: PathBuf,
    /// `None` leaves the choice to the CLI
    pub model: Option<String>,
    pub timeout: Duration,
}

impl Cli {
    /// Send a prompt on stdin and return the reply's unmodified text.
    ///
    /// The caller needs a Tokio runtime with I/O and time enabled. Dropping
    /// the request or reaching the timeout terminates the child process.
    ///
    /// # Errors
    ///
    /// Returns an error if the CLI cannot be started, the request fails or
    /// times out, or the CLI yields no readable text.
    pub async fn run(&self, prompt: &str) -> Result<String, RunError> {
        let mut child = self
            .command(env::var_os("PATH").as_deref(), env::home_dir().as_deref())
            .args(match self.provider {
                Provider::Claude => CLAUDE_ARGS,
                Provider::Codex => CODEX_ARGS,
            })
            .args(self.model.iter().map(|model| format!("--model={model}")))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| {
                if error.kind() == io::ErrorKind::NotFound {
                    RunError::NotFound(self.executable.clone())
                } else {
                    RunError::Io(error)
                }
            })?;
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("CLI stdin was not piped"))?;

        // Drain output while feeding stdin so a full pipe cannot stall the child.
        // Read the exit status even if the child closes stdin early.
        let (written, output) = timeout(self.timeout, async move {
            tokio::join!(
                async move { stdin.write_all(prompt.as_bytes()).await },
                child.wait_with_output(),
            )
        })
        .await
        .map_err(|_| RunError::TimedOut(self.timeout))?;
        let output = output?;
        if !output.status.success() {
            let reported = match self.provider {
                Provider::Claude => None,
                Provider::Codex => codex_error(&output.stdout),
            };
            return Err(RunError::Failed {
                status: output.status,
                message: reported
                    .unwrap_or_else(|| String::from_utf8_lossy(&output.stderr).into_owned()),
            });
        }
        written?;
        let text = match self.provider {
            Provider::Claude => String::from_utf8(output.stdout)?,
            Provider::Codex => codex_reply(&output.stdout).unwrap_or_default(),
        };
        if text.trim().is_empty() {
            return Err(RunError::EmptyOutput);
        }
        Ok(text)
    }

    /// Command for the CLI that also searches the usual install directories
    ///
    /// Apps opened from Finder or a desktop launcher inherit a minimal `PATH`
    /// without them. Passing them to the child also lets an npm install of
    /// the CLI find `node`.
    fn command(&self, path: Option<&OsStr>, home: Option<&Path>) -> Command {
        let mut command = Command::new(&self.executable);
        // The app has no console, so Windows would open one for the CLI
        #[cfg(windows)]
        command.creation_flags(CREATE_NO_WINDOW);
        // An unset `PATH` would otherwise lose the system's default directories
        let inherited = env::split_paths(path.unwrap_or_else(|| OsStr::new("/usr/bin:/bin")));
        let installs = home
            .map(|home| home.join(".local/bin"))
            .into_iter()
            .chain(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
        // Joining fails only if the home directory contains a separator
        if let Ok(path) = env::join_paths(inherited.chain(installs)) {
            command.env("PATH", path);
        }
        command
    }
}

/// A line of `codex exec --json` output
#[derive(Deserialize)]
#[serde(tag = "type")]
enum CodexEvent {
    #[serde(rename = "item.completed")]
    Item { item: CodexItem },
    #[serde(rename = "turn.failed")]
    Failed { error: CodexFailure },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum CodexItem {
    AgentMessage {
        text: String,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct CodexFailure {
    message: String,
}

fn codex_events(stdout: &[u8]) -> impl DoubleEndedIterator<Item = CodexEvent> {
    stdout
        .split(|byte| *byte == b'\n')
        .filter_map(|line| serde_json::from_slice(line).ok())
}

/// The last message, as earlier ones only report progress
fn codex_reply(stdout: &[u8]) -> Option<String> {
    codex_events(stdout).rev().find_map(|event| match event {
        CodexEvent::Item {
            item: CodexItem::AgentMessage { text },
        } => Some(text),
        _ => None,
    })
}

/// Why the turn failed; problems before it starts go to stderr instead
fn codex_error(stdout: &[u8]) -> Option<String> {
    codex_events(stdout).rev().find_map(|event| match event {
        CodexEvent::Failed { error } => Some(error.message),
        _ => None,
    })
}

/// Failure to get a readable reply from the CLI
#[derive(Debug, Error)]
pub enum RunError {
    #[error("CLI `{0}` not found. Set its full path in Settings")]
    NotFound(PathBuf),
    #[error("could not communicate with the CLI")]
    Io(#[from] io::Error),
    #[error("CLI exited with {status}: {message}")]
    Failed { status: ExitStatus, message: String },
    #[error("CLI timed out after {0:?}")]
    TimedOut(Duration),
    #[error("CLI returned invalid UTF-8")]
    InvalidOutput(#[from] FromUtf8Error),
    #[error("CLI returned empty output")]
    EmptyOutput,
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use claims::{assert_err, assert_ok, assert_ok_eq};
    use rstest::{fixture, rstest};
    use std::{assert_matches, fs, os::unix::fs::PermissionsExt};
    use tempfile::{TempDir, tempdir_in};

    #[fixture]
    fn temp() -> TempDir {
        assert_ok!(tempdir_in(env!("CARGO_MANIFEST_DIR")))
    }

    fn stub(directory: &Path, script: &str) -> Cli {
        let executable = directory.join("cli-test");
        assert_ok!(fs::write(&executable, format!("#!/bin/sh\n{script}\n")));
        assert_ok!(fs::set_permissions(
            &executable,
            fs::Permissions::from_mode(0o700),
        ));
        Cli {
            provider: Provider::Claude,
            executable,
            model: Some("test-model".to_owned()),
            timeout: Duration::from_secs(5),
        }
    }

    #[rstest]
    #[tokio::test]
    async fn uses_stdin_and_the_configured_cli(temp: TempDir) {
        let cli = stub(
            temp.path(),
            r#"printf '%s\n' "$@" > "$0.args"
cat > "$0.stdin"
printf '1. One.\n2. Two.\n3. Three.\n'"#,
        );
        let prompt = "Write the update.\nThe \"quoted\" source is on stdin.\n";

        assert_ok_eq!(
            cli.run(prompt).await,
            "1. One.\n2. Two.\n3. Three.\n".to_owned()
        );
        assert_ok_eq!(
            fs::read_to_string(temp.path().join("cli-test.stdin")),
            prompt
        );
        assert_ok_eq!(
            fs::read_to_string(temp.path().join("cli-test.args")),
            include_str!("../../tests/fixtures/standup/claude-args.txt"),
        );
    }

    #[rstest]
    #[tokio::test]
    async fn returns_stderr_even_if_the_cli_does_not_read_stdin(temp: TempDir) {
        let cli = stub(
            temp.path(),
            "printf 'stub could not authenticate\n' >&2\nexit 17",
        );
        let error = assert_err!(cli.run(&"x".repeat(256 * 1024)).await);
        assert_matches!(error, RunError::Failed { status, message } if
            status.code() == Some(17) && message == "stub could not authenticate\n");
    }

    #[rstest]
    #[tokio::test]
    async fn codex_gets_no_tools_and_its_last_message_is_the_reply(temp: TempDir) {
        let cli = Cli {
            provider: Provider::Codex,
            model: None,
            ..stub(
                temp.path(),
                r#"printf '%s\n' "$@" > "$0.args"
cat > "$0.stdin"
cat <<'EVENTS'
{"type":"thread.started","thread_id":"1"}
{"type":"item.completed","item":{"id":"0","type":"agent_message","text":"Reading the facts."}}
{"type":"item.completed","item":{"id":"1","type":"reasoning","text":"Thinking"}}
{"type":"item.completed","item":{"id":"2","type":"agent_message","text":"1. One.\n2. Two."}}
{"type":"turn.completed","usage":{"input_tokens":1}}
EVENTS"#,
            )
        };

        assert_ok_eq!(cli.run("facts").await, "1. One.\n2. Two.".to_owned());
        assert_ok_eq!(
            fs::read_to_string(temp.path().join("cli-test.stdin")),
            "facts"
        );
        assert_ok_eq!(
            fs::read_to_string(temp.path().join("cli-test.args")),
            include_str!("../../tests/fixtures/standup/codex-args.txt"),
        );
    }

    #[rstest]
    #[case::during_the_turn(
        r#"printf '{"type":"turn.failed","error":{"message":"No such model"}}\n'; exit 1"#,
        "No such model"
    )]
    #[case::before_the_turn("printf 'Not logged in' >&2; exit 1", "Not logged in")]
    #[tokio::test]
    async fn codex_failures_say_why(temp: TempDir, #[case] script: &str, #[case] expected: &str) {
        let cli = Cli {
            provider: Provider::Codex,
            ..stub(temp.path(), script)
        };
        assert_matches!(
            assert_err!(cli.run("prompt").await),
            RunError::Failed { message, .. } if message == expected
        );
    }

    #[rstest]
    #[tokio::test]
    async fn times_out_while_the_child_is_not_reading_stdin(temp: TempDir) {
        let mut cli = stub(temp.path(), "exec /bin/sleep 30");
        cli.timeout = Duration::from_millis(200);
        let error = assert_err!(cli.run(&"x".repeat(256 * 1024)).await);
        assert_matches!(error, RunError::TimedOut(timeout) if timeout == cli.timeout);
    }

    #[rstest]
    #[tokio::test]
    async fn rejects_empty_output(temp: TempDir) {
        let cli = stub(temp.path(), "cat >/dev/null\nprintf '  \n'");
        assert_matches!(assert_err!(cli.run("prompt").await), RunError::EmptyOutput);
    }

    #[rstest]
    #[case::finder_path(Some("/usr/bin:/bin"))]
    #[case::unset_path(None)]
    #[tokio::test]
    async fn finds_a_bare_command_and_system_tools(temp: TempDir, #[case] path: Option<&str>) {
        let bin = temp.path().join(".local/bin");
        assert_ok!(fs::create_dir_all(&bin));
        let cli = Cli {
            executable: PathBuf::from("cli-test"),
            ..stub(&bin, "echo found | cat")
        };
        let output = assert_ok!(
            cli.command(path.map(OsStr::new), Some(temp.path()))
                .output()
                .await
        );
        assert_eq!(output.stdout, b"found\n");
    }

    #[rstest]
    #[tokio::test]
    async fn reports_a_missing_executable(temp: TempDir) {
        let cli = Cli {
            executable: temp.path().join("missing"),
            ..stub(temp.path(), "")
        };
        assert_matches!(
            assert_err!(cli.run("prompt").await),
            RunError::NotFound(path) if path == cli.executable
        );
    }
}
