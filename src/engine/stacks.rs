//! Finds stacks among the user's open pull requests, so a stack can be shared
//! for review in one post.

use crate::domain::{Action, Context, PrRole, PrState, ThreadId};
use std::collections::{HashMap, HashSet};

/// Open pull requests stacked on one another, bottom first
#[derive(Debug, PartialEq, Eq)]
struct Stack<'a> {
    repo: &'a str,
    numbers: Vec<u64>,
}

/// Stack actions by the repository and number of each member
pub(super) type StackActions<'a> = HashMap<(&'a str, u64), Action>;

/// The [`Action::ShareStack`] of each stack that has no member shared yet,
/// keyed by every member's repository and number
pub(super) fn share_stack_actions<'a>(
    contexts: &'a [Context],
    shared: &HashSet<ThreadId>,
) -> StackActions<'a> {
    unshared_stack_actions(stacks(contexts, false), shared, |repo, numbers| {
        Action::ShareStack { repo, numbers }
    })
}

/// The [`Action::MarkReady`] of each stack, drafts included, that has no
/// member shared yet, keyed by every member's repository and number
pub(super) fn ready_stack_actions<'a>(
    contexts: &'a [Context],
    shared: &HashSet<ThreadId>,
) -> StackActions<'a> {
    unshared_stack_actions(stacks(contexts, true), shared, |repo, numbers| {
        Action::MarkReady {
            repo,
            numbers,
            share: true,
        }
    })
}

fn unshared_stack_actions<'a>(
    stacks: Vec<Stack<'a>>,
    shared: &HashSet<ThreadId>,
    action: impl Fn(String, Vec<u64>) -> Action,
) -> StackActions<'a> {
    let mut actions = HashMap::new();
    for Stack { repo, numbers } in stacks {
        if !shared.is_empty()
            && numbers
                .iter()
                .any(|&number| shared.contains(&ThreadId::for_shared_pull_request(repo, number)))
        {
            continue;
        }
        let action = action(repo.to_owned(), numbers.clone());
        for number in numbers {
            actions.insert((repo, number), action.clone());
        }
    }
    actions
}

/// Stacks of the user's open authored pull requests, with `drafts` or without.
/// In one repository, a pull request whose base branch is another's head branch
/// sits on top of it.
///
/// A stack starts at a pull request whose base is no member's head, usually
/// one based on the default branch. When several pull requests share a base,
/// the fork stays one stack, listed depth first with siblings by number, so
/// each pull request follows the one it is based on. Merged and closed pull
/// requests, and ones without branch names (cached before those were
/// kept) are not members. A stack has at least two pull requests.
fn stacks(contexts: &[Context], drafts: bool) -> Vec<Stack<'_>> {
    let mut open = contexts
        .iter()
        .filter_map(|context| match context {
            Context::PullRequest(pr)
                if pr.role == PrRole::Author
                    && (pr.state == PrState::Open || drafts && pr.state == PrState::Draft)
                    && !pr.head_branch.is_empty() =>
            {
                Some(pr)
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    open.sort_unstable_by(|a, b| a.repo.cmp(&b.repo).then(a.number.cmp(&b.number)));
    open.dedup_by(|a, b| a.repo == b.repo && a.number == b.number);
    if open.len() < 2 {
        return Vec::new();
    }

    let mut heads = HashMap::with_capacity(open.len());
    let mut by_base = HashMap::with_capacity(open.len());
    for &pr in &open {
        let count = heads.entry((&pr.repo, &pr.head_branch)).or_insert(0_usize);
        *count = count.saturating_add(1);
        by_base
            .entry((&pr.repo, &pr.base_branch))
            .or_insert_with(Vec::new)
            .push(pr);
    }

    let mut stacks = Vec::new();
    let mut pending = Vec::new();
    let mut visited = HashSet::new();
    for bottom in open {
        // A fork can have the same head and base name. A PR cannot be its own parent.
        let parents = heads
            .get(&(&bottom.repo, &bottom.base_branch))
            .copied()
            .unwrap_or_default();
        if parents > usize::from(bottom.head_branch == bottom.base_branch)
            || !by_base.contains_key(&(&bottom.repo, &bottom.head_branch))
        {
            continue;
        }
        let mut numbers = Vec::new();
        pending.push(bottom);
        while let Some(pr) = pending.pop() {
            // Forks can reuse a head name. Visit on pop so a nested PR
            // still precedes a sibling already waiting on the stack.
            if !visited.insert((&pr.repo, pr.number)) {
                continue;
            }
            numbers.push(pr.number);
            if let Some(above) = by_base.get(&(&pr.repo, &pr.head_branch)) {
                pending.extend(above.iter().rev().copied());
            }
        }
        if numbers.len() >= 2 {
            stacks.push(Stack {
                repo: &bottom.repo,
                numbers,
            });
        }
    }
    stacks
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{domain::PullRequest, fixtures::builders};
    use jiff::Timestamp;
    use rstest::rstest;

    /// An open pull request by the user, from `head` into `base`
    fn pr(repo: &str, number: u64, head: &str, base: &str) -> PullRequest {
        PullRequest {
            repo: repo.to_owned(),
            role: PrRole::Author,
            head_branch: head.to_owned(),
            base_branch: base.to_owned(),
            ..builders::pull_request(
                ("blocks", number),
                &format!("Step {number}"),
                builders::person("pat", "Pat"),
                Timestamp::UNIX_EPOCH,
            )
        }
    }

    fn with(state: PrState, pr: PullRequest) -> PullRequest {
        PullRequest { state, ..pr }
    }

    const REPO: &str = "example/blocks";

    #[rstest]
    #[case::chain_of_three(
        vec![pr(REPO, 7, "c", "b"), pr(REPO, 3, "a", "main"), pr(REPO, 5, "b", "a")],
        vec![(REPO, vec![3, 5, 7])]
    )]
    #[case::fork_depth_first_by_number(
        vec![
            pr(REPO, 1, "a", "main"),
            pr(REPO, 4, "c", "a"),
            pr(REPO, 2, "b", "a"),
            pr(REPO, 3, "b2", "b"),
        ],
        vec![(REPO, vec![1, 2, 3, 4])]
    )]
    #[case::shared_head_keeps_depth_first_order(
        vec![
            pr(REPO, 1, "a", "main"),
            pr(REPO, 2, "b", "a"),
            pr(REPO, 3, "c", "a"),
            pr(REPO, 4, "a", "b"),
            pr(REPO, 5, "d", "b"),
        ],
        vec![(REPO, vec![1, 2, 4, 3, 5])]
    )]
    #[case::same_branch_in_another_repo(
        vec![pr(REPO, 1, "bottom", "main"), pr("example/other", 2, "top", "bottom")],
        Vec::new()
    )]
    #[case::closed_middle(
        vec![
            pr(REPO, 1, "a", "main"),
            with(PrState::Closed, pr(REPO, 2, "b", "a")),
            pr(REPO, 3, "c", "b"),
        ],
        Vec::new()
    )]
    #[case::merged_bottom(
        vec![with(PrState::Merged, pr(REPO, 1, "bottom", "main")), pr(REPO, 2, "top", "bottom")],
        Vec::new()
    )]
    #[case::draft_top(
        vec![pr(REPO, 1, "bottom", "main"), with(PrState::Draft, pr(REPO, 2, "top", "bottom"))],
        Vec::new()
    )]
    #[case::cached_without_branches(
        vec![pr(REPO, 1, "", ""), pr(REPO, 2, "", "")],
        Vec::new()
    )]
    #[case::two_stacks(
        vec![
            pr(REPO, 1, "a", "main"),
            pr(REPO, 2, "a2", "a"),
            pr(REPO, 3, "b", "main"),
            pr(REPO, 4, "b2", "b"),
        ],
        vec![(REPO, vec![1, 2]), (REPO, vec![3, 4])]
    )]
    #[case::reviewed_pr(
        vec![
            pr(REPO, 1, "bottom", "main"),
            PullRequest {
                role: PrRole::Reviewer { requested: true },
                ..pr(REPO, 2, "top", "bottom")
            },
        ],
        Vec::new()
    )]
    fn finds_stacks_bottom_first(
        #[case] prs: Vec<PullRequest>,
        #[case] expected: Vec<(&str, Vec<u64>)>,
    ) {
        let contexts = prs
            .into_iter()
            .map(Context::PullRequest)
            .collect::<Vec<_>>();
        let found = stacks(&contexts, false)
            .into_iter()
            .map(|stack| (stack.repo, stack.numbers))
            .collect::<Vec<_>>();
        assert_eq!(found, expected);
    }

    #[rstest]
    #[case::nothing_shared(&[], true)]
    #[case::bottom_shared(&[1], false)]
    fn a_stack_with_drafts_is_marked_ready_as_one_until_a_member_is_shared(
        #[case] shared: &[u64],
        #[case] offered: bool,
    ) {
        let contexts = [
            pr(REPO, 1, "a", "main"),
            with(PrState::Draft, pr(REPO, 2, "b", "a")),
            with(PrState::Draft, pr(REPO, 3, "c", "b")),
        ]
        .map(Context::PullRequest);
        let shared = shared
            .iter()
            .map(|&number| ThreadId::for_pull_request(REPO, number))
            .collect();
        let actions = ready_stack_actions(&contexts, &shared);
        let expected = offered.then(|| Action::MarkReady {
            repo: REPO.to_owned(),
            numbers: vec![1, 2, 3],
            share: true,
        });
        for number in 1..=3 {
            assert_eq!(actions.get(&(REPO, number)), expected.as_ref());
        }
    }
}
