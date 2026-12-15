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

/// Settings for one non-interactive Claude Code draft request
#[derive(Debug, Clone)]
pub struct Claude {
    pub executable: PathBuf,
    pub model: String,
    pub timeout: Duration,
}

impl Default for Claude {
    fn default() -> Self {
        Self {
            executable: PathBuf::from("claude"),
            model: "sonnet".to_owned(),
            timeout: Duration::from_secs(90),
        }
    }
}

impl Claude {
    /// Send a prompt on stdin and return the CLI's unmodified stdout.
    ///
    /// The caller needs a Tokio runtime with I/O and time enabled. Dropping
    /// the request or reaching the timeout terminates the child process.
    ///
    /// # Errors
    ///
    /// Returns an error if Claude cannot be started, the request fails or
    /// times out, or the CLI yields no readable text.
    pub async fn run(&self, prompt: &str) -> Result<String, RunError> {
        let mut child = self
            .command(env::var_os("PATH").as_deref(), env::home_dir().as_deref())
            .args([
                "--print",
                "--output-format",
                "text",
                "--restricted",
                "--safe-mode",
                "--strict-mcp-config",
                "--tools",
                "",
                "--no-session-persistence",
            ])
            .arg(format!("--model={}", self.model))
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
            .ok_or_else(|| io::Error::other("Claude stdin was not piped"))?;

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
            return Err(RunError::Failed {
                status: output.status,
                stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            });
        }
        written?;
        let text = String::from_utf8(output.stdout)?;
        if text.trim().is_empty() {
            return Err(RunError::EmptyOutput);
        }
        Ok(text)
    }

    /// Command for the CLI that also searches the usual install directories
    ///
    /// Apps opened from Finder or a desktop launcher inherit a minimal `PATH`
    /// without them. Passing them to the child also lets an npm install of
    /// Claude find `node`.
    fn command(&self, path: Option<&OsStr>, home: Option<&Path>) -> Command {
        let mut command = Command::new(&self.executable);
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

/// Failure to get a readable reply from Claude Code
#[derive(Debug, Error)]
pub enum RunError {
    #[error("Claude CLI `{0}` not found. Set its full path in Settings")]
    NotFound(PathBuf),
    #[error("could not communicate with the Claude CLI")]
    Io(#[from] io::Error),
    #[error("Claude CLI exited with {status}: {stderr}")]
    Failed { status: ExitStatus, stderr: String },
    #[error("Claude CLI timed out after {0:?}")]
    TimedOut(Duration),
    #[error("Claude CLI returned invalid UTF-8")]
    InvalidOutput(#[from] FromUtf8Error),
    #[error("Claude CLI returned empty output")]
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

    fn stub(directory: &Path, script: &str) -> Claude {
        let executable = directory.join("claude-test");
        assert_ok!(fs::write(&executable, format!("#!/bin/sh\n{script}\n")));
        assert_ok!(fs::set_permissions(
            &executable,
            fs::Permissions::from_mode(0o700),
        ));
        Claude {
            executable,
            model: "test-model".to_owned(),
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
            fs::read_to_string(temp.path().join("claude-test.stdin")),
            prompt
        );
        assert_ok_eq!(
            fs::read_to_string(temp.path().join("claude-test.args")),
            include_str!("../../tests/fixtures/standup/claude-args.txt"),
        );
    }

    #[rstest]
    #[tokio::test]
    async fn returns_stderr_even_if_claude_does_not_read_stdin(temp: TempDir) {
        let cli = stub(
            temp.path(),
            "printf 'stub could not authenticate\n' >&2\nexit 17",
        );
        let error = assert_err!(cli.run(&"x".repeat(256 * 1024)).await);
        assert_matches!(error, RunError::Failed { status, stderr } if
            status.code() == Some(17) && stderr == "stub could not authenticate\n");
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
    #[case::no_output("cat >/dev/null")]
    #[case::only_whitespace("cat >/dev/null\nprintf '  \n'")]
    #[tokio::test]
    async fn rejects_empty_output(temp: TempDir, #[case] script: &str) {
        let cli = stub(temp.path(), script);
        assert_matches!(assert_err!(cli.run("prompt").await), RunError::EmptyOutput);
    }

    #[rstest]
    #[case::finder_path(Some("/usr/bin:/bin"))]
    #[case::unset_path(None)]
    #[tokio::test]
    async fn finds_a_bare_command_and_system_tools(temp: TempDir, #[case] path: Option<&str>) {
        let bin = temp.path().join(".local/bin");
        assert_ok!(fs::create_dir_all(&bin));
        let cli = Claude {
            executable: PathBuf::from("claude-test"),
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
        let cli = Claude {
            executable: temp.path().join("missing"),
            ..Claude::default()
        };
        assert_matches!(
            assert_err!(cli.run("prompt").await),
            RunError::NotFound(path) if path == cli.executable
        );
    }
}
