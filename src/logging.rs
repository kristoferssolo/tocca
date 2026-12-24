//! Where the process logs go, and how much detail they carry.
//!
//! Every event goes to stdout, as with the Dioxus default logger, and tocca's
//! own events also go to `tocca.log` in [`default_dir`]. The file holds at
//! most [`MAX_FILE_BYTES`], plus one older file, `tocca.log.1`, of the same
//! size. One process writes it at a time; another tocca logs to stdout
//! only. It only takes events from tocca's own modules, which never log
//! tokens, URLs, response bodies, or the text of tickets, messages, and
//! notes; dependencies' events can carry those, so they stay out of it.
//!
//! [`LEVEL_VAR`] sets the level for tocca's events, `info` by default.
//! `RUST_LOG` overrides what stdout shows, dependencies included, and leaves
//! the file alone.

use dioxus::logger::tracing::{info, warn};
use std::{
    env,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
};
use tracing_subscriber::{
    EnvFilter, Layer, Registry,
    filter::{LevelFilter, Targets},
    fmt,
    layer::SubscriberExt,
    util::SubscriberInitExt,
};

/// Sets the level of tocca's own events: `error`, `warn`, `info`, `debug`, or
/// `trace`
pub const LEVEL_VAR: &str = "TOCCA_LOG";

/// Size at which `tocca.log` moves to `tocca.log.1`
pub const MAX_FILE_BYTES: u64 = 5 * 1024 * 1024;

const APP_TARGET: &str = "tocca";
const FILE_NAME: &str = "tocca.log";
const OLD_FILE_NAME: &str = "tocca.log.1";
const LOCK_FILE_NAME: &str = "tocca.lock";

type BoxedLayer = Box<dyn Layer<Registry> + Send + Sync>;

/// Sends logs to stdout and, when its folder can be written, the log file
///
/// Does nothing when a global subscriber is already set. Call it before
/// launching Dioxus, which otherwise installs its own default logger.
pub fn init() {
    let level = level(env::var(LEVEL_VAR).ok().as_deref());
    let file = default_dir().map(|dir| LogFile::open(&dir, MAX_FILE_BYTES));
    let app_level = level.unwrap_or(LevelFilter::INFO);
    let mut layers = vec![console_layer(app_level)];
    if let Some(Ok(file)) = &file {
        layers.push(file_layer(Arc::clone(file), app_level));
    }
    let installed = Registry::default().with(layers).try_init().is_ok();
    if !installed {
        return;
    }
    info!(version = %env!("CARGO_PKG_VERSION"), "tocca started");
    if level.is_none() {
        warn!(
            variable = %LEVEL_VAR,
            "Unknown log level; using info. Use error, warn, info, debug, or trace"
        );
    }
    match file {
        Some(Ok(_)) => {}
        Some(Err(error)) if error.kind() == io::ErrorKind::WouldBlock => {
            info!("Another tocca process writes the log file; logging to stdout only");
        }
        Some(Err(error)) => warn!(
            failure = %error.kind(),
            "Could not open the log file; logging to stdout only"
        ),
        None => warn!("Could not find the home directory; logging to stdout only"),
    }
}

/// The folder that holds the log file: `~/Library/Logs/tocca` on macOS,
/// `%LOCALAPPDATA%\tocca\logs` on Windows, or `$XDG_STATE_HOME/tocca`
/// (`~/.local/state/tocca`) elsewhere
#[must_use]
pub fn default_dir() -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        return env::home_dir().map(|home| home.join("Library/Logs/tocca"));
    }
    if cfg!(windows) {
        return env::var_os("LOCALAPPDATA").map(|dir| PathBuf::from(dir).join(r"tocca\logs"));
    }
    env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or_else(|| env::home_dir().map(|home| home.join(".local/state")))
        .map(|dir| dir.join("tocca"))
}

/// The level `value` names, `info` when it is unset, or `None` when it names
/// no level
fn level(value: Option<&str>) -> Option<LevelFilter> {
    let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) else {
        return Some(LevelFilter::INFO);
    };
    value
        .parse()
        .ok()
        .filter(|level| *level != LevelFilter::OFF)
}

/// Every event at `level` and up from tocca, and warnings from dependencies
/// (also their info events in a debug build), unless `RUST_LOG` says
/// otherwise
fn console_layer(level: LevelFilter) -> BoxedLayer {
    let layer = fmt::layer().with_writer(io::stdout);
    if env::var_os(EnvFilter::DEFAULT_ENV).is_some() {
        return layer.with_filter(EnvFilter::from_default_env()).boxed();
    }
    let dependencies = if cfg!(debug_assertions) {
        LevelFilter::INFO
    } else {
        LevelFilter::WARN
    };
    layer
        .with_filter(app_targets(level).with_default(dependencies))
        .boxed()
}

/// tocca's own events at `level` and up, written to `file`
fn file_layer(file: Arc<LogFile>, level: LevelFilter) -> BoxedLayer {
    fmt::layer()
        .with_writer(file)
        .with_ansi(false)
        // A failed write already shows as a gap in the file; reporting each
        // one to stderr would only add noise.
        .log_internal_errors(false)
        .with_filter(app_targets(level))
        .boxed()
}

fn app_targets(level: LevelFilter) -> Targets {
    Targets::new().with_target(APP_TARGET, level)
}

/// Routes events in this thread to an in-memory buffer, rendered as in the
/// log file with tocca's events at every level, until the guard drops
#[cfg(test)]
pub(crate) fn capture() -> (dioxus::logger::tracing::subscriber::DefaultGuard, Captured) {
    let captured = Captured::default();
    let layer = fmt::layer()
        .with_writer(captured.clone())
        .with_ansi(false)
        .with_filter(app_targets(LevelFilter::TRACE));
    let guard = Registry::default().with(layer).set_default();
    (guard, captured)
}

/// Log output collected by [`capture`]
#[cfg(test)]
#[derive(Clone, Default)]
pub(crate) struct Captured(Arc<Mutex<Vec<u8>>>);

#[cfg(test)]
impl Captured {
    /// Everything logged so far
    pub(crate) fn text(&self) -> String {
        let bytes = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        String::from_utf8_lossy(&bytes).into_owned()
    }

    /// The logged lines that contain `needle`
    pub(crate) fn lines_with(&self, needle: &str) -> Vec<String> {
        self.text()
            .lines()
            .filter(|line| line.contains(needle))
            .map(str::to_owned)
            .collect()
    }
}

#[cfg(test)]
impl<'a> fmt::MakeWriter<'a> for Captured {
    type Writer = Self;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

#[cfg(test)]
impl Write for Captured {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// `tocca.log` in one folder, moved to `tocca.log.1` once it would grow past
/// its size limit, so the two files never hold much more than twice the limit
///
/// The folder and files are readable by the user only. Each event is one
/// write, so a move never splits a line. The writer holds `tocca.lock`, so
/// no other process appends or moves the files under it.
#[derive(Debug)]
struct LogFile {
    _lock: File,
    path: PathBuf,
    old_path: PathBuf,
    max_bytes: u64,
    current: Mutex<Current>,
}

#[derive(Debug)]
struct Current {
    file: File,
    len: u64,
}

impl LogFile {
    /// Opens `tocca.log` in `dir` to append, creating both if needed
    ///
    /// Fails with [`io::ErrorKind::WouldBlock`] while another process writes
    /// to `dir`.
    fn open(dir: &Path, max_bytes: u64) -> io::Result<Arc<Self>> {
        create_private_dir(dir)?;
        let lock = open_private(&dir.join(LOCK_FILE_NAME))?;
        lock.try_lock()?;
        let path = dir.join(FILE_NAME);
        let file = open_private(&path)?;
        let len = file.metadata()?.len();
        Ok(Arc::new(Self {
            _lock: lock,
            old_path: dir.join(OLD_FILE_NAME),
            path,
            max_bytes,
            current: Mutex::new(Current { file, len }),
        }))
    }

    fn append(&self, buf: &[u8]) -> io::Result<()> {
        let mut current = self.current.lock().unwrap_or_else(PoisonError::into_inner);
        let len = u64::try_from(buf.len()).unwrap_or(u64::MAX);
        if current.len > 0 && current.len.saturating_add(len) > self.max_bytes {
            // Nothing is written until the move succeeds, so a folder that
            // stops accepting renames cannot grow the file past its limit.
            fs::rename(&self.path, &self.old_path)?;
            *current = Current {
                file: open_private(&self.path)?,
                len: 0,
            };
        }
        current.file.write_all(buf)?;
        current.len = current.len.saturating_add(len);
        drop(current);
        Ok(())
    }
}

impl Write for &LogFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.append(buf)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Fails when `path` is a symbolic link, which tocca never writes through
fn refuse_symlink(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the log path is a symbolic link",
        )),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// Fails when something other than a regular file is at `path`, such as a
/// symbolic link or a FIFO, which would block opening it
fn refuse_non_file(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if !metadata.is_file() => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the log path is not a regular file",
        )),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

#[cfg(unix)]
fn create_private_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    refuse_symlink(dir)?;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let metadata = fs::symlink_metadata(dir)?;
    if !metadata.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the log folder is not a folder",
        ));
    }
    if metadata.permissions().mode() & 0o077 != 0 {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn create_private_dir(dir: &Path) -> io::Result<()> {
    refuse_symlink(dir)?;
    fs::create_dir_all(dir)
}

/// Opens `path` to append, only as a regular file that is not a symbolic link
///
/// The check before opening rejects a link or a special file already there. The check after
/// rejects one swapped in meanwhile: what the path names must be the file
/// that was opened. Nothing is written or changed through the file before
/// both pass.
#[cfg(unix)]
fn open_private(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
    refuse_non_file(path)?;
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)?;
    let opened = file.metadata()?;
    let named = fs::symlink_metadata(path)?;
    if !opened.is_file()
        || named.file_type().is_symlink()
        || (opened.dev(), opened.ino()) != (named.dev(), named.ino())
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the log path is not a regular file",
        ));
    }
    // A file from before this version, or copied in, may be readable by others
    if opened.permissions().mode() & 0o077 != 0 {
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    Ok(file)
}

/// Opens `path` to append, only as a regular file
///
/// Windows refuses to lock a file that is open only to append, so it is opened
/// to read as well.
#[cfg(not(unix))]
fn open_private(path: &Path) -> io::Result<File> {
    refuse_non_file(path)?;
    OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .open(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use claims::{assert_err, assert_ok};
    use dioxus::logger::tracing::{debug, subscriber};
    use rstest::rstest;
    use tempfile::{TempDir, tempdir};

    fn read(path: &Path) -> String {
        assert_ok!(fs::read_to_string(path))
    }

    #[rstest]
    #[case::unset(None, Some(LevelFilter::INFO))]
    #[case::blank(Some(" "), Some(LevelFilter::INFO))]
    #[case::any_case(Some("TRACE"), Some(LevelFilter::TRACE))]
    #[case::off(Some("off"), None)]
    #[case::directive(Some("tocca=debug"), None)]
    fn reads_the_level(#[case] value: Option<&str>, #[case] expected: Option<LevelFilter>) {
        assert_eq!(level(value), expected);
    }

    #[test]
    fn moves_a_full_file_aside_and_keeps_two_at_most() {
        let dir = assert_ok!(tempdir());
        let file = assert_ok!(LogFile::open(dir.path(), 64));
        let line = format!("{}\n", "x".repeat(39));
        for _ in 0..10 {
            assert_ok!((&*file).write_all(line.as_bytes()));
        }

        let current = read(&dir.path().join(FILE_NAME));
        let old = read(&dir.path().join(OLD_FILE_NAME));
        assert_eq!(current, line);
        assert_eq!(old, line);
        let mut names = assert_ok!(fs::read_dir(dir.path()))
            .map(|entry| assert_ok!(entry).file_name())
            .collect::<Vec<_>>();
        names.sort();
        assert_eq!(names, [LOCK_FILE_NAME, FILE_NAME, OLD_FILE_NAME]);
    }

    #[test]
    fn a_second_process_leaves_the_file_to_the_first() {
        let dir = assert_ok!(tempdir());
        let first = assert_ok!(LogFile::open(dir.path(), MAX_FILE_BYTES));

        let second = assert_err!(LogFile::open(dir.path(), MAX_FILE_BYTES));

        assert_eq!(second.kind(), io::ErrorKind::WouldBlock);
        drop(first);
        assert_ok!(LogFile::open(dir.path(), MAX_FILE_BYTES));
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_in_place_of_the_file_is_refused_without_blocking() {
        let dir = assert_ok!(tempdir());
        let made = std::process::Command::new("mkfifo")
            .arg(dir.path().join(FILE_NAME))
            .status();
        assert!(assert_ok!(made).success());

        assert_err!(LogFile::open(dir.path(), MAX_FILE_BYTES));
    }

    #[test]
    fn a_file_left_full_by_an_earlier_run_moves_aside_on_the_next_write() {
        let dir = assert_ok!(tempdir());
        let earlier = "e".repeat(100);
        assert_ok!(fs::write(dir.path().join(FILE_NAME), &earlier));

        let file = assert_ok!(LogFile::open(dir.path(), 64));
        assert_ok!((&*file).write_all(b"next run\n"));

        assert_eq!(read(&dir.path().join(OLD_FILE_NAME)), earlier);
        assert_eq!(read(&dir.path().join(FILE_NAME)), "next run\n");
    }

    #[test]
    fn a_folder_that_cannot_be_made_is_an_error_not_a_panic() {
        let dir = assert_ok!(tempdir());
        let blocker = dir.path().join("not-a-folder");
        assert_ok!(fs::write(&blocker, ""));

        assert_err!(LogFile::open(&blocker.join("logs"), MAX_FILE_BYTES));
    }

    #[cfg(unix)]
    #[test]
    fn only_the_user_can_read_the_logs() {
        use std::os::unix::fs::PermissionsExt;

        let parent = assert_ok!(tempdir());
        let dir = parent.path().join("tocca");
        let loose = parent.path().join("loose");
        assert_ok!(fs::create_dir(&loose));
        assert_ok!(fs::write(loose.join(FILE_NAME), "old\n"));
        assert_ok!(fs::set_permissions(
            loose.join(FILE_NAME),
            fs::Permissions::from_mode(0o644)
        ));

        let mode = |path: &Path| assert_ok!(fs::metadata(path)).permissions().mode() & 0o777;
        assert_ok!(LogFile::open(&dir, MAX_FILE_BYTES));
        assert_ok!(LogFile::open(&loose, MAX_FILE_BYTES));

        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&dir.join(FILE_NAME)), 0o600);
        assert_eq!(mode(&loose.join(FILE_NAME)), 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn never_writes_through_a_symbolic_link() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let parent = assert_ok!(tempdir());
        let target = parent.path().join("elsewhere");
        assert_ok!(fs::write(&target, "keep\n"));
        assert_ok!(fs::set_permissions(
            &target,
            fs::Permissions::from_mode(0o644)
        ));
        let linked_file = parent.path().join("linked-file");
        assert_ok!(fs::create_dir(&linked_file));
        assert_ok!(symlink(&target, linked_file.join(FILE_NAME)));
        let real_dir = parent.path().join("real");
        assert_ok!(fs::create_dir(&real_dir));
        let linked_dir = parent.path().join("linked-dir");
        assert_ok!(symlink(&real_dir, &linked_dir));

        assert_err!(LogFile::open(&linked_file, MAX_FILE_BYTES));
        assert_err!(LogFile::open(&linked_dir, MAX_FILE_BYTES));

        assert_eq!(read(&target), "keep\n");
        let mode = assert_ok!(fs::metadata(&target)).permissions().mode() & 0o777;
        assert_eq!(mode, 0o644);
        assert!(!real_dir.join(FILE_NAME).exists());
    }

    /// Logs a dependency event and two tocca events into a fresh log file,
    /// next to stdout's layer as a verbose `RUST_LOG=trace` would set it
    fn file_with_events(level: LevelFilter) -> (TempDir, String) {
        let dir = assert_ok!(tempdir());
        let file = assert_ok!(LogFile::open(dir.path(), MAX_FILE_BYTES));
        let verbose_console = fmt::layer()
            .with_writer(io::sink)
            .with_filter(EnvFilter::new("trace"))
            .boxed();
        let subscriber = Registry::default().with(vec![verbose_console, file_layer(file, level)]);
        subscriber::with_default(subscriber, || {
            info!(target: "reqwest::connect", url = "https://PRIVATE-DEPENDENCY", "dependency");
            warn!(target: "sqlx::query", statement = "PRIVATE-STATEMENT", "dependency");
            info!(source = "jira", "kept from tocca");
            debug!(source = "jira", "detail from tocca");
        });
        let text = read(&dir.path().join(FILE_NAME));
        (dir, text)
    }

    #[test]
    fn the_file_takes_only_tocca_events_at_its_level() {
        let (_dir, text) = file_with_events(LevelFilter::INFO);

        assert!(text.contains("kept from tocca"), "{text}");
        assert!(!text.contains("detail from tocca"), "{text}");
        assert!(!text.contains("PRIVATE"), "{text}");
        assert!(!text.contains('\u{1b}'), "no colour codes: {text}");

        let (_dir, text) = file_with_events(LevelFilter::DEBUG);
        assert!(text.contains("detail from tocca"), "{text}");
        assert!(!text.contains("PRIVATE"), "{text}");
    }
}
