//! tocca: one inbox for the Jira tickets, pull requests, and Slack threads
//! that are waiting on the user.

pub mod domain;
pub mod engine;
pub mod sources;
#[cfg(feature = "store")]
pub mod store;
