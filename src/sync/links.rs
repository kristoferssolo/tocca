//! Relations the user adds between Jira tickets: issue links and parents.

use crate::{
    domain::{LinkDirection, LinkType, NewRelation, TicketKey},
    store::Source,
    sync::{
        SyncService,
        error::{Result, SourceError, SyncError},
        source::ErasedTicketLinker,
        state::InboxSnapshot,
    },
};
use std::{future::Future, sync::Arc};
use tokio::time;

impl SyncService {
    /// The issue link types the Jira site has
    ///
    /// # Errors
    ///
    /// [`SyncError::SourceNotConfigured`] without a Jira linker, or
    /// [`SyncError::ActionFailed`] when Jira fails or times out.
    pub async fn jira_link_types(&self) -> Result<Vec<LinkType>> {
        let linker = self.linker()?;
        self.call_jira(linker.link_types()).await
    }

    /// Adds `relation` from ticket `key` to ticket `other` in Jira, then
    /// refreshes Jira so the relation shows
    ///
    /// Nothing changes here when Jira refuses. A refresh that fails after
    /// Jira accepted shows in the sync status instead.
    ///
    /// # Errors
    ///
    /// [`SyncError::SelfRelation`] when `other` is `key`,
    /// [`SyncError::SourceNotConfigured`] without a Jira linker,
    /// [`SyncError::ActionFailed`] when Jira refuses or times out, or
    /// [`SyncError::Store`] when the refresh cannot be saved.
    pub async fn add_relation(
        &self,
        key: &TicketKey,
        relation: &NewRelation,
        other: &TicketKey,
    ) -> Result<Arc<InboxSnapshot>> {
        if key == other {
            return Err(SyncError::SelfRelation(key.clone()));
        }
        let linker = self.linker()?;
        match relation {
            NewRelation::Link {
                link_type,
                direction,
            } => {
                let (from, to) = match direction {
                    LinkDirection::Outward => (key, other),
                    LinkDirection::Inward => (other, key),
                };
                self.call_jira(linker.link_tickets(from, to, link_type))
                    .await?;
            }
            NewRelation::ChildOf => self.call_jira(linker.set_parent(key, other)).await?,
            NewRelation::ParentOf => self.call_jira(linker.set_parent(other, key)).await?,
        }
        if self.inner.sources.contains_key(&Source::Jira) {
            self.inner.refresh_selected(&[Source::Jira]).await?;
        }
        Ok(self.snapshot())
    }

    pub(super) fn linker(&self) -> Result<Arc<dyn ErasedTicketLinker>> {
        self.inner
            .ticket_linker
            .as_ref()
            .map(Arc::clone)
            .ok_or(SyncError::SourceNotConfigured(Source::Jira))
    }

    /// Runs one Jira request within the source timeout.
    pub(super) async fn call_jira<T>(
        &self,
        call: impl Future<Output = std::result::Result<T, SourceError>>,
    ) -> Result<T> {
        let timeout = self.inner.source_timeout;
        let error = match time::timeout(timeout, call).await {
            Ok(Ok(value)) => return Ok(value),
            Ok(Err(error)) => error,
            Err(_) => SourceError::timeout(Source::Jira, timeout),
        };
        Err(SyncError::ActionFailed {
            source: Source::Jira,
            error,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::{
            Context, Discussion, RelatedTicket, Relations, StatusCategory, Ticket, TicketLink,
        },
        store::Store,
        sync::{ContextSource, SourceFetch, TicketLinker},
    };
    use claims::{assert_err, assert_matches, assert_ok, assert_some};
    use jiff::Timestamp;
    use rstest::rstest;
    use std::{
        future::ready,
        sync::{
            Mutex,
            atomic::{AtomicBool, AtomicUsize, Ordering},
        },
    };

    fn key(raw: &str) -> TicketKey {
        assert_some!(TicketKey::parse(raw))
    }

    fn blocks() -> LinkType {
        LinkType {
            name: "Blocks".to_owned(),
            inward: "is blocked by".to_owned(),
            outward: "blocks".to_owned(),
        }
    }

    fn related(raw: &str) -> RelatedTicket {
        RelatedTicket {
            key: key(raw),
            summary: String::new(),
            status: String::new(),
            category: None,
            url: format!("https://jira.example.test/browse/{raw}"),
        }
    }

    /// Jira with ticket OPS-7, which records each change and shows it on the
    /// next fetch
    #[derive(Clone, Default)]
    struct FakeJira {
        calls: Arc<Mutex<Vec<String>>>,
        fetches: Arc<AtomicUsize>,
        refuse: Arc<AtomicBool>,
    }

    impl FakeJira {
        fn relations(&self) -> Relations {
            let mut relations = Relations::default();
            for call in self.calls.lock().expect("lock").iter() {
                match call.split(' ').collect::<Vec<_>>()[..] {
                    ["link", from, to, _] => relations.links.push(TicketLink {
                        id: "1".to_owned(),
                        kind: blocks(),
                        direction: if from == "OPS-7" {
                            LinkDirection::Outward
                        } else {
                            LinkDirection::Inward
                        },
                        other: related(if from == "OPS-7" { to } else { from }),
                    }),
                    ["parent", "OPS-7", parent] => relations.parent = Some(related(parent)),
                    ["parent", child, _] => relations.children.push(related(child)),
                    _ => panic!("unexpected Jira call {call}"),
                }
            }
            relations
        }

        fn change(&self, call: String) -> std::result::Result<(), SourceError> {
            if self.refuse.load(Ordering::SeqCst) {
                return Err(SourceError::new("Jira could not find it"));
            }
            self.calls.lock().expect("lock").push(call);
            Ok(())
        }
    }

    impl ContextSource for FakeJira {
        fn source(&self) -> Source {
            Source::Jira
        }

        fn fetch(&self) -> impl Future<Output = std::result::Result<SourceFetch, SourceError>> {
            self.fetches.fetch_add(1, Ordering::SeqCst);
            ready(Ok(SourceFetch::contexts(vec![Context::Ticket(Ticket {
                key: key("OPS-7"),
                summary: "Rotate callback tokens".to_owned(),
                status: "In Progress".to_owned(),
                category: StatusCategory::InProgress,
                url: "https://jira.example.test/browse/OPS-7".to_owned(),
                updated_at: Timestamp::UNIX_EPOCH,
                discussion: Discussion::default(),
                relations: self.relations(),
                not_mine: false,
                unavailable: None,
            })])))
        }
    }

    impl TicketLinker for FakeJira {
        fn link_types(
            &self,
        ) -> impl Future<Output = std::result::Result<Vec<LinkType>, SourceError>> {
            ready(Ok(vec![blocks()]))
        }

        fn link_tickets(
            &self,
            from: &TicketKey,
            to: &TicketKey,
            link_type: &str,
        ) -> impl Future<Output = std::result::Result<(), SourceError>> {
            ready(self.change(format!("link {from} {to} {link_type}")))
        }

        fn set_parent(
            &self,
            key: &TicketKey,
            parent: &TicketKey,
        ) -> impl Future<Output = std::result::Result<(), SourceError>> {
            ready(self.change(format!("parent {key} {parent}")))
        }
    }

    struct Setup {
        _dir: tempfile::TempDir,
        service: SyncService,
        calls: Arc<Mutex<Vec<String>>>,
        fetches: Arc<AtomicUsize>,
        refuse: Arc<AtomicBool>,
    }

    async fn setup() -> Setup {
        let dir = assert_ok!(tempfile::tempdir());
        let store = assert_ok!(Store::open(dir.path().join("tocca.sqlite3")).await);
        let jira = FakeJira::default();
        let (calls, fetches, refuse) = (
            Arc::clone(&jira.calls),
            Arc::clone(&jira.fetches),
            Arc::clone(&jira.refuse),
        );
        let service = assert_ok!(
            SyncService::builder(store)
                .jira_projects(["OPS"])
                .with_source(jira.clone())
                .with_ticket_linker(jira)
                .build()
                .await
        );
        Setup {
            _dir: dir,
            service,
            calls,
            fetches,
            refuse,
        }
    }

    fn link(direction: LinkDirection) -> NewRelation {
        NewRelation::Link {
            link_type: "Blocks".to_owned(),
            direction,
        }
    }

    fn ticket_relations(snapshot: &InboxSnapshot) -> Relations {
        snapshot
            .threads
            .iter()
            .flat_map(|thread| &thread.contexts)
            .find_map(|context| match &context.context {
                Context::Ticket(ticket) => Some(ticket.relations.clone()),
                _ => None,
            })
            .unwrap_or_default()
    }

    #[rstest]
    #[case::blocked_by(link(LinkDirection::Inward), "link OPS-9 OPS-7 Blocks")]
    #[case::blocks(link(LinkDirection::Outward), "link OPS-7 OPS-9 Blocks")]
    #[case::child_of(NewRelation::ChildOf, "parent OPS-7 OPS-9")]
    #[case::parent_of(NewRelation::ParentOf, "parent OPS-9 OPS-7")]
    #[tokio::test]
    async fn an_added_relation_reaches_jira_and_shows_after_a_refresh(
        #[case] relation: NewRelation,
        #[case] call: &str,
    ) {
        let setup = setup().await;

        let snapshot = assert_ok!(
            setup
                .service
                .add_relation(&key("OPS-7"), &relation, &key("OPS-9"))
                .await
        );

        assert_eq!(*setup.calls.lock().expect("lock"), [call]);
        assert_eq!(setup.fetches.load(Ordering::SeqCst), 1);
        assert_ne!(ticket_relations(&snapshot), Relations::default());
    }

    #[tokio::test]
    async fn a_refused_relation_changes_nothing() {
        let setup = setup().await;
        setup.refuse.store(true, Ordering::SeqCst);
        let before = setup.service.snapshot();

        let error = assert_err!(
            setup
                .service
                .add_relation(&key("OPS-7"), &NewRelation::ChildOf, &key("OPS-9"))
                .await
        );

        assert_matches!(error, SyncError::ActionFailed { source: Source::Jira, error } if error.message() == "Jira could not find it");
        assert_eq!(setup.fetches.load(Ordering::SeqCst), 0);
        assert_eq!(setup.service.snapshot().revision, before.revision);
    }

    #[tokio::test]
    async fn a_ticket_cannot_be_related_to_itself() {
        let setup = setup().await;

        let error = assert_err!(
            setup
                .service
                .add_relation(&key("OPS-7"), &NewRelation::ParentOf, &key("OPS-7"))
                .await
        );

        assert_matches!(error, SyncError::SelfRelation(_));
        assert!(setup.calls.lock().expect("lock").is_empty());
    }

    #[tokio::test]
    async fn link_types_need_a_jira_linker() {
        let dir = assert_ok!(tempfile::tempdir());
        let store = assert_ok!(Store::open(dir.path().join("tocca.sqlite3")).await);
        let service = assert_ok!(SyncService::builder(store).build().await);

        assert_matches!(
            service.jira_link_types().await,
            Err(SyncError::SourceNotConfigured(Source::Jira))
        );
        assert_eq!(
            assert_ok!(setup().await.service.jira_link_types().await),
            [blocks()]
        );
    }
}
