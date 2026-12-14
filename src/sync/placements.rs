//! Contexts the user places by hand: tickets added to a work item, contexts
//! moved between work items, and moves taken back.

use crate::{
    domain::{Context, Placement, RELATES, ThreadId, TicketKey},
    store::Source,
    sync::{
        SyncService,
        error::{Result, SyncError},
        state::InboxSnapshot,
    },
};
use std::{slice, sync::Arc};

impl SyncService {
    /// Adds the ticket `key` to the work item `target`, whoever it is
    /// assigned to. A ticket that has a work item of its own brings that
    /// whole item along. With `link`, also links the item's ticket to `key`
    /// in Jira with the [`RELATES`] type.
    ///
    /// The ticket is read from Jira first, so nothing changes when it is
    /// missing, hidden, or Jira refuses the link.
    ///
    /// # Errors
    ///
    /// [`SyncError::UnknownThread`] when the work item is gone,
    /// [`SyncError::AlreadyInItem`] when the ticket is already there,
    /// [`SyncError::NoTicketToLink`] for a link from an item without a ticket,
    /// [`SyncError::SourceNotConfigured`] without Jira,
    /// [`SyncError::TicketUnavailable`] when Jira does not return the ticket,
    /// [`SyncError::ActionFailed`] when Jira fails or times out, or
    /// [`SyncError::Store`] when the placement cannot be saved.
    pub async fn add_ticket(
        &self,
        target: &ThreadId,
        key: &TicketKey,
        link: bool,
    ) -> Result<Arc<InboxSnapshot>> {
        let _mutation = self.inner.mutation_lock.lock().await;
        let current = self.snapshot();
        let Some(thread) = current.threads.iter().find(|thread| thread.id == *target) else {
            return Err(SyncError::UnknownThread(target.clone()));
        };
        let already_there = thread
            .contexts
            .iter()
            .any(|entry| matches!(&entry.context, Context::Ticket(ticket) if ticket.key == *key));
        if already_there {
            return Err(SyncError::AlreadyInItem(key.clone()));
        }
        let link_from = if link {
            Some(thread.ticket_key().ok_or(SyncError::NoTicketToLink)?)
        } else {
            None
        };
        let fetcher = self
            .inner
            .ticket_fetcher
            .as_ref()
            .map(Arc::clone)
            .ok_or(SyncError::SourceNotConfigured(Source::Jira))?;
        let ticket = self
            .call_jira(fetcher.fetch_tickets(slice::from_ref(key)))
            .await?
            .into_iter()
            .find(|ticket| ticket.key == *key)
            .ok_or_else(|| SyncError::TicketUnavailable(format!("Jira did not return {key}")))?;
        if let Some(reason) = ticket.unavailable {
            return Err(SyncError::TicketUnavailable(reason));
        }
        if let Some(from) = link_from {
            let linker = self.linker()?;
            self.call_jira(linker.link_tickets(&from, key, RELATES))
                .await?;
        }

        let context_key = format!("ticket:{key}");
        let placement = Placement {
            target: Some(target.clone()),
            added_at: Some((self.inner.clock)()),
        };
        // Keeps a refresh from replacing the Jira tickets in between
        let _refresh = self.inner.refresh_lock.lock().await;
        let jira = self
            .inner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .jira_contexts_with(&ticket);
        self.inner
            .store
            .add_ticket_placement(&context_key, &placement, &jira)
            .await?;
        Ok(self.inner.mutate_and_rebuild(|inputs| {
            inputs.set_placement(context_key, placement);
            inputs.upsert_ticket(ticket);
        }))
    }

    /// Moves the context `context_key` into the work item `target`, or into
    /// a work item of its own for `None`. A ticket brings its whole work item
    /// along; any other context moves alone.
    ///
    /// # Errors
    ///
    /// [`SyncError::UnknownContext`] or [`SyncError::UnknownThread`] when the
    /// context or the work item is gone, or [`SyncError::Store`] when the
    /// placement cannot be saved.
    pub async fn move_context(
        &self,
        context_key: &str,
        target: Option<&ThreadId>,
    ) -> Result<Arc<InboxSnapshot>> {
        let _mutation = self.inner.mutation_lock.lock().await;
        let current = self.snapshot();
        let Some(from) = current.threads.iter().find(|thread| {
            thread
                .contexts
                .iter()
                .any(|entry| entry.context.has_key(context_key))
        }) else {
            return Err(SyncError::UnknownContext(context_key.to_owned()));
        };
        if let Some(target) = target
            && !current.threads.iter().any(|thread| thread.id == *target)
        {
            return Err(SyncError::UnknownThread(target.clone()));
        }
        let own = ThreadId::from_stored(context_key.to_owned());
        if from.id == *target.unwrap_or(&own) {
            return Ok(current);
        }
        let added_at = self
            .inner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .placement(context_key)
            .and_then(|placement| placement.added_at);
        // A ticket the user did not add has an item of its own unless moved
        if target.is_none() && added_at.is_none() && context_key.starts_with("ticket:") {
            self.inner.store.clear_placement(context_key).await?;
            return Ok(self
                .inner
                .mutate_and_rebuild(|inputs| inputs.remove_placement(context_key)));
        }
        let placement = Placement {
            target: target.cloned(),
            added_at,
        };
        self.inner
            .store
            .set_placement(context_key, &placement)
            .await?;
        Ok(self.inner.mutate_and_rebuild(|inputs| {
            inputs.set_placement(context_key.to_owned(), placement);
        }))
    }

    /// Takes back how the user placed the context `context_key`: a moved
    /// context goes back where tocca groups it, and a ticket the user added
    /// stops being read from Jira and leaves unless it is their own.
    ///
    /// # Errors
    ///
    /// [`SyncError::Store`] when the placement cannot be removed.
    pub async fn clear_placement(&self, context_key: &str) -> Result<Arc<InboxSnapshot>> {
        let _mutation = self.inner.mutation_lock.lock().await;
        if !self.inner.store.clear_placement(context_key).await? {
            return Ok(self.snapshot());
        }
        Ok(self
            .inner
            .mutate_and_rebuild(|inputs| inputs.remove_placement(context_key)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::{Discussion, LinkType, Placed, Relations, StatusCategory, Thread, Ticket},
        store::Store,
        sync::{ContextSource, SourceError, SourceFetch, TicketFetcher, TicketLinker},
    };
    use claims::{assert_err, assert_matches, assert_ok, assert_some};
    use jiff::Timestamp;
    use rstest::rstest;
    use std::{
        future::{Future, ready},
        sync::{
            Mutex,
            atomic::{AtomicUsize, Ordering},
        },
    };
    use tempfile::TempDir;

    fn key(raw: &str) -> TicketKey {
        assert_some!(TicketKey::parse(raw))
    }

    fn ticket(raw: &str, not_mine: bool) -> Ticket {
        Ticket {
            key: key(raw),
            summary: format!("Work on {raw}"),
            status: "In Progress".to_owned(),
            category: StatusCategory::InProgress,
            url: format!("https://jira.example.test/browse/{raw}"),
            updated_at: Timestamp::UNIX_EPOCH,
            discussion: Discussion::default(),
            relations: Relations::default(),
            not_mine,
            unavailable: None,
        }
    }

    /// How the fake Jira answers a read of tickets by key
    #[derive(Clone, Copy)]
    enum Reading {
        /// As someone else's ticket
        Found,
        /// As a placeholder for a key it does not have
        Missing,
        Fails,
    }

    /// Jira with OPS-1 and OPS-2 assigned to the user. It reads any other
    /// key as someone else's ticket and records each link.
    #[derive(Clone)]
    struct FakeJira {
        reading: Reading,
        refuse_links: bool,
        links: Arc<Mutex<Vec<String>>>,
        reads: Arc<AtomicUsize>,
    }

    impl ContextSource for FakeJira {
        fn source(&self) -> Source {
            Source::Jira
        }

        fn fetch(&self) -> impl Future<Output = std::result::Result<SourceFetch, SourceError>> {
            ready(Ok(SourceFetch::contexts(vec![
                Context::Ticket(ticket("OPS-1", false)),
                Context::Ticket(ticket("OPS-2", false)),
            ])))
        }
    }

    impl TicketFetcher for FakeJira {
        fn fetch_tickets(
            &self,
            keys: &[TicketKey],
        ) -> impl Future<Output = std::result::Result<Vec<Ticket>, SourceError>> + Send {
            self.reads.fetch_add(1, Ordering::SeqCst);
            ready(match self.reading {
                Reading::Fails => Err(SourceError::new("Jira is down")),
                Reading::Found => Ok(keys.iter().map(|key| ticket(key.as_str(), true)).collect()),
                Reading::Missing => Ok(keys
                    .iter()
                    .map(|key| Ticket {
                        unavailable: Some(format!("Jira did not return {key}")),
                        ..ticket(key.as_str(), true)
                    })
                    .collect()),
            })
        }
    }

    impl TicketLinker for FakeJira {
        fn link_types(
            &self,
        ) -> impl Future<Output = std::result::Result<Vec<LinkType>, SourceError>> {
            ready(Ok(Vec::new()))
        }

        fn link_tickets(
            &self,
            from: &TicketKey,
            to: &TicketKey,
            link_type: &str,
        ) -> impl Future<Output = std::result::Result<(), SourceError>> {
            if self.refuse_links {
                return ready(Err(SourceError::new("Jira refused the link")));
            }
            self.links
                .lock()
                .expect("lock")
                .push(format!("{from} {to} {link_type}"));
            ready(Ok(()))
        }

        fn set_parent(
            &self,
            _key: &TicketKey,
            _parent: &TicketKey,
        ) -> impl Future<Output = std::result::Result<(), SourceError>> {
            ready(Ok(()))
        }
    }

    struct Setup {
        dir: TempDir,
        store: Store,
        service: SyncService,
        jira: FakeJira,
    }

    async fn service(dir: &TempDir, jira: &FakeJira) -> (Store, SyncService) {
        let store = assert_ok!(Store::open(dir.path().join("tocca.sqlite3")).await);
        let service = assert_ok!(
            SyncService::builder(store.clone())
                .with_clock(|| assert_ok!(Timestamp::from_second(100)))
                .with_source(jira.clone())
                .with_ticket_fetcher(jira.clone())
                .with_ticket_linker(jira.clone())
                .build()
                .await
        );
        (store, service)
    }

    /// A synced service whose Jira reads and links as given
    async fn setup(reading: Reading, refuse_links: bool) -> Setup {
        let dir = assert_ok!(tempfile::tempdir());
        let jira = FakeJira {
            reading,
            refuse_links,
            links: Arc::default(),
            reads: Arc::default(),
        };
        let (store, service) = service(&dir, &jira).await;
        assert_ok!(service.refresh_source(Source::Jira).await);
        Setup {
            dir,
            store,
            service,
            jira,
        }
    }

    fn item(id: &str) -> ThreadId {
        ThreadId::from_stored(id.to_owned())
    }

    /// Each work item's id with the keys of its contexts, sorted
    fn items(snapshot: &InboxSnapshot) -> Vec<(String, Vec<String>)> {
        let mut items = snapshot
            .threads
            .iter()
            .map(|thread: &Arc<Thread>| {
                let mut keys = thread
                    .contexts
                    .iter()
                    .map(|entry| entry.context.key())
                    .collect::<Vec<_>>();
                keys.sort_unstable();
                (thread.id.to_string(), keys)
            })
            .collect::<Vec<_>>();
        items.sort_unstable();
        items
    }

    fn pairs(items: &[(&str, &[&str])]) -> Vec<(String, Vec<String>)> {
        items
            .iter()
            .map(|(id, keys)| {
                (
                    (*id).to_owned(),
                    keys.iter().map(|key| (*key).to_owned()).collect(),
                )
            })
            .collect()
    }

    #[rstest]
    #[case::linked(true, &["OPS-1 OPS-9 Relates"])]
    #[case::not_linked(false, &[])]
    #[tokio::test]
    async fn an_added_ticket_joins_the_item_and_stays_after_a_restart(
        #[case] link: bool,
        #[case] links: &[&str],
    ) {
        let setup = setup(Reading::Found, false).await;

        let snapshot = assert_ok!(
            setup
                .service
                .add_ticket(&item("ticket:OPS-1"), &key("OPS-9"), link)
                .await
        );

        let expected = pairs(&[
            ("ticket:OPS-1", &["ticket:OPS-1", "ticket:OPS-9"]),
            ("ticket:OPS-2", &["ticket:OPS-2"]),
        ]);
        assert_eq!(items(&snapshot), expected);
        assert_eq!(*setup.jira.links.lock().expect("lock"), links);
        let added = assert_some!(
            snapshot
                .threads
                .iter()
                .flat_map(|thread| &thread.contexts)
                .find(|entry| entry.context.has_key("ticket:OPS-9"))
        );
        assert_eq!(added.placed, Some(Placed::Added));

        drop(setup.service);
        let (_, restarted) = service(&setup.dir, &setup.jira).await;
        assert_eq!(items(&restarted.snapshot()), expected);
        let refreshed = assert_ok!(restarted.refresh_source(Source::Jira).await);
        assert_eq!(items(&refreshed.snapshot), expected);
        assert_eq!(setup.jira.reads.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn adding_a_ticket_with_its_own_item_merges_that_item() {
        let setup = setup(Reading::Found, false).await;

        let snapshot = assert_ok!(
            setup
                .service
                .add_ticket(&item("ticket:OPS-1"), &key("OPS-2"), false)
                .await
        );

        assert_eq!(
            items(&snapshot),
            pairs(&[("ticket:OPS-1", &["ticket:OPS-1", "ticket:OPS-2"])])
        );
    }

    #[rstest]
    #[case::missing(Reading::Missing, false, "Jira did not return OPS-9")]
    #[case::jira_fails(Reading::Fails, false, "action against `jira` failed: Jira is down")]
    #[case::link_refused(
        Reading::Found,
        true,
        "action against `jira` failed: Jira refused the link"
    )]
    #[tokio::test]
    async fn a_failed_add_changes_nothing(
        #[case] reading: Reading,
        #[case] refuse_links: bool,
        #[case] message: &str,
    ) {
        let setup = setup(reading, refuse_links).await;
        let before = setup.service.snapshot();

        let error = assert_err!(
            setup
                .service
                .add_ticket(&item("ticket:OPS-1"), &key("OPS-9"), true)
                .await
        );

        assert_eq!(error.to_string(), message);
        assert_eq!(setup.service.snapshot().revision, before.revision);
        assert_eq!(assert_ok!(setup.store.load_placements().await).len(), 0);
    }

    #[tokio::test]
    async fn a_ticket_already_in_the_item_is_not_added_again() {
        let setup = setup(Reading::Found, false).await;

        let error = assert_err!(
            setup
                .service
                .add_ticket(&item("ticket:OPS-1"), &key("OPS-1"), false)
                .await
        );

        assert_matches!(error, SyncError::AlreadyInItem(added) if added == key("OPS-1"));
        assert_eq!(setup.jira.reads.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn a_moved_ticket_goes_back_with_own_item_or_back_to_automatic() {
        let setup = setup(Reading::Found, false).await;
        let split = pairs(&[
            ("ticket:OPS-1", &["ticket:OPS-1"]),
            ("ticket:OPS-2", &["ticket:OPS-2"]),
        ]);

        let moved = assert_ok!(
            setup
                .service
                .move_context("ticket:OPS-2", Some(&item("ticket:OPS-1")))
                .await
        );
        assert_eq!(
            items(&moved),
            pairs(&[("ticket:OPS-1", &["ticket:OPS-1", "ticket:OPS-2"])])
        );
        let own = assert_ok!(setup.service.move_context("ticket:OPS-2", None).await);
        assert_eq!(items(&own), split);
        assert_eq!(assert_ok!(setup.store.load_placements().await).len(), 0);

        assert_ok!(
            setup
                .service
                .move_context("ticket:OPS-2", Some(&item("ticket:OPS-1")))
                .await
        );
        let automatic = assert_ok!(setup.service.clear_placement("ticket:OPS-2").await);
        assert_eq!(items(&automatic), split);
    }

    #[tokio::test]
    async fn an_added_ticket_moved_to_its_own_item_stays_added() {
        let setup = setup(Reading::Found, false).await;
        assert_ok!(
            setup
                .service
                .add_ticket(&item("ticket:OPS-1"), &key("OPS-9"), false)
                .await
        );

        let own = assert_ok!(setup.service.move_context("ticket:OPS-9", None).await);
        assert_eq!(
            items(&own),
            pairs(&[
                ("ticket:OPS-1", &["ticket:OPS-1"]),
                ("ticket:OPS-2", &["ticket:OPS-2"]),
                ("ticket:OPS-9", &["ticket:OPS-9"]),
            ])
        );

        let removed = assert_ok!(setup.service.clear_placement("ticket:OPS-9").await);
        assert_eq!(removed.threads.len(), 2);
    }

    #[rstest]
    #[case::gone_context("ticket:OPS-7", Some("ticket:OPS-1"))]
    #[case::gone_item("ticket:OPS-2", Some("ticket:OPS-7"))]
    #[tokio::test]
    async fn moving_needs_the_context_and_the_item(
        #[case] context: &str,
        #[case] target: Option<&str>,
    ) {
        let setup = setup(Reading::Found, false).await;
        let target = target.map(item);

        let error = assert_err!(setup.service.move_context(context, target.as_ref()).await);

        assert_matches!(
            error,
            SyncError::UnknownContext(_) | SyncError::UnknownThread(_)
        );
        assert_eq!(assert_ok!(setup.store.load_placements().await).len(), 0);
    }
}
