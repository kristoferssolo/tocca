//! Clients for the services tocca reads from. Each one runs only on the
//! server, where the tokens are.

#[cfg(feature = "github")]
pub mod github;
#[cfg(feature = "jira")]
pub mod jira;
#[cfg(feature = "slack")]
pub mod slack;
