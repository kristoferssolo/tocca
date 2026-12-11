//! tocca: one inbox for the Jira tickets, pull requests, and Slack threads
//! that are waiting on the user.

pub mod api;
#[cfg(feature = "config")]
pub mod config;
pub mod domain;
pub mod engine;
#[cfg(feature = "server")]
pub mod fixtures;
pub mod sources;
#[cfg(feature = "standup")]
pub mod standup;
#[cfg(feature = "store")]
pub mod store;
pub mod ui;
