use crate::domain::Person;
use serde::{Deserialize, Serialize};

/// Where a reviewer of the user's pull request stands
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ReviewState {
    /// Asked to review, for the first time or again, with no review since
    Waiting,
    Commented,
    ChangesRequested,
    Approved,
}

/// Someone who was asked to review the user's pull request or reviewed it.
/// The [`Person::id`] is their GitHub login.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reviewer {
    pub person: Person,
    pub state: ReviewState,
}

/// Who the user can ask to review pull requests of one repository
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewerOptions {
    /// The people the user asks on most pull requests there, most often first
    pub usual: Vec<Person>,
    /// Everyone else GitHub accepts as a reviewer there
    pub others: Vec<Person>,
}

/// A change to who is asked to review, by GitHub login
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ReviewerChange {
    /// Asks these people, again if they reviewed before
    pub ask: Vec<String>,
    /// Takes back the requests to these people
    pub withdraw: Vec<String>,
}

impl ReviewerChange {
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.ask.is_empty() && self.withdraw.is_empty()
    }
}
