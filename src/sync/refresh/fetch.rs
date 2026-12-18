use crate::{
    domain::{Context, TicketKey},
    failure::FailureKind,
    store::Source,
    sync::{
        SourceOutcome,
        error::SourceError,
        source::{ErasedContextSource, ErasedTicketFetcher, SourceFetch},
        state::AppliedSourceUpdate,
    },
};
use dioxus::logger::tracing::{debug, error, info, warn};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{task::JoinSet, time};

/// A source fetch this slow is logged even when it succeeds
const SLOW_FETCH: Duration = Duration::from_secs(10);

/// Saving a refresh this slow is logged
const SLOW_SAVE: Duration = Duration::from_secs(1);

/// The tickets the user added by hand and what reads them
pub(super) type AddedTickets = (Arc<dyn ErasedTicketFetcher>, Vec<TicketKey>);

/// Each source's fetch result, and how long each fetch took
pub(super) type Fetched = (
    Vec<(Source, std::result::Result<SourceFetch, SourceError>)>,
    HashMap<Source, Duration>,
);

/// Logs that `source` could not be fetched, by kind of failure only
pub(super) fn log_failed_fetch(source: Source, error: &SourceError, elapsed: Option<Duration>) {
    let kind = error.kind();
    let elapsed_ms = elapsed.map(|elapsed| elapsed.as_millis());
    let retry_after_s = error.retry_after().map(|delay| delay.as_secs());
    if kind == FailureKind::Internal {
        error!(source = %source, failure = %kind, elapsed_ms, "Source sync failed");
    } else {
        warn!(
            source = %source,
            failure = %kind,
            elapsed_ms,
            retry_after_s,
            "Source sync failed"
        );
    }
}

/// Logs a refresh that was saved, and each source it fetched, at debug level
/// unless a fetch or the save was slow
pub(super) fn log_saved_refresh(
    outcomes: &BTreeMap<Source, SourceOutcome>,
    updates: &[AppliedSourceUpdate],
    elapsed: &HashMap<Source, Duration>,
    fetch_elapsed: Duration,
    save_elapsed: Duration,
) {
    let failed = outcomes
        .values()
        .filter(|outcome| matches!(outcome, SourceOutcome::Failed { .. }))
        .count();
    debug!(
        sources = outcomes.len(),
        failed,
        fetch_ms = fetch_elapsed.as_millis(),
        save_ms = save_elapsed.as_millis(),
        "Refresh finished"
    );
    if save_elapsed >= SLOW_SAVE {
        info!(
            sources = outcomes.len(),
            save_ms = save_elapsed.as_millis(),
            "Saving a refresh was slow"
        );
    }
    for update in updates {
        let AppliedSourceUpdate::Succeeded {
            source, contexts, ..
        } = update
        else {
            continue;
        };
        let Some(SourceOutcome::Succeeded {
            context_count,
            shared_pr_count,
        }) = outcomes.get(source)
        else {
            continue;
        };
        let elapsed = elapsed.get(source).copied().unwrap_or_default();
        let changed = contexts.is_some();
        debug!(
            source = %source,
            elapsed_ms = elapsed.as_millis(),
            contexts = context_count,
            shared_prs = shared_pr_count,
            changed,
            "Source synced"
        );
        if elapsed >= SLOW_FETCH {
            info!(
                source = %source,
                elapsed_ms = elapsed.as_millis(),
                contexts = context_count,
                "Source sync was slow"
            );
        }
    }
}

pub(super) async fn fetch_sources_concurrently(
    adapters: Vec<Arc<dyn ErasedContextSource>>,
    mut added: Option<AddedTickets>,
    timeout: Duration,
) -> Fetched {
    let started = Instant::now();
    let mut join_set = JoinSet::new();
    let mut task_sources = HashMap::with_capacity(adapters.len());
    let mut elapsed = HashMap::with_capacity(adapters.len());

    for adapter in adapters {
        let source = adapter.source();
        let added = if source == Source::Jira {
            added.take()
        } else {
            None
        };
        let handle = join_set.spawn(async move {
            let outcome = time::timeout(timeout, fetch_with_added(&*adapter, added))
                .await
                .unwrap_or_else(|_| Err(SourceError::timeout(source, timeout)));
            (source, outcome, started.elapsed())
        });
        task_sources.insert(handle.id(), source);
    }

    let mut fetched = Vec::with_capacity(task_sources.len());
    // Drain all source fetches before persisting to SQLite so no per-source
    // timeout timers remain active across blocking database worker hops.
    while let Some(joined) = join_set.join_next().await {
        let entry = match joined {
            Ok((source, result, took)) => {
                elapsed.insert(source, took);
                (source, result)
            }
            Err(join_error) => {
                let Some(source) = task_sources.remove(&join_error.id()) else {
                    continue;
                };
                elapsed.insert(source, started.elapsed());
                (
                    source,
                    Err(
                        SourceError::new(format!("{source} refresh task failed: {join_error}"))
                            .with_kind(FailureKind::Internal),
                    ),
                )
            }
        };
        fetched.push(entry);
    }
    (fetched, elapsed)
}

/// Fetches `adapter`, then the tickets in `added` it did not return. Either
/// failing fails the whole fetch, so the cached tickets stay.
async fn fetch_with_added(
    adapter: &dyn ErasedContextSource,
    added: Option<AddedTickets>,
) -> std::result::Result<SourceFetch, SourceError> {
    let mut fetch = adapter.fetch().await?;
    let Some((fetcher, mut keys)) = added else {
        return Ok(fetch);
    };
    let fetched_keys = fetch
        .contexts
        .iter()
        .filter_map(|context| match context {
            Context::Ticket(ticket) => Some(&ticket.key),
            _ => None,
        })
        .collect::<HashSet<_>>();
    keys.retain(|key| !fetched_keys.contains(key));
    if !keys.is_empty() {
        let tickets = fetcher.fetch_tickets(&keys).await?;
        fetch
            .contexts
            .extend(tickets.into_iter().map(Context::Ticket));
    }
    Ok(fetch)
}
