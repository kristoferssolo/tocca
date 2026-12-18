use crate::config::{ConfigError, home_dir};
use std::path::{Path, PathBuf};
use url::Url;

pub(super) fn is_email(value: &str) -> bool {
    value.split_once('@').is_some_and(|(local, domain)| {
        !local.is_empty() && !domain.is_empty() && !domain.contains('@')
    }) && !value.contains(char::is_whitespace)
        && !value.contains(char::is_control)
}

pub(super) fn http_url(path: &Path, field: &str, value: &str) -> Result<Url, ConfigError> {
    let error = || {
        invalid(
            path,
            field,
            "expected an absolute HTTP(S) URL without credentials, query, or fragment",
        )
    };
    let (scheme, address) = value.split_once("://").ok_or_else(error)?;
    let url = Url::parse(value).map_err(|_| error())?;
    if !(scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
        || address.starts_with('/')
        || value.contains('\\')
        || value.contains(|c: char| c.is_whitespace() || c.is_control())
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(error());
    }
    Ok(url)
}

pub(super) fn is_slack_id(id: &str, prefixes: [char; 2]) -> bool {
    id.strip_prefix(prefixes).is_some_and(|suffix| {
        !suffix.is_empty()
            && suffix
                .bytes()
                .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
    })
}

pub(super) fn positive_days(path: &Path, field: &str, days: u32) -> Result<u32, ConfigError> {
    if days == 0 {
        return Err(invalid(path, field, "must be positive"));
    }
    Ok(days)
}

pub(super) fn nonblank(path: &Path, field: &str, value: &str) -> Result<(), ConfigError> {
    if value.trim().is_empty() || value.contains(char::is_control) {
        return Err(invalid(
            path,
            field,
            "expected nonblank text without control characters",
        ));
    }
    Ok(())
}

pub(super) fn resolve_path(
    config: &Path,
    field: &'static str,
    value: &str,
) -> Result<PathBuf, ConfigError> {
    nonblank(config, field, value)?;
    if value == "~" {
        return home_dir(field);
    }
    if let Some(relative) = value.strip_prefix("~/") {
        return Ok(home_dir(field)?.join(relative.trim_start_matches('/')));
    }
    let path = PathBuf::from(value);
    if path.is_absolute() {
        return Ok(path);
    }
    Ok(config.parent().unwrap_or_else(|| Path::new("")).join(path))
}

pub(super) fn invalid(path: &Path, field: &str, reason: &'static str) -> ConfigError {
    ConfigError::Field {
        path: path.to_owned(),
        field: field.to_owned(),
        reason,
    }
}
