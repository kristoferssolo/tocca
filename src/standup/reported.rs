use std::collections::BTreeSet;

/// The finished work that standups reported, by its evidence
///
/// When work was done is not always known: a ticket changes long after its
/// work merged, and an item settles again each time the user dismisses it.
/// Whatever the dates say, a standup never reports what an earlier one did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reported(BTreeSet<String>);

impl Reported {
    pub fn insert(&mut self, evidence: String) {
        self.0.insert(evidence);
    }

    #[must_use]
    pub fn contains(&self, evidence: &str) -> bool {
        self.0.contains(evidence)
    }

    /// The evidence of everything reported, in a stable order
    pub fn iter(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(String::as_str)
    }
}

impl Extend<String> for Reported {
    fn extend<I: IntoIterator<Item = String>>(&mut self, evidence: I) {
        self.0.extend(evidence);
    }
}

impl FromIterator<String> for Reported {
    fn from_iter<I: IntoIterator<Item = String>>(evidence: I) -> Self {
        Self(evidence.into_iter().collect())
    }
}
