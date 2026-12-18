//! tocca: one inbox for the Jira tickets, pull requests, and Slack threads
//! that are waiting on the user.

pub mod api;
#[cfg(feature = "server")]
pub mod backend;
#[cfg(test)]
mod bench;
#[cfg(feature = "config")]
pub mod cli;
#[cfg(feature = "config")]
pub mod config;
pub mod domain;
pub mod engine;
pub mod failure;
#[cfg(feature = "server")]
pub mod fixtures;
#[cfg(feature = "server")]
pub mod logging;
pub mod mrkdwn;
pub mod settings;
pub mod sources;
#[cfg(feature = "standup")]
pub mod standup;
#[cfg(feature = "store")]
pub mod store;
#[cfg(feature = "sync")]
pub mod sync;
pub mod ui;
