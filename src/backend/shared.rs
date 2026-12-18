use crate::{api::Inbox, backend::Backend};
use std::{
    future,
    ops::Deref,
    sync::{Arc, PoisonError, RwLock},
    time::Duration,
};
use tokio::{
    sync::{self as tokio_sync, watch},
    time,
};

/// How long [`Shared::wait_for_change`] waits before answering unchanged
const LONG_POLL: Duration = Duration::from_secs(25);

/// The current backend and its replacements
#[derive(Debug)]
pub struct Shared {
    current: RwLock<Arc<Backend>>,
    /// The generation of the current backend, sent on every swap
    generation: watch::Sender<u64>,
    /// Held to read by each [`Operation`] and to write by a restart, so a
    /// restart waits for the operations running on the old backend, and
    /// operations asked for meanwhile run on the new one
    operations: tokio_sync::RwLock<()>,
}

/// The current backend, which no restart replaces while this lives
#[derive(Debug)]
pub struct Operation<'a> {
    backend: Arc<Backend>,
    _running: tokio_sync::RwLockReadGuard<'a, ()>,
}

impl Deref for Operation<'_> {
    type Target = Backend;

    fn deref(&self) -> &Backend {
        &self.backend
    }
}

impl Shared {
    #[must_use]
    pub fn new(backend: Backend) -> Self {
        let generation = backend.generation();
        Self {
            current: RwLock::new(Arc::new(backend)),
            generation: watch::Sender::new(generation),
            operations: tokio_sync::RwLock::new(()),
        }
    }

    /// The current backend, for an operation a restart waits for
    pub async fn operate(&self) -> Operation<'_> {
        let running = self.operations.read().await;
        Operation {
            backend: self.current(),
            _running: running,
        }
    }

    #[must_use]
    pub fn current(&self) -> Arc<Backend> {
        Arc::clone(&self.current.read().unwrap_or_else(PoisonError::into_inner))
    }

    /// Builds the next backend with `build`, given the current one and the
    /// next generation, and swaps it in, once operations on the current one
    /// finish. The old backend stops polling.
    ///
    /// # Errors
    ///
    /// Returns the message from `build` and keeps the current backend.
    pub async fn restart<F>(
        &self,
        build: impl FnOnce(Arc<Backend>, u64) -> F,
    ) -> Result<Inbox, String>
    where
        F: Future<Output = Result<Backend, String>>,
    {
        let _alone = self.operations.write().await;
        let old = self.current();
        let generation = self.generation.borrow().saturating_add(1);
        let next = Arc::new(build(Arc::clone(&old), generation).await?);
        old.stop_polling();
        let inbox = next.inbox();
        *self.current.write().unwrap_or_else(PoisonError::into_inner) = next;
        self.generation.send_replace(generation);
        Ok(inbox)
    }

    /// Waits for an inbox newer than revision `since` of backend `generation`
    ///
    /// Returns the current inbox at once when the caller has an older
    /// backend's, and the new backend's inbox when one is swapped in.
    pub async fn next_change(&self, generation: u64, since: u64) -> Inbox {
        let mut swapped = self.generation.subscribe();
        let backend = self.current();
        if backend.generation() != generation {
            return backend.inbox();
        }
        let changed = async {
            match backend.wait_for_next_change(since).await {
                Some(inbox) => inbox,
                None => future::pending().await,
            }
        };
        tokio::select! {
            inbox = changed => inbox,
            _ = swapped.changed() => self.current().inbox(),
        }
    }

    /// Like [`Self::next_change`], but answers `None` after 25 seconds
    /// without a change, so a remote client never holds a request open
    /// indefinitely
    pub async fn wait_for_change(&self, generation: u64, since: u64) -> Option<Inbox> {
        time::timeout(LONG_POLL, self.next_change(generation, since))
            .await
            .ok()
    }
}
