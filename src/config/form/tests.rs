use super::*;
use claims::{assert_err, assert_none, assert_ok, assert_some};
use rstest::{fixture, rstest};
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
#[case::text_poll(Field::PollInterval, "soon", "Expected a positive whole number")]
#[case::huge_days(Field::JiraDoneWithinDays, "99999999999", "Invalid type or value")]
#[case::blank_required(Field::JiraSiteUrl, " ", "Required setting is missing")]
#[case::bad_url(Field::JiraSiteUrl, "ftp://jira", "Expected an absolute HTTP(S) URL")]
#[case::bad_email(Field::JiraAccountEmail, "reader", "Expected an email address")]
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
    "Expected channel names or IDs"
)]
#[case::unknown_day(Field::StandupWeekdays, "monday, funday", "Invalid type or value")]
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
    let expected = Field::ALL
        .into_iter()
        .filter(|field| field.required())
        .map(Some)
        .collect::<Vec<_>>();
    assert_eq!(required, expected);

    let filled = form_of(&write(&dir, MINIMAL));
    let config = assert_ok!(ConfigFile::save(&path, None, &filled));
    assert_eq!(config.github.login, "example-reader");
    assert_eq!(form_of(&path), filled);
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
fn a_symlinked_file_is_written_through(dir: TempDir) {
    let target = write(&dir, MINIMAL);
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
    for field in Field::ALL {
        if !field.required() && !examples.contains(&field) {
            form.set(field, field.placeholder().to_owned());
        }
    }

    let (_, explicit) = assert_ok!(file.apply(&form));

    assert_eq!(format!("{explicit:?}"), format!("{defaults:?}"));
}
