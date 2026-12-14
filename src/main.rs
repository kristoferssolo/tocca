#[cfg(feature = "desktop")]
use dioxus::desktop::{Config, LogicalSize, WindowBuilder};
#[cfg(all(feature = "desktop", target_os = "macos"))]
use dioxus::desktop::{LogicalPosition, tao::platform::macos::WindowBuilderExtMacOS};
use dioxus::prelude::*;
use std::process::ExitCode;
#[cfg(feature = "config")]
use std::{env, ffi::OsStr};
#[cfg(feature = "config")]
use tocca::config::TokenKind;
#[cfg(all(feature = "config", target_os = "macos"))]
use tocca::config::{LoginKeychain, authenticate};
use tocca::ui::App;

#[cfg(feature = "config")]
#[derive(Debug)]
enum Command {
    Ui,
    Auth(TokenKind),
}

#[cfg(feature = "config")]
fn parse_command(mut args: impl Iterator<Item = impl AsRef<OsStr>>) -> Result<Command, ()> {
    let Some(command) = args.next() else {
        return Ok(Command::Ui);
    };
    if command.as_ref() != "auth" {
        return Err(());
    }
    let kind = args.next().ok_or(())?;
    if args.next().is_some() {
        return Err(());
    }
    let kind = kind.as_ref().to_str().ok_or(())?;
    kind.parse().map(Command::Auth).map_err(|_| ())
}

#[cfg(all(feature = "config", target_os = "macos"))]
fn run_auth(kind: TokenKind) -> ExitCode {
    match LoginKeychain::open().and_then(|store| authenticate(&store, kind)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Could not authenticate {kind}: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(all(feature = "config", not(target_os = "macos")))]
fn run_auth(kind: TokenKind) -> ExitCode {
    eprintln!("Storing the {kind} token with `tocca auth` requires macOS");
    ExitCode::FAILURE
}

fn main() -> ExitCode {
    #[cfg(feature = "config")]
    match parse_command(env::args_os().skip(1)) {
        Ok(Command::Ui) => {}
        Ok(Command::Auth(kind)) => return run_auth(kind),
        Err(()) => {
            eprintln!("Usage: tocca [auth <jira|github|slack>]");
            return ExitCode::FAILURE;
        }
    }
    #[cfg(feature = "server")]
    tocca::logging::init();
    LaunchBuilder::new()
        .with_cfg(desktop! {
            let window = WindowBuilder::new()
                .with_title("tocca")
                .with_inner_size(LogicalSize::new(1280.0, 800.0));
            // The app draws its own 40px title bar, so the system one only
            // keeps its traffic lights, centred in that bar.
            #[cfg(target_os = "macos")]
            let window = window
                .with_titlebar_transparent(true)
                .with_fullsize_content_view(true)
                .with_title_hidden(true)
                .with_traffic_light_inset(LogicalPosition::new(16.0, 19.0));
            // The background colour matches the app, so the window does not
            // flash white before the stylesheet loads.
            Config::new()
                .with_window(window)
                .with_background_color((10, 10, 10, 255))
        })
        .launch(App);
    ExitCode::SUCCESS
}

#[cfg(all(test, feature = "config"))]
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

    #[rstest]
    #[case::jira("jira", TokenKind::Jira)]
    #[case::github("github", TokenKind::GitHub)]
    #[case::slack("slack", TokenKind::Slack)]
    fn auth_selects_the_source(#[case] source: &str, #[case] expected: TokenKind) {
        let command = assert_ok!(parse_command(["auth", source].into_iter()));
        assert_matches!(command, Command::Auth(kind) if kind == expected);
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
