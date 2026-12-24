#[cfg(feature = "desktop")]
use dioxus::desktop::{Config, LogicalSize, WindowBuilder};
#[cfg(all(feature = "desktop", target_os = "macos"))]
use dioxus::desktop::{LogicalPosition, tao::platform::macos::WindowBuilderExtMacOS};
#[cfg(all(feature = "desktop", windows))]
use dioxus::desktop::{icon_from_memory, tao::window::Icon};
use dioxus::prelude::*;
#[cfg(feature = "config")]
use std::env;
use std::process::ExitCode;
#[cfg(feature = "config")]
use tocca::cli::{Command, InvalidCommand, parse_command};
#[cfg(feature = "config")]
use tocca::config::TokenKind;
#[cfg(all(feature = "config", unix))]
use tocca::config::{authenticate, open_store};
use tocca::ui::App;

#[cfg(all(feature = "config", unix))]
fn run_auth(kind: TokenKind) -> ExitCode {
    match open_store().and_then(|store| authenticate(&*store, kind)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Could not authenticate {kind}: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(all(feature = "config", not(unix)))]
fn run_auth(kind: TokenKind) -> ExitCode {
    eprintln!("`tocca auth` requires macOS or Linux. Add the {kind} token in Settings");
    ExitCode::FAILURE
}

fn main() -> ExitCode {
    #[cfg(feature = "config")]
    match parse_command(env::args_os().skip(1)) {
        Ok(Command::Ui) => {}
        Ok(Command::Auth(kind)) => return run_auth(kind),
        Err(InvalidCommand) => {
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
            // Without one, the title bar and taskbar show the Dioxus icon.
            #[cfg(windows)]
            let window = window.with_window_icon(
                icon_from_memory::<Icon>(include_bytes!("../icons/icon.ico")).ok(),
            );
            // The background colour matches the app, so the window does not
            // flash white before the stylesheet loads.
            Config::new()
                .with_window(window)
                .with_background_color((10, 10, 10, 255))
        })
        .launch(App);
    ExitCode::SUCCESS
}
