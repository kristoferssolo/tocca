//! config.toml as a [`SettingsForm`], edited in place with `toml_edit`.
//!
//! A save rewrites only the settings whose values changed and keeps each
//! one's comments, so the file stays readable and hand edits survive. A
//! setting cleared in the form is removed, which brings back its default.
//! Lists are comma separated in the form, so an item cannot hold a comma
//! once its list is edited.

mod document;
#[cfg(test)]
mod tests;

use crate::{
    config::{
        Config, ConfigError,
        file::FileConfig,
        form::document::{apply_field, lookup, show},
    },
    settings::{Field, FieldError, SettingsForm},
};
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
    ///
    /// # Errors
    /// Returns [`ConfigError::Read`] when the file exists but cannot be read.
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

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Whether the file exists
    #[must_use]
    pub const fn exists(&self) -> bool {
        self.text.is_some()
    }

    /// Identifies the file's contents, `None` when it does not exist
    #[must_use]
    pub fn revision(&self) -> Option<u64> {
        self.text.as_deref().map(revision)
    }

    fn document(&self) -> Result<DocumentMut, ConfigError> {
        let text = self.text.as_deref().unwrap_or("");
        text.parse().map_err(|error: toml_edit::TomlError| {
            let start = error.span().map_or(0, |span| span.start);
            let prefix = text.get(..text.floor_char_boundary(start)).unwrap_or("");
            ConfigError::Syntax {
                path: self.path.clone(),
                line: prefix.split('\n').count(),
            }
        })
    }

    /// The config the file loads as, or every problem with it
    ///
    /// # Errors
    /// Returns the problems [`Config::load`] would find, all at once.
    pub fn check(&self) -> Result<Config, Vec<FieldError>> {
        check_text(&self.path, self.text.as_deref().unwrap_or(""))
    }

    /// Every setting in the file as the form shows it
    ///
    /// # Errors
    /// Returns [`ConfigError::Syntax`] when the file is not valid TOML.
    pub fn form(&self) -> Result<SettingsForm, ConfigError> {
        let document = self.document()?;
        let mut form = SettingsForm::default();
        for field in Field::ALL {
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
        for field in Field::ALL {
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
#[must_use]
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

fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

/// Writes `text` to a new temporary file beside `path`, to rename over it,
/// creating the folder first when needed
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
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)?;
    let written = file
        .write_all(text.as_bytes())
        .and_then(|()| file.sync_all());
    match written {
        Ok(()) => Ok(temporary),
        Err(error) => {
            let _ = fs::remove_file(&temporary);
            Err(error)
        }
    }
}
