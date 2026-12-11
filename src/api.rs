//! Server functions the UI calls.
//!
//! In the desktop app these run in the same process as the UI; the browser
//! client reaches them over HTTP. Either way their bodies only compile with
//! the `server` feature, so tokens and source clients stay out of client-only
//! builds.

use dioxus::prelude::*;

use crate::domain::Thread;

/// Every thread in every state; the UI sorts them into the sidebar groups.
///
/// # Errors
///
/// Fails when the server cannot be reached from a client-only build.
#[get("/api/threads")]
#[allow(
    clippy::unused_async,
    reason = "server functions must be async; the fixtures do not await"
)]
pub async fn list_threads() -> Result<Vec<Thread>, ServerFnError> {
    crate::fixtures::threads(jiff::Timestamp::now())
        .ok_or_else(|| ServerFnError::new("a fixture has an invalid ticket key"))
}
