use crate::domain::ThreadId;
use std::collections::{BTreeMap, BTreeSet};

/// What standups reported as done, by work item
///
/// When work was done is not always known: an item settles again each time
/// the user dismisses it, and a ticket changes long after its work merged.
/// Whatever the dates say, a standup never reports what an earlier one did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reported(BTreeMap<ThreadId, BTreeSet<String>>);

impl Reported {
    pub fn insert(&mut self, thread: ThreadId, detail: String) {
        self.0.entry(thread).or_default().insert(detail);
    }

    #[must_use]
    pub fn contains(&self, thread: &ThreadId, detail: &str) -> bool {
        self.0
            .get(thread)
            .is_some_and(|details| details.contains(detail))
    }

    /// Each work item with one thing reported for it, in a stable order
    pub fn iter(&self) -> impl Iterator<Item = (&ThreadId, &str)> {
        self.0.iter().flat_map(|(thread, details)| {
            details.iter().map(move |detail| (thread, detail.as_str()))
        })
    }
}

impl FromIterator<(ThreadId, String)> for Reported {
    fn from_iter<I: IntoIterator<Item = (ThreadId, String)>>(reports: I) -> Self {
        let mut reported = Self::default();
        for (thread, detail) in reports {
            reported.insert(thread, detail);
        }
        reported
    }
}
