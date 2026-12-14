//! A credential tool run that ends by a deadline, for tools that may wait on
//! the user or never answer

use std::{
    io::{self, Read, Write},
    process::{Child, Command, ExitStatus, Stdio},
    sync::mpsc::{self, Receiver, RecvTimeoutError},
    thread,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

/// How often a running tool is checked for having exited
const POLL: Duration = Duration::from_millis(20);

/// A tool that exited, with everything it printed
pub struct Finished {
    pub status: ExitStatus,
    pub stdout: Zeroizing<Vec<u8>>,
    pub stderr: Zeroizing<Vec<u8>>,
}

/// Why a tool run has no result
#[derive(Debug)]
pub enum ToolError {
    /// The tool could not start, or its pipes failed
    Io(io::Error),
    /// The tool ran past the deadline and was killed
    TimedOut,
}

/// Runs `command` with piped output, writing `input` to its stdin, and gives
/// up after `timeout`
///
/// Pipes are read on threads that are left behind on a timeout, so a process
/// the tool started that still holds them cannot keep the caller waiting.
///
/// # Errors
/// Returns a [`ToolError`] if the tool cannot run or does not finish in time.
pub fn run(
    command: &mut Command,
    input: Option<Zeroizing<Vec<u8>>>,
    timeout: Duration,
) -> Result<Finished, ToolError> {
    let started = Instant::now();
    let mut child = command
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(ToolError::Io)?;
    let written = child
        .stdin
        .take()
        .zip(input)
        .map(|(mut stdin, input)| in_background(move || stdin.write_all(&input)));
    let stdout = child
        .stdout
        .take()
        .map(|pipe| in_background(move || read_all(pipe).map(Zeroizing::new)));
    let stderr = child
        .stderr
        .take()
        .map(|pipe| in_background(move || read_all(pipe).map(Zeroizing::new)));
    let status = wait(&mut child, started, timeout)?;
    let remaining = || timeout.saturating_sub(started.elapsed());
    let stdout = collect(stdout, remaining())?.unwrap_or_default();
    let stderr = collect(stderr, remaining())?.unwrap_or_default();
    // A tool that failed says why in its status; one that succeeded after a
    // partial write may have acted on truncated input.
    if status.success() {
        collect(written, remaining())?;
    }
    Ok(Finished {
        status,
        stdout,
        stderr,
    })
}

/// Runs `work` on its own thread, which is left behind if nobody waits
fn in_background<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Receiver<T> {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        // The receiver is gone only after a timeout, when nobody needs it
        let _ = sender.send(work());
    });
    receiver
}

fn read_all(mut pipe: impl Read) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::with_capacity(4096);
    pipe.read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// The child's exit status, killing it once it runs past `timeout`
fn wait(child: &mut Child, started: Instant, timeout: Duration) -> Result<ExitStatus, ToolError> {
    loop {
        if let Some(status) = child.try_wait().map_err(ToolError::Io)? {
            return Ok(status);
        }
        if started.elapsed() >= timeout {
            // It may have exited since the last check; either way it is done
            let _ = child.kill();
            child.wait().map_err(ToolError::Io)?;
            return Err(ToolError::TimedOut);
        }
        thread::sleep(POLL);
    }
}

/// What a background pipe task produced, waiting at most `remaining`
fn collect<T>(
    receiver: Option<Receiver<io::Result<T>>>,
    remaining: Duration,
) -> Result<Option<T>, ToolError> {
    let Some(receiver) = receiver else {
        return Ok(None);
    };
    match receiver.recv_timeout(remaining) {
        Ok(result) => result.map(Some).map_err(ToolError::Io),
        Err(RecvTimeoutError::Timeout) => Err(ToolError::TimedOut),
        Err(RecvTimeoutError::Disconnected) => {
            Err(ToolError::Io(io::Error::other("lost the tool's pipe")))
        }
    }
}
