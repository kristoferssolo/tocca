//! config.toml as a [`SettingsForm`], edited in place with `toml_edit`.
//!
//! A save rewrites only the settings whose values changed and keeps each
//! one's comments, so the file stays readable and hand edits survive. A
//! setting cleared in the form is removed, which brings back its default.
//! Lists are comma separated in the form, so an item cannot hold a comma
//! once its list is edited.

mod document;

use crate::{
    config::{
        Config, ConfigError,
        file::{FileConfig, syntax_error},
        form::document::{apply_field, lookup, show},
    },
    settings::{Field, FieldError, SettingsForm},
    text::capitalize,
};
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::{
    fs::{self, OpenOptions},
    hash::{DefaultHasher, Hash, Hasher},
    io::{self, Write as _},
    path::{Path, PathBuf},
    process,
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
};
use strum::IntoEnumIterator;
use thiserror::Error;
use toml_edit::{DocumentMut, Item};

/// config.toml as read from disk, or its absence
#[derive(Debug, Clone)]
pub struct ConfigFile {
    path: PathBuf,
    text: Option<String>,
}

/// Why a form could not be saved
#[derive(Debug, Error)]
pub enum SaveError {
    #[error("the settings have problems")]
    Invalid(Vec<FieldError>),
    #[error("config.toml changed on disk since it was read")]
    Changed,
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error("could not write {path}: {source}")]
    Write {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
}

impl ConfigFile {
    /// Reads the file at `path`; a missing file is not an error
    pub fn read(path: &Path) -> Result<Self, ConfigError> {
        let text = match fs::read_to_string(path) {
            Ok(text) => Some(text),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(source) => {
                return Err(ConfigError::Read {
                    path: path.to_owned(),
                    source,
                });
            }
        };
        Ok(Self {
            path: path.to_owned(),
            text,
        })
    }

    /// Whether the file exists
    pub const fn exists(&self) -> bool {
        self.text.is_some()
    }

    /// Identifies the file's contents, `None` when it does not exist
    pub fn revision(&self) -> Option<u64> {
        self.text.as_deref().map(revision)
    }

    fn document(&self) -> Result<DocumentMut, ConfigError> {
        let text = self.text.as_deref().unwrap_or("");
        text.parse()
            .map_err(|error: toml_edit::TomlError| syntax_error(&self.path, text, error.span()))
    }

    /// The config the file loads as, or every problem with it
    ///
    /// # Errors
    /// Returns the problems [`Config::load`] would find, all at once.
    pub fn check(&self) -> Result<Config, Vec<FieldError>> {
        check_text(&self.path, self.text.as_deref().unwrap_or(""))
    }

    /// Every setting in the file as the form shows it, valid or not. Fails
    /// only when the file is not valid TOML.
    pub fn form(&self) -> Result<SettingsForm, ConfigError> {
        let document = self.document()?;
        let mut form = SettingsForm::default();
        for field in Field::iter() {
            let shown = lookup(&document, field)
                .and_then(Item::as_value)
                .map_or_else(String::new, show);
            if !shown.is_empty() {
                form.set(field, shown);
            }
        }
        Ok(form)
    }

    /// The file with `form` applied, and the config it would load as
    ///
    /// # Errors
    /// Returns every problem with the form, or [`SaveError::Config`] when the
    /// file itself is not valid TOML.
    pub fn apply(&self, form: &SettingsForm) -> Result<(String, Config), SaveError> {
        let mut document = self.document()?;
        let mut errors = Vec::new();
        for field in Field::iter() {
            if let Err(error) = apply_field(&mut document, field, form.get(field)) {
                errors.push(error);
            }
        }
        let text = document.to_string();
        match check_text(&self.path, &text) {
            Ok(config) if errors.is_empty() => Ok((text, config)),
            Ok(_) => Err(SaveError::Invalid(errors)),
            Err(problems) => {
                // A field that could not be written keeps its old value, so
                // only its own error is worth showing.
                let mut errors = errors;
                let reported = errors.iter().map(|error| error.field).collect::<Vec<_>>();
                errors.extend(problems.into_iter().filter(|problem| {
                    problem.field.is_none() || !reported.contains(&problem.field)
                }));
                Err(SaveError::Invalid(errors))
            }
        }
    }

    /// Writes `form` into the file at `path` when the file still has the
    /// contents identified by `revision`, and returns the new config
    ///
    /// Saves run one at a time, and the file is checked again just before it
    /// is replaced atomically, so an edit made meanwhile in another editor is
    /// not overwritten. A symlinked config.toml, as in a dotfiles checkout,
    /// is written through to its target.
    ///
    /// # Errors
    /// Returns [`SaveError::Changed`] when the file changed since `revision`,
    /// [`SaveError::Invalid`] for problems with the form, and other errors
    /// when the file cannot be read or written.
    pub fn save(
        path: &Path,
        revision: Option<u64>,
        form: &SettingsForm,
    ) -> Result<Config, SaveError> {
        static SAVING: Mutex<()> = Mutex::new(());
        let _one_at_a_time = SAVING.lock().unwrap_or_else(PoisonError::into_inner);
        let file = Self::read(path)?;
        if file.revision() != revision {
            return Err(SaveError::Changed);
        }
        let (text, config) = file.apply(form)?;
        if file.text.as_deref() == Some(text.as_str()) {
            return Ok(config);
        }
        let target = fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
        let failed = |source| SaveError::Write {
            path: target.clone(),
            source,
        };
        let temporary = write_temporary(&target, &text).map_err(failed)?;
        let unchanged = Self::read(path).map(|now| now.revision() == revision);
        if !matches!(unchanged, Ok(true)) {
            let _ = fs::remove_file(&temporary);
            return Err(unchanged.map_or_else(SaveError::Config, |_| SaveError::Changed));
        }
        fs::rename(&temporary, &target).map_err(|source| {
            let _ = fs::remove_file(&temporary);
            failed(source)
        })?;
        Ok(config)
    }
}

fn revision(text: &str) -> u64 {
    // `DefaultHasher::new` uses fixed keys, so a revision is stable within
    // and across runs of the same build.
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

/// Validates TOML text as [`Config::load`] would, but reports every problem
fn check_text(path: &Path, text: &str) -> Result<Config, Vec<FieldError>> {
    let file = FileConfig::parse(path, text).map_err(|error| vec![field_error(&error)])?;
    file.check(path)
        .map_err(|errors| errors.iter().map(field_error).collect())
}

/// `error` as the screen shows it: beside its field, without the file path
pub fn field_error(error: &ConfigError) -> FieldError {
    match error {
        ConfigError::Field { field, reason, .. } => Field::from_key(field).map_or_else(
            || FieldError {
                field: None,
                message: format!("{field}: {reason}"),
            },
            |known| FieldError {
                field: Some(known),
                message: capitalize(reason),
            },
        ),
        other => FieldError {
            field: None,
            message: other.to_string(),
        },
    }
}

/// Writes `text` to a new temporary file beside `path`, to rename over it,
/// creating the folder first when needed and, on Unix, keeping the permissions
/// of the file it replaces
fn write_temporary(path: &Path, text: &str) -> io::Result<PathBuf> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let folder = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(folder)?;
    let mut temporary = path.as_os_str().to_owned();
    temporary.push(format!(
        ".{}.{}.tmp",
        process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let temporary = PathBuf::from(temporary);
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    let replaced = match fs::metadata(path) {
        Ok(replaced) => Some(replaced.permissions()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    // Private from the start, so nobody else can open it before it has the
    // permissions of the file it replaces. A new config.toml stays private.
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.open(&temporary)?;
    let written = file.write_all(text.as_bytes());
    #[cfg(unix)]
    let written = written
        .and_then(|()| replaced.map_or(Ok(()), |permissions| file.set_permissions(permissions)));
    let written = written.and_then(|()| file.sync_all());
    match written {
        Ok(()) => Ok(temporary),
        Err(error) => {
            let _ = fs::remove_file(&temporary);
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use claims::{assert_err, assert_none, assert_ok, assert_some};
    use rstest::{fixture, rstest};
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    use std::{assert_matches, time::Duration};
    use tempfile::TempDir;

    const MINIMAL: &str = "\
# Work account
[jira]
site_url = \"https://jira.example.test\" # Required
account_email = \"reader@example.test\"

[github]
organization = \"example-engineering\"
login = \"example-reader\"

[slack]
user_id = \"U9876543210\"
review_channel_id = \"C0123456789\"
";

    #[fixture]
    fn dir() -> TempDir {
        assert_ok!(TempDir::new())
    }

    fn example() -> String {
        assert_ok!(fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("config.example.toml")
        ))
    }

    fn write(dir: &TempDir, text: &str) -> PathBuf {
        let path = dir.path().join("config.toml");
        assert_ok!(fs::write(&path, text));
        path
    }

    fn read(path: &Path) -> ConfigFile {
        assert_ok!(ConfigFile::read(path))
    }

    fn form_of(path: &Path) -> SettingsForm {
        assert_ok!(read(path).form())
    }

    fn problems(result: Result<(String, Config), SaveError>) -> Vec<FieldError> {
        match assert_err!(result) {
            SaveError::Invalid(problems) => problems,
            other => panic!("expected problems, got {other:?}"),
        }
    }

    #[rstest]
    fn the_form_shows_every_setting_as_written(dir: TempDir) {
        let text = format!("database_path = \"state/tocca.sqlite3\"\n{}", example());
        let form = form_of(&write(&dir, &text));

        assert_eq!(form.get(Field::PollInterval), "300");
        assert_eq!(form.get(Field::MentionNames), "Example Developer");
        assert_eq!(form.get(Field::JiraProjectPrefixes), "DEMO, OPS2");
        assert_eq!(form.get(Field::AutoSettleOnMerge), "true");
        assert_eq!(form.get(Field::StandupWeekdays), "monday, thursday");
        assert_eq!(form.get(Field::StagingWorkflow), "main.yml");
        assert_eq!(form.get(Field::DatabasePath), "state/tocca.sqlite3");
    }

    #[rstest]
    fn saving_changes_only_edited_values_and_keeps_comments(dir: TempDir) {
        let original = example();
        let path = write(&dir, &original);
        let file = read(&path);
        let mut form = assert_ok!(file.form());
        form.set(Field::PollInterval, "120".to_owned());
        form.set(Field::JiraSiteUrl, "https://other.example.test".to_owned());
        form.set(Field::MentionNames, "Dev One, Dev Two".to_owned());
        form.set(Field::StagingWorkflow, String::new());
        form.set(Field::StandupWeekdays, "Tuesday, friday".to_owned());

        let config = assert_ok!(ConfigFile::save(&path, file.revision(), &form));

        let saved = assert_ok!(fs::read_to_string(&path));
        assert_eq!(config.poll_interval, Duration::from_secs(120));
        assert!(saved.contains("poll_interval_seconds = 120\n"), "{saved}");
        assert!(
            saved.contains("site_url = \"https://other.example.test\" # Required"),
            "{saved}"
        );
        assert!(
            saved.contains("mention_names = [\"Dev One\", \"Dev Two\"]"),
            "{saved}"
        );
        assert!(
            saved.contains("weekdays = [\"tuesday\", \"friday\"]"),
            "{saved}"
        );
        assert!(
            saved.contains("\n# staging_workflow = \"main.yml\"\n"),
            "{saved}"
        );
        assert_eq!(config.staging_workflow, None);
        // Every line that was not edited, comments included, stays as it was.
        let edited = [
            "poll_interval_seconds",
            "site_url",
            "mention_names",
            "weekdays",
        ];
        for line in original.lines().filter(|line| {
            !edited.iter().any(|key| line.starts_with(key)) && !line.starts_with("staging_workflow")
        }) {
            assert!(saved.contains(line), "lost {line:?} in {saved}");
        }
        let mut reread = form_of(&path);
        reread.set(Field::StandupWeekdays, "tuesday, friday".to_owned());
        form.set(Field::StandupWeekdays, "tuesday, friday".to_owned());
        form.0.remove(&Field::StagingWorkflow);
        assert_eq!(reread, form);
    }

    #[rstest]
    #[case::before_the_next_setting(
        Field::PollInterval,
        "# Seconds between polls. Positive integer, defaults to 300.\n\
         # poll_interval_seconds = 300\n\
         \n# Leave unset for the platform default."
    )]
    #[case::before_the_next_table(
        Field::StagingWorkflow,
        "# the merge. Unset by default, which leaves the move as a manual action.\n\
         # staging_workflow = \"main.yml\"\n\
         \n[auto_settle]"
    )]
    #[case::at_the_end(
        Field::StandupModel,
        "[standup]\n# Fast enough\n# model = \"haiku\" # Default\n"
    )]
    fn clearing_a_documented_setting_keeps_its_comment(
        dir: TempDir,
        #[case] field: Field,
        #[case] expected: &str,
    ) {
        let source = if field == Field::StandupModel {
            format!("{MINIMAL}\n[standup]\n# Fast enough\nmodel = \"haiku\" # Default\n")
        } else {
            example()
        };
        let path = write(&dir, &source);
        let file = read(&path);
        let mut form = assert_ok!(file.form());
        form.set(field, String::new());

        let (text, _) = assert_ok!(file.apply(&form));

        assert!(text.contains(expected), "{text}");
        let reread = assert_ok!(ConfigFile::read(&write(&dir, &text)).and_then(|file| file.form()));
        assert_eq!(reread.get(field), "");
    }

    #[rstest]
    #[case::inline_comment(
        "mention_names = [\"Dev\"] # Who mentions me\n",
        "# mention_names = [\"Dev\"] # Who mentions me\n"
    )]
    #[case::over_several_lines(
        "# Who mentions me\nmention_names = [\n  \"Dev\", # Work\n  \"Developer\",\n]\n",
        "# Who mentions me\n# mention_names = [\n#   \"Dev\", # Work\n#   \"Developer\",\n# ]\n"
    )]
    fn a_cleared_setting_is_commented_out_whole(
        dir: TempDir,
        #[case] setting: &str,
        #[case] expected: &str,
    ) {
        let path = write(&dir, &format!("{setting}{MINIMAL}"));
        let file = read(&path);
        let mut form = assert_ok!(file.form());
        form.set(Field::MentionNames, String::new());

        let (text, config) = assert_ok!(file.apply(&form));

        assert!(text.contains(expected), "{text}");
        assert!(!config.mention_names.iter().any(|name| name == "Dev"));
    }

    #[rstest]
    fn an_untouched_list_keeps_items_with_commas(dir: TempDir) {
        let path = write(&dir, &format!("mention_names = [\"Doe, Jane\"]\n{MINIMAL}"));
        let file = read(&path);
        let mut form = assert_ok!(file.form());
        form.set(Field::PollInterval, "60".to_owned());

        let (text, config) = assert_ok!(file.apply(&form));

        assert!(
            text.starts_with("mention_names = [\"Doe, Jane\"]\n"),
            "{text}"
        );
        assert_eq!(
            config.mention_names.first().map(String::as_str),
            Some("Doe, Jane")
        );
    }

    #[rstest]
    fn a_whitespace_fix_is_saved(dir: TempDir) {
        let source = MINIMAL.replace("\"example-reader\"", "\"example-reader \"");
        let path = write(
            &dir,
            &format!("[workflow]\nstaging_workflow = \"\"\n{source}"),
        );
        let file = read(&path);
        assert_err!(file.check());
        let mut form = assert_ok!(file.form());
        form.set(Field::GitHubLogin, "example-reader".to_owned());

        let (text, config) = assert_ok!(file.apply(&form));

        assert!(text.contains("login = \"example-reader\"\n"), "{text}");
        assert!(!text.contains("staging_workflow"), "{text}");
        assert_eq!(config.staging_workflow, None);
    }

    #[rstest]
    fn a_value_of_the_wrong_type_is_reported_and_fixed_on_save(dir: TempDir) {
        let path = write(&dir, &format!("poll_interval_seconds = \"300\"\n{MINIMAL}"));
        let file = read(&path);
        let form = assert_ok!(file.form());

        let problems = assert_err!(file.check());
        let (text, config) = assert_ok!(file.apply(&form));

        assert_eq!(
            problems
                .iter()
                .map(|problem| problem.field)
                .collect::<Vec<_>>(),
            [Some(Field::PollInterval)]
        );
        assert!(text.starts_with("poll_interval_seconds = 300\n"), "{text}");
        assert_eq!(config.poll_interval, Duration::from_secs(300));
    }

    #[rstest]
    fn a_prompt_keeps_its_lines_through_a_save(dir: TempDir) {
        let prompt = "Keep it \"short\".\n\n1. Skip reviews\\drafts.\n# No heading";
        let path = write(&dir, MINIMAL);
        let file = read(&path);
        let mut form = assert_ok!(file.form());
        form.set(Field::StandupPrompt, format!("{prompt}\n"));

        let config = assert_ok!(ConfigFile::save(&path, file.revision(), &form));

        assert_eq!(config.standup.prompt, prompt);
        assert_eq!(form_of(&path).get(Field::StandupPrompt), prompt);
        // One line of the file per line of the prompt, so it stays editable.
        let saved = assert_ok!(fs::read_to_string(&path));
        assert!(saved.contains("\n# No heading"), "{saved}");
    }

    #[rstest]
    fn an_unchanged_form_leaves_the_file_byte_for_byte(dir: TempDir) {
        let original = example();
        let path = write(&dir, &original);
        let file = read(&path);
        let form = assert_ok!(file.form());

        let (text, _) = assert_ok!(file.apply(&form));
        assert_eq!(text, original);
        assert_ok!(ConfigFile::save(&path, file.revision(), &form));
        assert_eq!(assert_ok!(fs::read_to_string(&path)), original);
    }

    #[rstest]
    #[case::zero_poll(Field::PollInterval, "0", "Expected a positive whole number")]
    #[case::blank_required(Field::JiraSiteUrl, " ", "Required setting is missing")]
    #[case::bad_prefix(Field::JiraProjectPrefixes, "OPS, 9X", "Each prefix must start")]
    #[case::graphql(
        Field::GitHubApiBase,
        "https://api.example.test/graphql",
        "Omit the /graphql"
    )]
    #[case::bad_login(
        Field::GitHubLogin,
        "two words",
        "Expected a GitHub organization or login"
    )]
    #[case::bad_user(Field::SlackUserId, "C0123", "Expected a Slack user ID")]
    #[case::bad_channel(Field::SlackReviewChannelId, "U0123", "Expected a Slack channel ID")]
    #[case::bad_excluded_channel(
        Field::SlackExcludedChannels,
        "fun, team lunch",
        "Expected channel names, DM names, or IDs"
    )]
    #[case::duplicate_day(
        Field::StandupWeekdays,
        "monday, Monday",
        "Expected at least one weekday"
    )]
    #[case::bad_time(Field::StandupLocalTime, "25:00", "Expected a valid local time")]
    #[case::bad_zone(
        Field::StandupTimeZone,
        "Mars/Olympus",
        "Expected a known IANA time zone"
    )]
    #[case::bad_toggle(Field::AutoSettleOnMerge, "maybe", "Expected on or off")]
    fn each_field_reports_its_own_problem(
        dir: TempDir,
        #[case] field: Field,
        #[case] value: &str,
        #[case] expected: &str,
    ) {
        let path = write(&dir, MINIMAL);
        let file = read(&path);
        let mut form = assert_ok!(file.form());
        form.set(field, value.to_owned());

        let problems = problems(file.apply(&form));

        let problem = assert_some!(problems.iter().find(|problem| problem.field == Some(field)));
        assert!(problem.message.starts_with(expected), "{problems:?}");
        assert_ok!(
            ConfigFile::save(&path, file.revision(), &form)
                .map(|_| ())
                .or_else(|error| match error {
                    SaveError::Invalid(_) => Ok(()),
                    other => Err(other),
                })
        );
        assert_eq!(assert_ok!(fs::read_to_string(&path)), MINIMAL);
    }

    #[rstest]
    fn every_problem_is_reported_at_once(dir: TempDir) {
        let path = write(&dir, MINIMAL);
        let file = read(&path);
        let mut form = assert_ok!(file.form());
        form.set(Field::JiraAccountEmail, String::new());
        form.set(Field::GitHubLogin, "bad login".to_owned());
        form.set(Field::StandupTimeZone, "Nowhere".to_owned());
        form.set(Field::PollInterval, "0".to_owned());

        let fields = problems(file.apply(&form))
            .into_iter()
            .map(|problem| problem.field)
            .collect::<Vec<_>>();

        for field in [
            Field::PollInterval,
            Field::JiraAccountEmail,
            Field::GitHubLogin,
            Field::StandupTimeZone,
        ] {
            assert!(fields.contains(&Some(field)), "{field:?} in {fields:?}");
        }
    }

    #[rstest]
    fn a_first_run_creates_the_file_and_its_folder(dir: TempDir) {
        let path = dir.path().join("tocca/config.toml");
        let file = read(&path);
        assert!(!file.exists());
        assert_none!(file.revision());
        assert_eq!(assert_ok!(file.form()), SettingsForm::default());

        let required = problems(file.apply(&SettingsForm::default()))
            .into_iter()
            .map(|problem| problem.field)
            .collect::<Vec<_>>();
        let expected = Field::iter()
            .filter(|field| field.required())
            .map(Some)
            .collect::<Vec<_>>();
        assert_eq!(required, expected);

        let filled = form_of(&write(&dir, MINIMAL));
        let config = assert_ok!(ConfigFile::save(&path, None, &filled));
        assert_eq!(config.github.login, "example-reader");
        assert_eq!(form_of(&path), filled);
        #[cfg(unix)]
        {
            let mode = assert_ok!(fs::metadata(&path)).permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[rstest]
    fn a_file_changed_on_disk_is_not_overwritten(dir: TempDir) {
        let path = write(&dir, MINIMAL);
        let file = read(&path);
        let form = assert_ok!(file.form());
        let edited = format!("{MINIMAL}poll_interval_seconds = 60\n");
        assert_ok!(fs::write(&path, &edited));

        assert_matches!(
            ConfigFile::save(&path, file.revision(), &form),
            Err(SaveError::Changed)
        );
        assert_matches!(
            ConfigFile::save(&path, None, &form),
            Err(SaveError::Changed)
        );
        assert_eq!(assert_ok!(fs::read_to_string(&path)), edited);
    }

    #[cfg(unix)]
    #[rstest]
    fn a_symlinked_file_is_written_through_with_its_permissions(dir: TempDir) {
        let target = write(&dir, MINIMAL);
        assert_ok!(fs::set_permissions(
            &target,
            fs::Permissions::from_mode(0o640)
        ));
        let link = dir.path().join("link.toml");
        assert_ok!(std::os::unix::fs::symlink(&target, &link));
        let file = read(&link);
        let mut form = assert_ok!(file.form());
        form.set(Field::PollInterval, "90".to_owned());

        assert_ok!(ConfigFile::save(&link, file.revision(), &form));

        assert!(
            assert_ok!(fs::symlink_metadata(&link))
                .file_type()
                .is_symlink()
        );
        assert!(assert_ok!(fs::read_to_string(&target)).contains("poll_interval_seconds = 90"));
        let mode = assert_ok!(fs::metadata(&target)).permissions().mode();
        assert_eq!(mode & 0o777, 0o640);
    }

    #[rstest]
    fn a_hand_added_unknown_setting_is_reported_without_its_value(dir: TempDir) {
        let path = write(&dir, &format!("{MINIMAL}token = \"fixture-secret\"\n"));
        let file = read(&path);
        let form = assert_ok!(file.form());

        let problems = problems(file.apply(&form));

        assert_eq!(
            problems,
            [FieldError {
                field: None,
                message: "slack.token: unknown setting".to_owned(),
            }]
        );
    }

    #[rstest]
    fn invalid_toml_cannot_be_edited(dir: TempDir) {
        let path = write(&dir, "[jira\n");
        let file = read(&path);
        assert_matches!(file.form(), Err(ConfigError::Syntax { line: 1, .. }));
        assert_matches!(
            ConfigFile::save(&path, file.revision(), &SettingsForm::default()),
            Err(SaveError::Config(ConfigError::Syntax { .. }))
        );
    }

    /// The placeholders the screen shows are the defaults the loader applies
    #[rstest]
    fn placeholders_are_the_loader_defaults(dir: TempDir) {
        let path = write(&dir, MINIMAL);
        let file = read(&path);
        let defaults = assert_ok!(Config::load(Some(&path)));
        let mut form = assert_ok!(file.form());
        let examples = [
            Field::DatabasePath,
            Field::MentionNames,
            Field::JiraProjectPrefixes,
            Field::SlackExcludedChannels,
            Field::StagingWorkflow,
            Field::StandupCodexModel,
        ];
        for field in Field::iter() {
            if !field.required() && !examples.contains(&field) {
                form.set(field, field.placeholder().to_owned());
            }
        }

        let (_, explicit) = assert_ok!(file.apply(&form));

        assert_eq!(format!("{explicit:?}"), format!("{defaults:?}"));
    }
}
