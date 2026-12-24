//! The step the user chose, and what takes over once it is gone.

use crate::{
    domain::ThreadId,
    ui::attention::items::{self, Item},
};

/// The step the user chose, and the list it was chosen from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Choice {
    id: Option<String>,
    /// Every step with its item
    order: Vec<(String, ThreadId)>,
}

impl Choice {
    pub fn new(id: Option<String>, items: &[Item]) -> Self {
        Self {
            id,
            order: items::steps(items)
                .map(|step| (step.id.clone(), step.thread.id.clone()))
                .collect(),
        }
    }

    /// The step to show among `items`: the chosen one, or once it is gone the
    /// one that followed it. That stays on the item while it still asks for
    /// something, then moves to the next item, else to the one before. A
    /// choice that never was, or a list without any of these, gives `None`.
    fn resolve(&self, items: &[Item]) -> Option<String> {
        let step = |id: &str| items::steps(items).find(|step| step.id == id);
        let chosen = self.id.as_ref()?;
        if step(chosen).is_some() {
            return Some(chosen.clone());
        }
        let at = self.order.iter().position(|(id, _)| id == chosen)?;
        let (before, rest) = self.order.split_at_checked(at)?;
        let (_, item) = rest.first()?;
        let first_of = |item: &ThreadId| {
            let found = items.iter().find(|listed| listed.thread.id == *item)?;
            found.steps.first()
        };
        let same = |entry: &&(String, ThreadId)| entry.1 == *item;
        rest.iter()
            .filter(same)
            .find_map(|(id, _)| step(id))
            // The user's own work takes over from what waited on the item, so
            // it alone does not hold them there.
            .or_else(|| {
                first_of(item).filter(|first| {
                    first.kind.group().is_immediate()
                        || self.order.iter().any(|(id, _)| *id == first.id)
                })
            })
            .or_else(|| rest.iter().find_map(|(_, item)| first_of(item)))
            .or_else(|| before.iter().rev().find_map(|(_, item)| first_of(item)))
            .map(|step| step.id.clone())
    }

    /// The step to show, or the first one when the choice says nothing
    #[must_use]
    pub fn resolve_or_first(&self, items: &[Item]) -> Option<String> {
        self.resolve(items)
            .or_else(|| items::steps(items).next().map(|step| step.id.clone()))
    }

    /// Whether `id` is the chosen step
    #[must_use]
    pub fn is(&self, id: &str) -> bool {
        self.id.as_deref() == Some(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{
        attention::requests::{self, Request},
        tests::fixture_threads,
    };
    use claims::assert_some;
    use rstest::rstest;
    use std::sync::Arc;

    /// Items named by the letter their steps start with, such as `a1`
    fn named(steps: &[&str]) -> Vec<Item> {
        let threads = fixture_threads()
            .into_iter()
            .map(Arc::new)
            .collect::<Vec<_>>();
        let any = assert_some!(requests::requests(&threads).into_iter().next());
        let requests = steps
            .iter()
            .map(|id| {
                let mut thread = (*any.thread).clone();
                thread.id = ThreadId::from_stored(id.chars().take(1).collect());
                Request {
                    id: (*id).to_owned(),
                    thread: Arc::new(thread),
                    ..any.clone()
                }
            })
            .collect::<Vec<_>>();
        items::items(&[], &requests)
    }

    #[rstest]
    #[case::kept_wherever_it_moves("b1", &["c1", "b1", "a1"], Some("b1"))]
    #[case::gone_goes_on_with_its_item("b1", &["a1", "b2", "c1"], Some("b2"))]
    #[case::last_of_its_item_takes_up_a_skipped_one("b2", &["a1", "b1", "c1"], Some("b1"))]
    #[case::finished_item_hands_over_to_the_next("b2", &["a1", "c1"], Some("c1"))]
    #[case::last_item_hands_over_to_the_one_before("c1", &["a1", "b1", "b2"], Some("b1"))]
    #[case::a_new_list("b1", &["x1"], None)]
    fn the_choice_survives_changes_to_the_list(
        #[case] chosen: &str,
        #[case] steps: &[&str],
        #[case] expected: Option<&str>,
    ) {
        let before = named(&["a1", "b1", "b2", "c1"]);
        let choice = Choice::new(Some(chosen.to_owned()), &before);
        assert_eq!(choice.resolve(&named(steps)).as_deref(), expected);
    }
}
