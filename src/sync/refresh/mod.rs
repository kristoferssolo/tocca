mod fetch;
#[cfg(test)]
mod tests;

use crate::{
    domain::ContextMark,
    store::{Source, SourceSyncWrite, StoreError},
    sync::{
        RefreshReport, SourceOutcome, SyncServiceInner,
        error::{Result, SourceError, SyncError},
        refresh::fetch::{fetch_sources_concurrently, log_failed_fetch, log_saved_refresh},
        source::SourceFetch,
        start::FetchedMoves,
        state::AppliedSourceUpdate,
    },
};
use dioxus::logger::tracing::{debug, error};
use jiff::Timestamp;
use std::{
    collections::BTreeMap,
    sync::{Arc, PoisonError},
    time::Instant,
};
use tokio::{spawn, sync::watch};

pub(super) type RefreshResult = std::result::Result<RefreshReport, Arc<StoreError>>;

pub(super) enum RefreshSlot {
    Idle,
    Running(watch::Receiver<Option<RefreshResult>>),
}

struct SlotResetGuard {
    inner: Arc<SyncServiceInner>,
}

impl Drop for SlotResetGuard {
    fn drop(&mut self) {
        let mut slot = self
            .inner
            .refresh_slot
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *slot = RefreshSlot::Idle;
    }
}

impl SyncServiceInner {
    /// Coalesced full refresh across all configured sources
    ///
    /// If a full refresh is already in flight, this caller waits for that run
    /// and receives its [`RefreshReport`] without launching a second fetch.
    pub(super) async fn refresh_all_coalesced(self: &Arc<Self>) -> Result<RefreshReport> {
        let rx = {
            let mut slot = self
                .refresh_slot
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            match &*slot {
                RefreshSlot::Running(existing) => {
                    debug!("Waiting for the refresh already running");
                    existing.clone()
                }
                RefreshSlot::Idle => {
                    let (tx, rx) = watch::channel(None);
                    *slot = RefreshSlot::Running(rx.clone());
                    drop(slot);

                    let inner = Arc::clone(self);
                    spawn(async move {
                        let reset_guard = SlotResetGuard {
                            inner: Arc::clone(&inner),
                        };
                        let all_sources = inner.sources.keys().copied().collect::<Vec<_>>();
                        let result = inner.execute_refresh(&all_sources).await;
                        // Reset the slot before waking waiters so a subsequent
                        // refresh starts a fresh run instead of seeing this one.
                        drop(reset_guard);
                        let _ = tx.send(Some(result));
                    });
                    rx
                }
            }
        };

        wait_for_refresh(rx).await
    }

    /// Refresh a specific subset of sources without coalescing into an earlier run
    ///
    /// Acquires `refresh_lock` so two refreshes never overlap, guaranteeing
    /// that a post-action refresh observes state after the action finished.
    pub(super) async fn refresh_selected(&self, sources: &[Source]) -> Result<RefreshReport> {
        self.execute_refresh(sources)
            .await
            .map_err(SyncError::Store)
    }

    async fn execute_refresh(&self, target_sources: &[Source]) -> RefreshResult {
        let _refresh_guard = self.refresh_lock.lock().await;

        let adapters = target_sources
            .iter()
            .filter_map(|source| self.sources.get(source).map(Arc::clone))
            .collect::<Vec<_>>();

        if adapters.is_empty() {
            return Ok(RefreshReport {
                outcomes: BTreeMap::new(),
                snapshot: self.current_snapshot(),
            });
        }

        let added = self
            .ticket_fetcher
            .as_ref()
            .filter(|_| target_sources.contains(&Source::Jira))
            .map(|fetcher| {
                let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                (Arc::clone(fetcher), state.added_ticket_keys())
            })
            .filter(|(_, keys)| !keys.is_empty());
        let started = Instant::now();
        let (fetched, elapsed) =
            fetch_sources_concurrently(adapters, added, self.source_timeout).await;
        let fetch_elapsed = started.elapsed();
        for (source, result) in &fetched {
            if let Err(error) = result {
                log_failed_fetch(*source, error, elapsed.get(source).copied());
            }
        }
        let RefreshPlan {
            outcomes,
            updates,
            carried_marks,
            moves,
        } = self.plan_refresh_updates(fetched);

        let shared_pairs_per_update = updates
            .iter()
            .map(|update| match update {
                AppliedSourceUpdate::Succeeded { shared_prs, .. } => shared_prs
                    .iter()
                    .map(|pr| (pr.repo.as_str(), pr.number))
                    .collect(),
                AppliedSourceUpdate::Failed { .. } => Vec::new(),
            })
            .collect::<Vec<_>>();
        let writes = updates
            .iter()
            .zip(&shared_pairs_per_update)
            .map(|(update, shared_pairs)| match update {
                AppliedSourceUpdate::Succeeded {
                    source,
                    contexts,
                    synced_at,
                    ..
                } => SourceSyncWrite::Succeeded {
                    source: *source,
                    contexts: contexts.as_deref(),
                    shared_prs: shared_pairs,
                    synced_at: *synced_at,
                },
                AppliedSourceUpdate::Failed { source, error } => SourceSyncWrite::Failed {
                    source: *source,
                    error: error.as_str(),
                },
            })
            .collect::<Vec<_>>();

        let save_started = Instant::now();
        if let Err(error) = self.save_refresh(&carried_marks, &writes).await {
            error!(
                sources = writes.len(),
                store_error = %error.category(),
                "Could not save a refresh; the inbox keeps what it showed"
            );
            return Err(Arc::new(error));
        }
        log_saved_refresh(
            &outcomes,
            &updates,
            &elapsed,
            fetch_elapsed,
            save_started.elapsed(),
        );

        let snapshot = self.mutate_and_rebuild(|inputs| {
            for (key, mark) in carried_marks {
                inputs.set_context_mark(key, mark);
            }
            inputs.apply_refresh_updates(updates);
        });
        if let Some((moves, at)) = moves {
            self.ticket_moves
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .observe(moves, at);
        }

        Ok(RefreshReport { outcomes, snapshot })
    }

    async fn save_refresh(
        &self,
        carried_marks: &[(String, ContextMark)],
        writes: &[SourceSyncWrite<'_>],
    ) -> std::result::Result<(), StoreError> {
        // Saved first: once the batch replaces merged DM rows, nothing is left
        // to carry their answers over from
        self.store.set_context_marks(carried_marks).await?;
        self.store.save_refresh_batch(writes).await
    }

    /// Compare incoming batches against the in-memory cache so unchanged
    /// sources skip JSON serialization and `DELETE`+`INSERT` in `SQLite`,
    /// find the statuses that merged DM rows about to be replaced carry
    /// over, and find the user's tickets that left to do or returned to it.
    fn plan_refresh_updates(
        &self,
        fetched: Vec<(Source, std::result::Result<SourceFetch, SourceError>)>,
    ) -> RefreshPlan {
        let mut outcomes = BTreeMap::new();
        let mut updates = Vec::with_capacity(fetched.len());
        let mut carried_marks = Vec::new();
        let mut moves = None;
        let mut key_buf = String::new();
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        for (source, result) in fetched {
            match result {
                Ok(fetch) => {
                    let synced_at = (self.clock)();
                    let context_count = fetch.contexts.len();
                    let shared_pr_count = fetch.shared_prs.len();
                    let changed = !state.contexts_match(source, &fetch.contexts);
                    if source == Source::Jira {
                        let (left, returned) = if changed {
                            (
                                state.tickets_left_to_do(&fetch.contexts),
                                state.tickets_returned_to_do(&fetch.contexts),
                            )
                        } else {
                            (Vec::new(), Vec::new())
                        };
                        let ended = self
                            .ticket_moves
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .ended_by_tocca(&fetch.contexts);
                        let fetched = FetchedMoves {
                            left,
                            returned,
                            ended,
                        };
                        moves = Some((fetched, synced_at));
                    }
                    let changed_contexts = changed.then_some(fetch.contexts);
                    if source == Source::Slack
                        && let Some(contexts) = &changed_contexts
                    {
                        carried_marks.extend(state.merged_dm_marks(contexts));
                    }
                    let new_shared_prs = fetch
                        .shared_prs
                        .into_iter()
                        .filter(|pr| !state.is_pr_shared(&pr.repo, pr.number, &mut key_buf))
                        .collect();

                    outcomes.insert(
                        source,
                        SourceOutcome::Succeeded {
                            context_count,
                            shared_pr_count,
                        },
                    );
                    updates.push(AppliedSourceUpdate::Succeeded {
                        source,
                        contexts: changed_contexts,
                        shared_prs: new_shared_prs,
                        synced_at,
                    });
                }
                Err(error) => {
                    let message = error.message().to_owned();
                    outcomes.insert(
                        source,
                        SourceOutcome::Failed {
                            error: message.clone(),
                            retry_after: error.retry_after(),
                        },
                    );
                    updates.push(AppliedSourceUpdate::Failed {
                        source,
                        error: message,
                    });
                }
            }
        }
        drop(state);
        RefreshPlan {
            outcomes,
            updates,
            carried_marks,
            moves,
        }
    }
}

/// What a refresh writes and applies
struct RefreshPlan {
    outcomes: BTreeMap<Source, SourceOutcome>,
    updates: Vec<AppliedSourceUpdate>,
    /// Statuses carried over from merged DM rows the refresh replaces
    carried_marks: Vec<(String, ContextMark)>,
    /// The moves a Jira fetch shows and when it was fetched
    moves: Option<(FetchedMoves, Timestamp)>,
}

async fn wait_for_refresh(mut rx: watch::Receiver<Option<RefreshResult>>) -> Result<RefreshReport> {
    loop {
        let value = rx.borrow_and_update().clone();
        if let Some(result) = value {
            return result.map_err(SyncError::Store);
        }
        rx.changed().await.map_err(|_| SyncError::RefreshAborted)?;
    }
}
