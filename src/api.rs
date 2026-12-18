//! Server functions the UI calls, and the types they return.
//!
//! In the desktop app these run in the same process as the UI; the browser
//! client reaches them over HTTP. Either way their bodies only compile with
//! the `server` feature, so tokens and source clients stay out of client-only
//! builds. The bodies delegate to [`crate::backend`].

#[cfg(feature = "server")]
use crate::backend;
use crate::domain::{
    Action, ContextStatus, LinkType, NewRelation, Note, NoteId, Thread, ThreadId, TicketKey,
};
use dioxus::prelude::*;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// Everything the main screen shows, at one revision of the inbox
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Inbox {
    /// Which backend of the server process sent it. Saving settings starts a
    /// new backend whose revisions count from zero again, so a client orders
    /// inboxes by generation first, then by revision.
    #[serde(default)]
    pub generation: u64,
    /// Increases with every change, so a client can ask for newer data only
    pub revision: u64,
    /// Derived threads shared via [`Arc`] so in-process desktop reads avoid deep clones
    pub threads: Arc<[Arc<Thread>]>,
    /// Jira, GitHub, and Slack, in that order
    pub sources: Vec<SourceStatus>,
    /// Why some or all sources cannot sync, such as a missing token
    pub setup: Vec<String>,
    /// The config file is missing or invalid, so the UI opens Settings
    #[serde(default)]
    pub needs_config: bool,
    /// The threads are invented fixtures and cannot be changed
    pub fixtures: bool,
    /// Names that mark a mention of the user, as in `@name`
    #[serde(default)]
    pub mention_names: Vec<String>,
}

/// Sync health of one external source
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceStatus {
    pub name: String,
    /// False when the source has no token or client, so it never syncs
    pub configured: bool,
    pub last_synced_at: Option<Timestamp>,
    /// The error of the most recent sync, cleared by the next success
    pub last_error: Option<String>,
}

/// A note that was just saved, with the inbox that includes it
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteAdded {
    pub note: Note,
    pub inbox: Inbox,
}

/// A standup draft for the user to edit and copy; it is never posted anywhere
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum StandupDraft {
    Items {
        since_last_meeting: String,
        next_work: String,
        blockers: String,
    },
    /// The reply did not have the three expected items, so it is shown as is
    Unparsed { raw: String, problem: String },
}

impl StandupDraft {
    /// The draft as plain text for the clipboard
    #[must_use]
    pub fn text(&self) -> String {
        match self {
            Self::Items {
                since_last_meeting,
                next_work,
                blockers,
            } => format!("1. {since_last_meeting}\n2. {next_work}\n3. {blockers}"),
            Self::Unparsed { raw, .. } => raw.trim().to_owned(),
        }
    }
}

/// Identifies one standup, from its first draft on
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct StandupId(pub i64);

/// A draft just written, and the standup that saving it will keep
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftedStandup {
    pub id: StandupId,
    pub draft: StandupDraft,
}

/// A standup the user edited and saved. Later drafts leave out what it
/// reported as done.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedStandup {
    pub id: StandupId,
    pub text: String,
    pub saved_at: Timestamp,
}

/// The current inbox, with sync status and setup problems
///
/// # Errors
///
/// Fails when the server cannot be reached from a client-only build.
#[get("/api/inbox")]
pub async fn inbox() -> Result<Inbox, ServerFnError> {
    Ok(backend::shared().await.inbox())
}

/// Waits for an inbox newer than revision `since` of backend `generation`
/// and returns it, at once when the server has started a newer backend
///
/// After a while without changes it returns `Ok(None)`, so callers loop
/// without transferring or cloning an unchanged inbox and a client never holds
/// one request open indefinitely.
///
/// # Errors
///
/// Fails when the server cannot be reached from a client-only build.
#[post("/api/inbox/wait")]
pub async fn wait_for_change(generation: u64, since: u64) -> Result<Option<Inbox>, ServerFnError> {
    Ok(backend::backends()
        .await
        .wait_for_change(generation, since)
        .await)
}

/// Fetches every configured source now
///
/// # Errors
///
/// Fails when the local store cannot be written. A source that fails to
/// fetch is reported in [`SourceStatus::last_error`] instead.
#[post("/api/refresh")]
pub async fn refresh() -> Result<Inbox, ServerFnError> {
    backend::shared()
        .await
        .refresh()
        .await
        .map_err(backend::failed("refresh"))
}

/// Hides `thread` until `until`
///
/// # Errors
///
/// Fails when the mark cannot be saved.
#[post("/api/threads/snooze")]
pub async fn snooze(thread: ThreadId, until: Timestamp) -> Result<Inbox, ServerFnError> {
    backend::shared()
        .await
        .snooze(&thread, until)
        .await
        .map_err(backend::failed("snooze"))
}

/// Marks `thread` as handled until it changes again
///
/// # Errors
///
/// Fails when the mark cannot be saved.
#[post("/api/threads/settle")]
pub async fn settle(thread: ThreadId) -> Result<Inbox, ServerFnError> {
    backend::shared()
        .await
        .settle(&thread)
        .await
        .map_err(backend::failed("settle"))
}

/// Puts `thread` in Waiting, to come back to My work at `remind_at` unless
/// someone responds first; `None` waits without a deadline
///
/// # Errors
///
/// Fails when the thread is gone or the wait cannot be saved.
#[post("/api/threads/wait")]
pub async fn wait(thread: ThreadId, remind_at: Option<Timestamp>) -> Result<Inbox, ServerFnError> {
    backend::shared()
        .await
        .wait(&thread, remind_at)
        .await
        .map_err(backend::failed("wait"))
}

/// Removes a snooze, settle, or waiting mark from `thread`
///
/// # Errors
///
/// Fails when the mark cannot be removed.
#[post("/api/threads/clear-mark")]
pub async fn clear_mark(thread: ThreadId) -> Result<Inbox, ServerFnError> {
    backend::shared()
        .await
        .clear_mark(&thread)
        .await
        .map_err(backend::failed("clear_mark"))
}

/// Attaches a note to `thread`, or starts a thread of its own for `None`
///
/// # Errors
///
/// Fails when the note is blank or cannot be saved.
#[post("/api/notes/add")]
pub async fn add_note(thread: Option<ThreadId>, text: String) -> Result<NoteAdded, ServerFnError> {
    backend::shared()
        .await
        .add_note(thread.as_ref(), &text)
        .await
        .map_err(backend::failed("add_note"))
}

/// Replaces the text of a note
///
/// # Errors
///
/// Fails when the note is blank, no longer exists, or cannot be saved.
#[post("/api/notes/edit")]
pub async fn edit_note(id: NoteId, text: String) -> Result<Inbox, ServerFnError> {
    backend::shared()
        .await
        .edit_note(&id, &text)
        .await
        .map_err(backend::failed("edit_note"))
}

/// Deletes a note
///
/// # Errors
///
/// Fails when the note no longer exists or cannot be deleted.
#[post("/api/notes/delete")]
pub async fn delete_note(id: NoteId) -> Result<Inbox, ServerFnError> {
    backend::shared()
        .await
        .delete_note(&id)
        .await
        .map_err(backend::failed("delete_note"))
}

/// Runs a one-click fix, such as moving a ticket, and refreshes its source
///
/// # Errors
///
/// Fails when the source is not set up or rejects the change.
#[post("/api/actions")]
pub async fn perform_action(action: Action) -> Result<Inbox, ServerFnError> {
    backend::shared()
        .await
        .perform_action(&action)
        .await
        .map_err(backend::failed("perform_action"))
}

/// Sets whose move one conversation is by hand, or with `None` hands it back
/// to what tocca derives. `context` is [`crate::domain::Context::key`].
///
/// # Errors
///
/// Fails when the conversation is gone or the status cannot be saved.
#[post("/api/contexts/status")]
pub async fn set_context_status(
    context: String,
    status: Option<ContextStatus>,
) -> Result<Inbox, ServerFnError> {
    backend::shared()
        .await
        .set_context_status(&context, status)
        .await
        .map_err(backend::failed("set_context_status"))
}

/// Takes up `thread`: moves its tickets that are still to do to the start
/// status in Jira, and marks its open asks as needing the user's reply
///
/// # Errors
///
/// Fails when the thread is gone, Jira rejects the move, or a status cannot
/// be saved. Nothing changes here when the move fails.
#[post("/api/threads/start")]
pub async fn start(thread: ThreadId) -> Result<Inbox, ServerFnError> {
    backend::shared()
        .await
        .start(&thread)
        .await
        .map_err(backend::failed("start"))
}

/// The image attachment `id` of a ticket in the inbox as a `data:` URL, so
/// the panel can show it without the Jira token
///
/// # Errors
///
/// Fails when Jira is not set up, no ticket shows that image, or Jira does
/// not send it.
#[post("/api/jira/attachment")]
pub async fn jira_attachment(id: String) -> Result<String, ServerFnError> {
    backend::shared()
        .await
        .jira_attachment(&id)
        .await
        .map_err(backend::failed("jira_attachment"))
}

/// The issue link types the Jira site has, such as `Blocks`
///
/// # Errors
///
/// Fails when Jira is not set up or does not answer.
#[get("/api/jira/link-types")]
pub async fn jira_link_types() -> Result<Vec<LinkType>, ServerFnError> {
    backend::shared()
        .await
        .jira_link_types()
        .await
        .map_err(backend::failed("jira_link_types"))
}

/// Adds `relation` from ticket `ticket` to ticket `other` in Jira, such as
/// making `other` block it, and refreshes Jira so it shows
///
/// # Errors
///
/// Fails when Jira is not set up, `other` is `ticket`, or Jira refuses.
/// Nothing changes here then.
#[post("/api/tickets/relations")]
pub async fn add_relation(
    ticket: TicketKey,
    relation: NewRelation,
    other: TicketKey,
) -> Result<Inbox, ServerFnError> {
    backend::shared()
        .await
        .add_relation(&ticket, &relation, &other)
        .await
        .map_err(backend::failed("add_relation"))
}

/// Adds the Jira ticket `ticket`, as the user typed it, to the work item
/// `thread`, whoever the ticket is assigned to. With `link`, also links the
/// item's ticket to it in Jira with the "Relates" type.
///
/// # Errors
///
/// Fails for a key that does not parse, when Jira does not return the
/// ticket or refuses the link, or when the work item is gone. Nothing
/// changes here then.
#[post("/api/threads/tickets")]
pub async fn add_ticket(
    thread: ThreadId,
    ticket: String,
    link: bool,
) -> Result<Inbox, ServerFnError> {
    backend::shared()
        .await
        .add_ticket(&thread, &ticket, link)
        .await
        .map_err(backend::failed("add_ticket"))
}

/// Moves the context `context`, a [`crate::domain::Context::key`], into the
/// work item `thread`, or into a work item of its own for `None`
///
/// # Errors
///
/// Fails when the context or work item is gone, or the move cannot be saved.
#[post("/api/contexts/move")]
pub async fn move_context(
    context: String,
    thread: Option<ThreadId>,
) -> Result<Inbox, ServerFnError> {
    backend::shared()
        .await
        .move_context(&context, thread.as_ref())
        .await
        .map_err(backend::failed("move_context"))
}

/// Takes back how the user placed the context `context`: a moved one goes
/// back where tocca groups it, and an added ticket leaves
///
/// # Errors
///
/// Fails when the change cannot be saved.
#[post("/api/contexts/placement/clear")]
pub async fn clear_placement(context: String) -> Result<Inbox, ServerFnError> {
    backend::shared()
        .await
        .clear_placement(&context)
        .await
        .map_err(backend::failed("clear_placement"))
}

/// Marks each context in `seen`, by [`crate::domain::Context::key`], read
/// through the latest activity the user saw in it, as
/// [`crate::engine::latest_activity`] gives it. Newer activity stays unread.
///
/// # Errors
///
/// Fails when the reads cannot be saved.
#[post("/api/reads/read")]
pub async fn mark_read(seen: Vec<(String, Option<Timestamp>)>) -> Result<Inbox, ServerFnError> {
    backend::shared()
        .await
        .mark_read(&seen)
        .await
        .map_err(backend::failed("mark_read"))
}

/// Marks the contexts with `contexts`, by [`crate::domain::Context::key`],
/// unread until the user reads them again
///
/// # Errors
///
/// Fails when the marks cannot be saved.
#[post("/api/reads/unread")]
pub async fn mark_unread(contexts: Vec<String>) -> Result<Inbox, ServerFnError> {
    backend::shared()
        .await
        .mark_unread(&contexts)
        .await
        .map_err(backend::failed("mark_unread"))
}

/// Drafts a standup update from the inbox with the configured CLI
///
/// # Errors
///
/// Fails when the app is not set up or the CLI does not return a reply.
#[post("/api/standup")]
pub async fn draft_standup() -> Result<DraftedStandup, ServerFnError> {
    backend::shared()
        .await
        .draft_standup()
        .await
        .map_err(backend::failed("draft_standup"))
}

/// The standup the user last saved, if any
///
/// # Errors
///
/// Fails when the app is not set up or the standup cannot be read.
#[get("/api/standup/saved")]
pub async fn saved_standup() -> Result<Option<SavedStandup>, ServerFnError> {
    backend::shared()
        .await
        .saved_standup()
        .await
        .map_err(backend::failed("saved_standup"))
}

/// Saves `text` as the standup drafted as `id`, keeping the ones saved before
///
/// # Errors
///
/// Fails when the text is blank or the standup cannot be saved.
#[post("/api/standup/save")]
pub async fn save_standup(id: StandupId, text: String) -> Result<SavedStandup, ServerFnError> {
    backend::shared()
        .await
        .save_standup(id, &text)
        .await
        .map_err(backend::failed("save_standup"))
}
