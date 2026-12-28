//! Clients for the services tocca reads from. Each one runs only on the
//! server, where the tokens are.

pub mod github;
pub mod jira;
pub mod slack;

use reqwest::{Client, redirect::Policy};
use std::time::Duration;
use tokio::try_join;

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

/// Runs `run` on `items`, four at a time, keeping their order. The first
/// error stops the rest.
pub async fn try_in_fours<'a, T, R, E, F>(
    items: &'a [T],
    run: impl Fn(&'a T) -> F + Send,
) -> Result<Vec<R>, E>
where
    T: Sync,
    R: Send,
    E: Send,
    F: Future<Output = Result<R, E>> + Send,
{
    let mut done = Vec::with_capacity(items.len());
    let (chunks, rest) = items.as_chunks::<4>();
    for [a, b, c, d] in chunks {
        done.extend(<[R; 4]>::from(try_join!(run(a), run(b), run(c), run(d))?));
    }
    for item in rest {
        done.push(run(item).await?);
    }
    Ok(done)
}
