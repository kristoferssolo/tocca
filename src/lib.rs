//! tocca: one inbox for the Jira tickets, pull requests, and Slack threads
//! that are waiting on the user.

// The browser and mobile clients compile the shared types without the server
// code that uses all of them.
#![cfg_attr(not(feature = "server"), allow(dead_code, unused_imports))]
// TODO(audit): dead code surfaced by the private modules, removed next
#![allow(dead_code, unused_imports)]

mod api;
#[cfg(feature = "server")]
mod backend;
#[cfg(test)]
mod bench;
#[cfg(feature = "server")]
mod cli;
#[cfg(feature = "server")]
mod config;
mod domain;
mod engine;
mod failure;
#[cfg(feature = "server")]
mod fixtures;
#[cfg(feature = "server")]
mod logging;
mod mrkdwn;
mod settings;
#[cfg(feature = "server")]
mod sources;
#[cfg(feature = "server")]
mod standup;
#[cfg(feature = "server")]
mod store;
#[cfg(feature = "server")]
mod sync;
mod text;
mod ui;

#[cfg(all(feature = "server", unix))]
pub use crate::config::authenticate;
#[cfg(feature = "server")]
pub use crate::logging::init as init_logging;
pub use crate::ui::App;
#[cfg(feature = "server")]
pub use crate::{
    cli::{Command, InvalidCommand, parse_command},
    config::open_store,
    domain::Source,
};
