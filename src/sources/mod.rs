//! Clients for the services tocca reads from. Each one runs only on the
//! server, where the tokens are.

pub mod github;
pub mod jira;
pub mod slack;

use reqwest::{Client, redirect::Policy};
use std::time::Duration;

/// A whole sync takes many requests, but no single one should hang
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// The HTTP client every source shares. It must not follow redirects:
/// [`jira::JiraClient`] follows them itself, so that the account's credentials
/// go only to the site.
pub fn http_client() -> Result<Client, reqwest::Error> {
    Client::builder()
        .user_agent("tocca")
        .redirect(Policy::none())
        .timeout(REQUEST_TIMEOUT)
        .build()
}
