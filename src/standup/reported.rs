use std::collections::BTreeSet;

/// The finished work that standups reported, by its evidence
///
/// When work was done is not always known: a ticket changes long after its
/// work merged, and an item settles again each time the user dismisses it.
/// Whatever the dates say, a standup never reports what an earlier one did.
pub type Reported = BTreeSet<String>;
