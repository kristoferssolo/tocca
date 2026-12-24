//! Drafting and saving standups, and the types that take part in it.

#[cfg(feature = "server")]
use crate::backend;
use dioxus::prelude::*;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};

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

/// The time a standup reports on, in whole minutes
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StandupPeriod {
    /// Where the standup before it stopped
    pub from: Timestamp,
    /// When the standup is held
    pub to: Timestamp,
}

/// A draft just written, and the standup that saving it will keep
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftedStandup {
    pub id: StandupId,
    pub draft: StandupDraft,
    pub period: StandupPeriod,
}

/// A standup the user edited and saved. Later drafts leave out what it
/// reported as done.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedStandup {
    pub id: StandupId,
    pub text: String,
    pub saved_at: Timestamp,
    /// `None` when it was drafted before periods were kept, or its draft was
    /// dropped before it was saved
    pub period: Option<StandupPeriod>,
}

/// An earlier meeting that a draft can report from
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StandupStart {
    pub meeting_at: Timestamp,
    /// Where the report starts: at the end of what that standup covered, or
    /// at the meeting when no standup was saved for it
    pub from: Timestamp,
    /// The user saved a standup for it
    pub held: bool,
}

/// How far back a source's finished work and messages are loaded
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoadedDays {
    pub source: String,
    pub days: u32,
}

/// What the next standup covers unless the user picks something else
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StandupPlan {
    pub period: StandupPeriod,
    /// Earlier meetings to report from instead, latest first
    pub starts: Vec<StandupStart>,
    /// The time zone of the standup schedule, by its IANA name
    pub time_zone: String,
    pub loaded: Vec<LoadedDays>,
    /// The standup already saved for this meeting or a later one
    pub saved: Option<SavedStandup>,
}

/// What the next standup covers, and the one already saved for it, if any
///
/// # Errors
///
/// Fails when the app is not set up or the standups cannot be read.
#[get("/api/standup/plan")]
pub async fn standup_plan() -> Result<StandupPlan, ServerFnError> {
    backend::shared()
        .await
        .standup_plan()
        .await
        .map_err(backend::failed("standup_plan"))
}

/// Drafts a standup update for `period` from the inbox with the configured CLI
///
/// # Errors
///
/// Fails when the app is not set up, the period is empty, or the CLI does not
/// return a reply.
#[post("/api/standup")]
pub async fn draft_standup(period: StandupPeriod) -> Result<DraftedStandup, ServerFnError> {
    backend::shared()
        .await
        .draft_standup(period)
        .await
        .map_err(backend::failed("draft_standup"))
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
