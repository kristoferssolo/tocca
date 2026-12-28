//! Who can review in each repository, and whom the user chose to ask.

use crate::{
    api,
    domain::{PullRequest, ReviewerOptions},
    ui::{
        error_message,
        view::{Picks, ReviewerChoice, takes_usual},
    },
};
use dioxus::{core::spawn_forever, prelude::*};
use std::{collections::HashMap, sync::Arc};

/// The people of one repository, as far as they loaded
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::ui) enum People {
    Loading,
    Loaded(Arc<ReviewerOptions>),
    /// Why they did not load; opening the list tries again
    Failed(String),
}

/// A pull request by `owner/name` and number
pub(in crate::ui) type PrKey = (String, u64);

#[derive(Clone, Copy)]
pub(in crate::ui) struct ReviewersState {
    people: Signal<HashMap<String, People>>,
    /// What the user turned on or off, until it goes out
    picks: Signal<HashMap<PrKey, Picks>>,
}

pub(super) fn use_reviewers_state() -> ReviewersState {
    ReviewersState {
        people: use_signal(HashMap::new),
        picks: use_signal(HashMap::new),
    }
}

impl ReviewersState {
    /// Loads who can review in `repo` unless that was tried before
    pub(in crate::ui) fn ensure(self, repo: String) {
        if !self.people.peek().contains_key(&repo) {
            self.load(repo);
        }
    }

    /// Loads who can review in `repo` anew. People loaded before stay up
    /// until then, also when it fails.
    pub(in crate::ui) fn load(mut self, repo: String) {
        let loaded = matches!(self.people.peek().get(&repo), Some(People::Loaded(_)));
        if !loaded {
            self.people.write().insert(repo.clone(), People::Loading);
        }
        spawn_forever(async move {
            let people = match api::reviewer_options(repo.clone()).await {
                Ok(options) => People::Loaded(Arc::new(options)),
                Err(_) if loaded => return,
                Err(error) => People::Failed(error_message(&error)),
            };
            self.people.write().insert(repo, people);
        });
    }

    pub(in crate::ui) fn people(self, repo: &str) -> People {
        self.people
            .read()
            .get(repo)
            .cloned()
            .unwrap_or(People::Loading)
    }

    /// Whom `pr` asks, or `None` when it takes no reviewers. Without the
    /// repository's people, only those GitHub names on it are listed.
    pub(in crate::ui) fn choice(self, pr: &PullRequest) -> Option<ReviewerChoice> {
        let options = match self.people(&pr.repo) {
            People::Loaded(options) => options,
            People::Loading | People::Failed(_) => Arc::default(),
        };
        let picks = self.picks.read();
        ReviewerChoice::of(pr, &options, picks.get(&(pr.repo.clone(), pr.number)))
    }

    /// Whether the usual reviewers of `pr` are still loading, so that a click
    /// now would ask nobody
    pub(in crate::ui) fn awaits_usual(self, pr: &PullRequest) -> bool {
        takes_usual(pr) && self.people(&pr.repo) == People::Loading
    }

    /// Whether an open pull request `pr` has a change of reviewers to send
    pub(in crate::ui) fn change_leads(self, pr: &PullRequest) -> bool {
        self.choice(pr)
            .is_some_and(|choice| !choice.change().is_empty())
    }

    /// Asks `login` to review `pr`, or not, once the change goes out
    pub(in crate::ui) fn pick(mut self, pr: &PullRequest, login: String, on: bool) {
        self.picks
            .write()
            .entry((pr.repo.clone(), pr.number))
            .or_default()
            .insert(login, on);
    }

    /// The picks made on pull request `key`, for [`Self::forget`] once the
    /// action chosen there succeeds
    pub(super) fn sent_from(self, key: PrKey) -> Option<(PrKey, Picks)> {
        let sent = self.picks.peek().get(&key)?.clone();
        Some((key, sent))
    }

    /// Drops the picks in `sent`, so GitHub's answer shows from then on. What
    /// the user picked since, or on another pull request, stays.
    pub(super) fn forget(mut self, (key, sent): (PrKey, Picks)) {
        if let Some(current) = self.picks.write().get_mut(&key) {
            current.retain(|login, on| sent.get(login) != Some(on));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        api::Inbox,
        domain::{Action, Context, ReviewerChange},
        fixtures::{self, builders},
        ui::{AppState, detail::ContextActions, state::use_app_state},
    };
    use claims::{assert_some, assert_some_eq};
    use dioxus::core::{Mutation, NoOpMutations};
    use jiff::Timestamp;
    use std::{cell::Cell, rc::Rc};

    const MENU: &str = "reviewers-brightmoor/ledger-api-214";

    fn pull_request() -> PullRequest {
        builders::pull_request(
            ("ledger-api", 214),
            "Add holds",
            builders::me(),
            Timestamp::UNIX_EPOCH,
        )
    }

    #[derive(Clone)]
    struct HarnessProps(Rc<Cell<Option<AppState>>>, Vec<Action>);

    impl PartialEq for HarnessProps {
        fn eq(&self, other: &Self) -> bool {
            Rc::ptr_eq(&self.0, &other.0) && self.1 == other.1
        }
    }

    /// An open pull request nobody was asked to review, with its fixes
    #[allow(non_snake_case)]
    fn Harness(props: HarnessProps) -> Element {
        let HarnessProps(handle, actions) = props;
        let mut state = use_app_state(Inbox::default());
        use_hook(|| {
            let people = People::Loaded(Arc::new(fixtures::reviewer_options()));
            state
                .reviewers
                .people
                .write()
                .insert(pull_request().repo, people);
            state.snooze_menu.set(Some(MENU.to_owned()));
        });
        handle.set(Some(state));
        rsx! {
            ContextActions { context: Context::PullRequest(pull_request()), actions }
        }
    }

    /// The harness with the text it shows
    fn start(actions: Vec<Action>) -> (VirtualDom, AppState, Vec<String>) {
        let handle = Rc::new(Cell::new(None));
        let mut dom =
            VirtualDom::new_with_props(Harness, HarnessProps(Rc::clone(&handle), actions));
        let texts = dom
            .rebuild_to_vec()
            .edits
            .into_iter()
            .filter_map(|edit| match edit {
                Mutation::CreateTextNode { value, .. } => Some(value),
                _ => None,
            })
            .collect();
        let state = assert_some!(handle.get());
        (dom, state, texts)
    }

    #[test]
    fn the_list_stays_open_while_the_button_changes() {
        let (mut dom, state, _) = start(Vec::new());
        // Unpicking everyone turns the button into a plain one, and picking
        // someone turns it back
        for (login, on) in [
            ("anete", false),
            ("elza", false),
            ("rihards", false),
            ("dace", true),
        ] {
            dom.in_runtime(|| {
                state.reviewers.pick(&pull_request(), login.to_owned(), on);
            });
            dom.render_immediate(&mut NoOpMutations);
            assert_some_eq!(state.snooze_menu.peek().as_deref(), MENU, "{login}");
        }
    }

    #[test]
    fn an_open_pull_request_asks_as_its_stack_is_marked_ready() {
        let pr = pull_request();
        let (_dom, _, texts) = start(vec![Action::MarkReady {
            repo: pr.repo,
            numbers: vec![pr.number, 215],
            share: true,
            reviewers: ReviewerChange::default(),
        }]);
        let label = "Mark stack ready, ask 3, and share (2)";
        assert!(texts.iter().any(|text| text == label), "{texts:?}");
    }

    #[test]
    fn picks_made_while_a_change_goes_out_stay() {
        let (dom, state, _) = start(Vec::new());
        let pr = pull_request();
        dom.in_runtime(|| {
            let reviewers = state.reviewers;
            reviewers.pick(&pr, "dace".to_owned(), true);
            reviewers.pick(&pr, "marta".to_owned(), true);
            let stacked = PullRequest {
                number: 215,
                ..pr.clone()
            };
            reviewers.pick(&stacked, "dace".to_owned(), true);
            let sent = assert_some!(reviewers.sent_from((pr.repo.clone(), pr.number)));
            reviewers.pick(&pr, "marta".to_owned(), false);
            reviewers.pick(&pr, "elza".to_owned(), false);
            reviewers.forget(sent);

            let picks = reviewers.picks.peek();
            assert_some_eq!(
                picks.get(&(pr.repo.clone(), pr.number)),
                &Picks::from([("elza".to_owned(), false), ("marta".to_owned(), false)])
            );
            assert_some_eq!(
                picks.get(&(stacked.repo, stacked.number)),
                &Picks::from([("dace".to_owned(), true)])
            );
        });
    }
}
