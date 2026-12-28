//! Whom the user asks to review a pull request, before and after GitHub
//! knows.

use crate::domain::{
    Action, Person, PrRole, PrState, PullRequest, ReviewState, ReviewerChange, ReviewerOptions,
};
use std::collections::BTreeMap;

/// One person in the reviewer list
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewerRow {
    pub person: Person,
    /// Asked once the change goes out, or asked already and not taken back
    pub picked: bool,
    pub state: Option<ReviewState>,
    /// The user asks them on most pull requests of the repository
    pub usual: bool,
}

impl ReviewerRow {
    /// Where they stand, or that the user usually asks them
    #[must_use]
    pub const fn note(&self) -> &'static str {
        match self.state {
            Some(ReviewState::Waiting) => "waiting",
            Some(ReviewState::Commented) => "commented",
            Some(ReviewState::ChangesRequested) => "changes requested",
            Some(ReviewState::Approved) => "approved",
            None if self.usual => "usual",
            None => "",
        }
    }
}

/// What the user turned on or off by hand, by login. Everyone else follows
/// GitHub, so a request made elsewhere is never taken back unasked.
pub type Picks = BTreeMap<String, bool>;

/// Everyone who can review one of the user's pull requests, and who of them
/// is picked
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewerChoice {
    pub rows: Vec<ReviewerRow>,
}

impl ReviewerChoice {
    /// The choice for `pr`, or `None` when it is not the user's to ask for:
    /// someone else's, merged, or closed.
    ///
    /// Whom `picks` leaves out is picked when asked already, or when usual and
    /// nobody was asked yet nor reviewed it since it left draft.
    #[must_use]
    pub fn of(pr: &PullRequest, options: &ReviewerOptions, picks: Option<&Picks>) -> Option<Self> {
        if pr.role != PrRole::Author || !matches!(pr.state, PrState::Draft | PrState::Open) {
            return None;
        }
        let takes_usual = takes_usual(pr);
        let known = |person: &Person| {
            pr.reviewers
                .iter()
                .any(|reviewer| reviewer.person.id == person.id)
        };
        let is_usual = |person: &Person| options.usual.iter().any(|usual| usual.id == person.id);
        let row = |person: &Person, state: Option<ReviewState>| {
            let usual = is_usual(person);
            ReviewerRow {
                person: person.clone(),
                picked: picks
                    .and_then(|picks| picks.get(&person.id).copied())
                    .unwrap_or_else(|| {
                        state == Some(ReviewState::Waiting) || (takes_usual && usual)
                    }),
                state,
                usual,
            }
        };
        let rows = pr
            .reviewers
            .iter()
            .map(|reviewer| row(&reviewer.person, Some(reviewer.state)))
            .chain(
                options
                    .usual
                    .iter()
                    .chain(&options.others)
                    .filter(|person| !known(person))
                    .map(|person| row(person, None)),
            )
            .collect();
        Some(Self { rows })
    }

    /// What GitHub does not have yet
    #[must_use]
    pub fn change(&self) -> ReviewerChange {
        let logins = |picked: bool| {
            self.rows
                .iter()
                .filter(|row| {
                    row.picked == picked && (row.state == Some(ReviewState::Waiting)) != picked
                })
                .map(|row| row.person.id.clone())
                .collect()
        };
        ReviewerChange {
            ask: logins(true),
            withdraw: logins(false),
        }
    }

    /// What `action` changes when it marks pull requests ready. In a stack it
    /// names everyone picked, as the others in it may not have asked those
    /// waiting on this one.
    #[must_use]
    pub fn with_reviewers(&self, action: Action) -> Action {
        match action {
            Action::MarkReady {
                repo,
                numbers,
                share,
                ..
            } => {
                let mut reviewers = self.change();
                if numbers.len() > 1 {
                    reviewers.ask = self
                        .rows
                        .iter()
                        .filter(|row| row.picked)
                        .map(|row| row.person.id.clone())
                        .collect();
                }
                Action::MarkReady {
                    repo,
                    numbers,
                    share,
                    reviewers,
                }
            }
            other => other,
        }
    }

    /// The people in `change` by name, such as `Asks Dace, removes Elza`
    #[must_use]
    pub fn describe(&self, change: &ReviewerChange) -> String {
        let names = |logins: &[String]| {
            self.rows
                .iter()
                .filter(|row| logins.contains(&row.person.id))
                .map(|row| row.person.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        };
        match (change.ask.is_empty(), change.withdraw.is_empty()) {
            (true, true) => String::new(),
            (false, true) => format!("Asks {}", names(&change.ask)),
            (true, false) => format!("Removes {}", names(&change.withdraw)),
            (false, false) => format!(
                "Asks {}, removes {}",
                names(&change.ask),
                names(&change.withdraw)
            ),
        }
    }

    /// The button that opens the list on an open pull request
    #[must_use]
    pub fn summary(&self) -> String {
        let states = || self.rows.iter().filter_map(|row| row.state);
        let approved = states()
            .filter(|state| *state == ReviewState::Approved)
            .count();
        match states().count() {
            0 => "Reviewers".to_owned(),
            total => format!("Reviewers: {approved} of {total} approved"),
        }
    }
}

/// Whether the usual reviewers are picked for `pr` until the user chooses
#[must_use]
pub fn takes_usual(pr: &PullRequest) -> bool {
    match pr.state {
        PrState::Draft => !pr
            .reviewers
            .iter()
            .any(|reviewer| reviewer.state == ReviewState::Waiting),
        _ => pr.reviewers.is_empty(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{domain::Reviewer, fixtures, fixtures::builders, ui::view::action_label};
    use claims::{assert_none, assert_some};
    use jiff::Timestamp;
    use rstest::rstest;

    fn pr(state: PrState, reviewers: &[(&str, ReviewState)]) -> PullRequest {
        PullRequest {
            state,
            reviewers: reviewers
                .iter()
                .map(|(login, state)| Reviewer {
                    person: builders::person(login, login),
                    state: *state,
                })
                .collect(),
            ..builders::pull_request(
                ("ledger-api", 214),
                "Add holds",
                builders::me(),
                Timestamp::UNIX_EPOCH,
            )
        }
    }

    fn change(ask: &[&str], withdraw: &[&str]) -> ReviewerChange {
        let owned = |logins: &[&str]| logins.iter().copied().map(str::to_owned).collect();
        ReviewerChange {
            ask: owned(ask),
            withdraw: owned(withdraw),
        }
    }

    /// Anete, Elza, and Rihards are usual in the fixtures; Dace and Marta are not
    #[rstest]
    #[case::draft(PrState::Draft, &[], &[], change(&["anete", "elza", "rihards"], &[]))]
    #[case::draft_with_one_off(
        PrState::Draft, &[], &[("elza", false), ("dace", true)], change(&["anete", "rihards", "dace"], &[])
    )]
    #[case::draft_asked_by_hand(PrState::Draft, &[("dace", ReviewState::Waiting)], &[], change(&[], &[]))]
    #[case::open_and_nobody_asked(PrState::Open, &[], &[], change(&["anete", "elza", "rihards"], &[]))]
    #[case::open_and_reviewed(PrState::Open, &[("elza", ReviewState::Approved)], &[], change(&[], &[]))]
    #[case::asks_again(
        PrState::Open, &[("elza", ReviewState::ChangesRequested)], &[("elza", true)], change(&["elza"], &[])
    )]
    #[case::swaps_one(
        PrState::Open,
        &[("elza", ReviewState::Waiting), ("anete", ReviewState::Waiting)],
        &[("elza", false), ("dace", true)],
        change(&["dace"], &["elza"])
    )]
    #[case::keeps_someone_asked_on_github_meanwhile(
        PrState::Open,
        &[("rihards", ReviewState::Waiting)],
        &[("dace", true)],
        change(&["dace"], &[])
    )]
    fn a_choice_sends_only_what_github_lacks(
        #[case] state: PrState,
        #[case] reviewers: &[(&str, ReviewState)],
        #[case] toggles: &[(&str, bool)],
        #[case] expected: ReviewerChange,
    ) {
        let pr = pr(state, reviewers);
        let options = fixtures::reviewer_options();
        let picks = toggles
            .iter()
            .map(|&(login, on)| (login.to_owned(), on))
            .collect();
        let choice = assert_some!(ReviewerChoice::of(&pr, &options, Some(&picks)));
        assert_eq!(choice.change(), expected);
    }

    #[test]
    fn only_the_users_unfinished_pull_requests_take_reviewers() {
        let options = fixtures::reviewer_options();
        let theirs = PullRequest {
            role: PrRole::Reviewer { requested: true },
            ..pr(PrState::Open, &[])
        };
        for pr in [theirs, pr(PrState::Merged, &[]), pr(PrState::Closed, &[])] {
            assert_none!(ReviewerChoice::of(&pr, &options, None));
        }
    }

    /// Elza is asked on this draft already, so alone it asks only Dace, while
    /// the rest of its stack still has to ask both.
    #[rstest]
    #[case::alone(&[214], true, &["dace"], "Mark ready, ask 1, and share")]
    #[case::shared_before(&[214], false, &["dace"], "Mark ready and ask 1")]
    #[case::stack(&[214, 215], true, &["elza", "dace"], "Mark stack ready, ask 2, and share (2)")]
    fn marking_ready_asks_everyone_picked(
        #[case] numbers: &[u64],
        #[case] share: bool,
        #[case] asked: &[&str],
        #[case] label: &str,
    ) {
        let pr = pr(PrState::Draft, &[("elza", ReviewState::Waiting)]);
        let picks = Picks::from([("dace".to_owned(), true)]);
        let choice = assert_some!(ReviewerChoice::of(
            &pr,
            &fixtures::reviewer_options(),
            Some(&picks)
        ));
        let ready = |reviewers| Action::MarkReady {
            repo: "brightmoor/ledger-api".to_owned(),
            numbers: numbers.to_vec(),
            share,
            reviewers,
        };
        let action = choice.with_reviewers(ready(ReviewerChange::default()));
        assert_eq!(action, ready(change(asked, &[])));
        assert_eq!(action_label(&action), label);
    }
}
