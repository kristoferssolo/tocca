use crate::{
    api::{Inbox, NoteAdded, SourceStatus},
    backend::{ApiError, Backend, Live},
    domain::{Action, LinkType, NewRelation, NoteId, ReviewerOptions, ThreadId, TicketKey},
    fixtures,
    store::Source,
    sync::{self, InboxSnapshot, PollConfig, SyncService},
};
use jiff::Timestamp;
use std::{
    path::Path,
    sync::{Arc, PoisonError},
};

/// Sources in the order the UI lists them
const SOURCES: [Source; 3] = [Source::Jira, Source::GitHub, Source::Slack];

impl Backend {
    pub(super) fn live(&self) -> Result<&Live, ApiError> {
        match self {
            Self::Live(live) => Ok(live),
            Self::Unavailable { setup, .. } => Err(ApiError::Unavailable(setup.join("; "))),
            Self::Fixtures => Err(ApiError::Fixtures),
        }
    }

    /// See [`Inbox::generation`]
    #[must_use]
    pub const fn generation(&self) -> u64 {
        match self {
            Self::Live(live) => live.generation,
            Self::Unavailable { generation, .. } => *generation,
            Self::Fixtures => 0,
        }
    }

    /// The database a live backend uses
    #[must_use]
    pub fn database_path(&self) -> Option<&Path> {
        match self {
            Self::Live(live) => Some(&live.database_path),
            Self::Unavailable { .. } | Self::Fixtures => None,
        }
    }

    #[must_use]
    pub(super) fn start_polling(self, config: PollConfig) -> Self {
        let Self::Live(live) = self else {
            return self;
        };
        *live.polling.lock().unwrap_or_else(PoisonError::into_inner) =
            Some(live.service.start_polling(config));
        Self::Live(live)
    }

    /// Stops background polling and waits for a refresh already running to
    /// finish, so it cannot write to the store after a replacement reads it
    pub(super) async fn finish_polling(&self) {
        let Self::Live(live) = self else {
            return;
        };
        let handle = live
            .polling
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(handle) = handle {
            handle.stop().await;
        }
    }

    /// Stops background polling; a refresh already running finishes
    pub(super) fn stop_polling(&self) {
        if let Self::Live(live) = self {
            live.polling
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
        }
    }

    /// The current inbox
    #[must_use]
    pub fn inbox(&self) -> Inbox {
        match self {
            Self::Live(live) => live.inbox(&live.service.snapshot()),
            Self::Unavailable {
                setup,
                needs_config,
                generation,
            } => Inbox {
                setup: setup.clone(),
                needs_config: *needs_config,
                generation: *generation,
                ..Inbox::default()
            },
            Self::Fixtures => Inbox {
                threads: fixtures::threads(Timestamp::now())
                    .unwrap_or_default()
                    .into_iter()
                    .map(Arc::new)
                    .collect(),
                fixtures: true,
                mention_names: vec![fixtures::my_name()],
                ..Inbox::default()
            },
        }
    }

    /// Waits for an inbox newer than `since`. Returns `None` for non-live
    /// backends or when the sync service shuts down; [`crate::backend::Shared::next_change`]
    /// also wakes when a newer backend replaces this one.
    pub(super) async fn wait_for_next_change(&self, since: u64) -> Option<Inbox> {
        let Self::Live(live) = self else {
            return None;
        };
        live.service
            .wait_for_change(since)
            .await
            .map(|snapshot| live.inbox(&snapshot))
    }

    /// Fetches every configured source now
    ///
    /// # Errors
    ///
    /// Fails without a live backend or when the store cannot be written.
    pub async fn refresh(&self) -> Result<Inbox, ApiError> {
        let live = self.live()?;
        let report = live.service.refresh().await?;
        Ok(live.inbox(&report.snapshot))
    }

    pub(super) async fn change(
        &self,
        run: impl AsyncFnOnce(&SyncService) -> sync::Result<Arc<InboxSnapshot>>,
    ) -> Result<Inbox, ApiError> {
        let live = self.live()?;
        let snapshot = run(&live.service).await?;
        Ok(live.inbox(&snapshot))
    }

    /// Saves a note on `thread`, or as a thread of its own
    ///
    /// # Errors
    ///
    /// Fails for blank text, without a live backend, or when the note cannot
    /// be saved.
    pub async fn add_note(
        &self,
        thread: Option<&ThreadId>,
        text: &str,
    ) -> Result<NoteAdded, ApiError> {
        let text = note_text(text)?;
        let live = self.live()?;
        let note = live.service.add_note(thread, text).await?;
        Ok(NoteAdded {
            note,
            inbox: live.inbox(&live.service.snapshot()),
        })
    }

    /// Replaces the text of note `id`
    ///
    /// # Errors
    ///
    /// Fails for blank text, a missing note, without a live backend, or when
    /// the note cannot be saved.
    pub async fn edit_note(&self, id: &NoteId, text: &str) -> Result<Inbox, ApiError> {
        let text = note_text(text)?;
        let live = self.live()?;
        live.service
            .edit_note(id, text)
            .await?
            .ok_or(ApiError::NoteNotFound)?;
        Ok(live.inbox(&live.service.snapshot()))
    }

    /// Deletes note `id`
    ///
    /// # Errors
    ///
    /// Fails for a missing note, without a live backend, or when the note
    /// cannot be deleted.
    pub async fn delete_note(&self, id: &NoteId) -> Result<Inbox, ApiError> {
        let live = self.live()?;
        if !live.service.delete_note(id).await? {
            return Err(ApiError::NoteNotFound);
        }
        Ok(live.inbox(&live.service.snapshot()))
    }

    /// Runs a one-click fix against its source
    ///
    /// # Errors
    ///
    /// Fails without a live backend, when the source is not configured, or
    /// when the source rejects the change.
    pub async fn perform_action(&self, action: &Action) -> Result<Inbox, ApiError> {
        let live = self.live()?;
        let outcome = live.service.perform_action(action).await?;
        Ok(live.inbox(&outcome.snapshot))
    }

    /// Who can review pull requests of `repo`
    ///
    /// # Errors
    ///
    /// Fails without GitHub, or when GitHub does not answer.
    pub async fn reviewer_options(&self, repo: &str) -> Result<ReviewerOptions, ApiError> {
        if matches!(self, Self::Fixtures) {
            return Ok(fixtures::reviewer_options());
        }
        Ok(self.live()?.service.reviewer_options(repo).await?)
    }

    /// The Jira site's issue link types
    ///
    /// # Errors
    ///
    /// Fails without a live backend or Jira, or when Jira does not answer.
    pub async fn jira_link_types(&self) -> Result<Vec<LinkType>, ApiError> {
        Ok(self.live()?.service.jira_link_types().await?)
    }

    /// Adds `relation` from ticket `key` to `other` in Jira, then refreshes
    /// Jira
    ///
    /// # Errors
    ///
    /// Fails without a live backend or Jira, when `other` is `key`, or when
    /// Jira refuses.
    pub async fn add_relation(
        &self,
        key: &TicketKey,
        relation: &NewRelation,
        other: &TicketKey,
    ) -> Result<Inbox, ApiError> {
        // Keys from a client are not validated on decoding, and they end up
        // in request paths.
        for ticket in [key, other] {
            if TicketKey::parse(ticket.as_str()).as_ref() != Some(ticket) {
                return Err(ApiError::InvalidTicketKey(ticket.to_string()));
            }
        }
        self.change(async |sync| sync.add_relation(key, relation, other).await)
            .await
    }

    /// Adds the ticket `key`, as the user typed it, to the work item
    /// `thread`. With `link`, also links the item's ticket to it in Jira.
    ///
    /// # Errors
    ///
    /// Fails for a key that does not parse, without a live backend or Jira,
    /// when the work item is gone or already has the ticket, or when Jira
    /// does not return the ticket or refuses the link.
    pub async fn add_ticket(
        &self,
        thread: &ThreadId,
        key: &str,
        link: bool,
    ) -> Result<Inbox, ApiError> {
        // The key ends up in JQL and request paths
        let key = key.trim();
        let parsed = TicketKey::parse(&key.to_ascii_uppercase())
            .ok_or_else(|| ApiError::InvalidTicketKey(key.to_owned()))?;
        self.change(async |sync| sync.add_ticket(thread, &parsed, link).await)
            .await
    }
}

fn note_text(text: &str) -> Result<&str, ApiError> {
    let text = text.trim();
    if text.is_empty() {
        return Err(ApiError::BlankNote);
    }
    Ok(text)
}

impl Live {
    pub(super) fn inbox(&self, snapshot: &InboxSnapshot) -> Inbox {
        let sources = SOURCES
            .into_iter()
            .zip(self.configured)
            .map(|(source, configured)| {
                let state = snapshot.sync_states.get(&source);
                SourceStatus {
                    name: source_name(source).to_owned(),
                    configured,
                    last_synced_at: state.and_then(|state| state.last_synced_at),
                    last_error: state.and_then(|state| state.last_error.clone()),
                }
            })
            .collect();
        Inbox {
            generation: self.generation,
            revision: snapshot.revision,
            threads: Arc::clone(&snapshot.threads),
            sources,
            setup: self.setup.clone(),
            needs_config: false,
            fixtures: false,
            mention_names: self.mention_names.clone(),
        }
    }
}

pub const fn source_name(source: Source) -> &'static str {
    match source {
        Source::Jira => "Jira",
        Source::GitHub => "GitHub",
        Source::Slack => "Slack",
    }
}
