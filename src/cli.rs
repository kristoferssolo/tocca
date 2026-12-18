//! Command-line argument parsing

use crate::config::TokenKind;
use std::ffi::OsStr;

/// Action selected from command-line arguments
#[derive(Debug)]
pub enum Command {
    Ui,
    Auth(TokenKind),
}

/// Error returned when command-line arguments do not match any command
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidCommand;

/// Parse command-line arguments after the program name
///
/// # Errors
///
/// Returns [`InvalidCommand`] if the arguments do not match `tocca` or
/// `tocca auth <jira|github|slack>`.
pub fn parse_command(
    mut args: impl Iterator<Item = impl AsRef<OsStr>>,
) -> Result<Command, InvalidCommand> {
    let Some(command) = args.next() else {
        return Ok(Command::Ui);
    };
    if command.as_ref() != "auth" {
        return Err(InvalidCommand);
    }
    let kind = args.next().ok_or(InvalidCommand)?;
    if args.next().is_some() {
        return Err(InvalidCommand);
    }
    let kind = kind.as_ref().to_str().ok_or(InvalidCommand)?;
    kind.parse().map(Command::Auth).map_err(|_| InvalidCommand)
}

#[cfg(test)]
mod tests {
    use super::*;
    use claims::{assert_err, assert_ok};
    use rstest::rstest;
    use std::{assert_matches, iter};

    #[test]
    fn no_arguments_launch_the_ui() {
        assert_matches!(
            assert_ok!(parse_command(iter::empty::<&str>())),
            Command::Ui
        );
    }

    #[test]
    fn auth_selects_the_source() {
        let command = assert_ok!(parse_command(["auth", "jira"].into_iter()));
        assert_matches!(command, Command::Auth(TokenKind::Jira));
    }

    #[rstest]
    #[case::unknown_command(&["login", "jira"])]
    #[case::missing_source(&["auth"])]
    #[case::unknown_source(&["auth", "gitlab"])]
    #[case::extra_argument(&["auth", "slack", "extra"])]
    fn rejects_invalid_arguments(#[case] args: &[&str]) {
        assert_err!(parse_command(args.iter().copied()));
    }
}
