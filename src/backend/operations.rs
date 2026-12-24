use crate::{
    api::{
        DraftedStandup, Inbox, NoteAdded, SavedStandup, SourceStatus, StandupId, StandupPeriod,
        StandupPlan,
    },
    backend::{ApiError, Backend, Live, standup},
    domain::{Action, Context, ContextStatus, LinkType, NewRelation, NoteId, ThreadId, TicketKey},
    fixtures,
    store::Source,
    sync::{InboxSnapshot, PollConfig, SyncError},
};
use jiff::Timestamp;
use std::{
    path::Path,
    sync::{Arc, PoisonError},
};

/// Sources in the order the UI lists them
const SOURCES: [Source; 3] = [Source::Jira, Source::GitHub, Source::Slack];

impl Backend {
    fn live(&self) -> Result<&Live, ApiError> {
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
    /// backends or when the sync service shuts down; [`super::Shared::next_change`]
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

    /// Hides `thread` until `until`
    ///
    /// # Errors
    ///
    /// Fails without a live backend or when the mark cannot be saved.
    pub async fn snooze(&self, thread: &ThreadId, until: Timestamp) -> Result<Inbox, ApiError> {
        let live = self.live()?;
        let snapshot = live.service.snooze(thread, until).await?;
        Ok(live.inbox(&snapshot))
    }

    /// Settles `thread`
    ///
    /// # Errors
    ///
    /// Fails without a live backend or when the mark cannot be saved.
    pub async fn settle(&self, thread: &ThreadId) -> Result<Inbox, ApiError> {
        let live = self.live()?;
        let snapshot = live.service.settle(thread).await?;
        Ok(live.inbox(&snapshot))
    }

    /// Puts `thread` in Waiting until `remind_at`, or without a deadline
    ///
    /// # Errors
    ///
    /// Fails without a live backend, when the thread is gone, or when the
    /// wait cannot be saved.
    pub async fn wait(
        &self,
        thread: &ThreadId,
        remind_at: Option<Timestamp>,
    ) -> Result<Inbox, ApiError> {
        let live = self.live()?;
        let snapshot = live.service.wait(thread, remind_at).await?;
        Ok(live.inbox(&snapshot))
    }

    /// Removes the snooze, settle, or waiting mark of `thread`
    ///
    /// # Errors
    ///
    /// Fails without a live backend or when the mark cannot be removed.
    pub async fn clear_mark(&self, thread: &ThreadId) -> Result<Inbox, ApiError> {
        let live = self.live()?;
        let snapshot = live.service.clear_mark(thread).await?;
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

    /// Sets or clears the hand-set status of the context with `context_key`
    ///
    /// # Errors
    ///
    /// Fails without a live backend, for a context that is gone, or when the
    /// status cannot be saved.
    pub async fn set_context_status(
        &self,
        context_key: &str,
        status: Option<ContextStatus>,
    ) -> Result<Inbox, ApiError> {
        let live = self.live()?;
        let snapshot = live.service.set_context_status(context_key, status).await?;
        Ok(live.inbox(&snapshot))
    }

    /// Takes up `thread`, moving its to-do tickets in Jira first
    ///
    /// # Errors
    ///
    /// Fails without a live backend, for a thread that is gone, when Jira
    /// rejects the move, or when a status cannot be saved.
    pub async fn start(&self, thread: &ThreadId) -> Result<Inbox, ApiError> {
        let live = self.live()?;
        let snapshot = live.service.start(thread).await?;
        Ok(live.inbox(&snapshot))
    }

    /// The image attachment `id` as a `data:` URL. Only an image that a
    /// ticket in the inbox shows in place can be asked for.
    ///
    /// # Errors
    ///
    /// Fails without a live backend or Jira, for any other attachment, or
    /// when Jira does not send it.
    pub async fn jira_attachment(&self, id: &str) -> Result<String, ApiError> {
        let live = self.live()?;
        let images = live
            .attachments
            .as_ref()
            .ok_or(ApiError::JiraNotConfigured)?;
        let snapshot = live.service.snapshot();
        let attachment = snapshot
            .threads
            .iter()
            .flat_map(|thread| &thread.contexts)
            .filter_map(|context| match &context.context {
                Context::Ticket(ticket) => Some(&ticket.discussion.attachments),
                _ => None,
            })
            .flatten()
            .find(|attachment| attachment.id == id && attachment.shows_inline())
            .ok_or_else(|| ApiError::UnknownAttachment(id.to_owned()))?;
        images
            .data_url(attachment)
            .await
            .map_err(ApiError::Attachment)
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
        let live = self.live()?;
        let snapshot = live.service.add_relation(key, relation, other).await?;
        Ok(live.inbox(&snapshot))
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
        let live = self.live()?;
        let snapshot = live.service.add_ticket(thread, &parsed, link).await?;
        Ok(live.inbox(&snapshot))
    }

    /// Moves the context with `context_key` into the work item `thread`, or
    /// into a work item of its own for `None`
    ///
    /// # Errors
    ///
    /// Fails without a live backend, when the context or work item is gone,
    /// or when the placement cannot be saved.
    pub async fn move_context(
        &self,
        context_key: &str,
        thread: Option<&ThreadId>,
    ) -> Result<Inbox, ApiError> {
        let live = self.live()?;
        let snapshot = live.service.move_context(context_key, thread).await?;
        Ok(live.inbox(&snapshot))
    }

    /// Takes back how the user placed the context with `context_key`
    ///
    /// # Errors
    ///
    /// Fails without a live backend or when the placement cannot be removed.
    pub async fn clear_placement(&self, context_key: &str) -> Result<Inbox, ApiError> {
        let live = self.live()?;
        let snapshot = live.service.clear_placement(context_key).await?;
        Ok(live.inbox(&snapshot))
    }

    /// Marks each context in `seen` read through the activity the user saw
    ///
    /// # Errors
    ///
    /// Fails without a live backend or when the reads cannot be saved.
    pub async fn mark_read(&self, seen: &[(String, Option<Timestamp>)]) -> Result<Inbox, ApiError> {
        let live = self.live()?;
        let snapshot = live.service.mark_read(seen).await?;
        Ok(live.inbox(&snapshot))
    }

    /// Marks the contexts with `context_keys` unread
    ///
    /// # Errors
    ///
    /// Fails without a live backend or when the marks cannot be saved.
    pub async fn mark_unread(&self, context_keys: &[String]) -> Result<Inbox, ApiError> {
        let live = self.live()?;
        let snapshot = live.service.mark_unread(context_keys).await?;
        Ok(live.inbox(&snapshot))
    }

    /// What the next standup covers, and the one already saved for it, if any
    ///
    /// # Errors
    ///
    /// Fails without a live backend or when the standups cannot be read.
    pub async fn standup_plan(&self) -> Result<StandupPlan, ApiError> {
        let live = self.live()?;
        let held = live.store.held_standups().await.map_err(SyncError::from)?;
        let last = live.store.load_standup().await.map_err(SyncError::from)?;
        Ok(standup::plan(
            &live.standup,
            live.loaded.clone(),
            &held,
            last,
            Timestamp::now(),
        )?)
    }

    /// Drafts a standup for `period` from the inbox and records what it
    /// reports as done
    ///
    /// # Errors
    ///
    /// Fails without a live backend, for an empty period, or when the CLI
    /// does not reply.
    pub async fn draft_standup(&self, period: StandupPeriod) -> Result<DraftedStandup, ApiError> {
        let live = self.live()?;
        let cli = standup::cli(&live.standup);
        let snapshot = live.service.snapshot();
        let saved = live
            .store
            .standup_reports()
            .await
            .map_err(SyncError::from)?;
        let now = Timestamp::now();
        let (draft, reports) = standup::draft(
            &snapshot.threads,
            &live.standup.prompt,
            saved,
            period,
            now,
            |prompt| async move { cli.run(&prompt).await },
        )
        .await?;
        let id = live
            .store
            .record_standup_draft(now, period, reports.iter())
            .await
            .map_err(SyncError::from)?;
        Ok(DraftedStandup { id, draft, period })
    }

    /// Saves `text` as the standup drafted as `id`, keeping the ones saved
    /// before. Later drafts then leave out what it reported as done.
    ///
    /// # Errors
    ///
    /// Fails for blank text, without a live backend, or when the standup
    /// cannot be saved.
    pub async fn save_standup(&self, id: StandupId, text: &str) -> Result<SavedStandup, ApiError> {
        let live = self.live()?;
        let text = text.trim();
        if text.is_empty() {
            return Err(ApiError::BlankStandup);
        }
        let saved = live.store.save_standup(id, text, Timestamp::now()).await;
        Ok(saved.map_err(SyncError::from)?)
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
            .map(|source| {
                let state = snapshot.sync_states.get(&source);
                SourceStatus {
                    name: source_name(source).to_owned(),
                    configured: self.service.is_source_configured(source),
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
