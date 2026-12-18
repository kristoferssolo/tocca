use crate::{
    domain::{
        Context, ContextMark, ContextStatus, Mark, StatusCategory, Thread, ThreadId, Ticket,
        TicketKey, Turn,
    },
    engine::{incoming_at, slack_turn},
    sync::state::CachedInputs,
};
use std::{collections::HashSet, sync::Arc};

impl CachedInputs {
    /// Context keys whose stored mark no longer holds in `threads`. Contexts
    /// that are not present keep their marks, as their source may be down,
    /// except a merged DM row from before each DM message stood alone, which
    /// never comes back once a sync replaced it.
    pub(in crate::sync) fn lapsed_context_marks(&self, threads: &[Arc<Thread>]) -> Vec<String> {
        if self.context_marks.is_empty() {
            return Vec::new();
        }
        let has_merged_dm_marks = self.context_marks.keys().any(|key| is_merged_dm_key(key));
        let mut present = HashSet::new();
        let mut lapsed = Vec::new();
        let mut key_buf = String::new();
        for context in threads.iter().flat_map(|thread| &thread.contexts) {
            let need_key = context.manual.is_none() || has_merged_dm_marks;
            if !need_key {
                continue;
            }
            context.context.write_key(&mut key_buf);
            if has_merged_dm_marks && is_merged_dm_key(&key_buf) {
                present.insert(key_buf.clone());
            }
            if context.manual.is_none() && self.context_marks.contains_key(key_buf.as_str()) {
                lapsed.push(key_buf.clone());
            }
        }
        if has_merged_dm_marks {
            for key in self.context_marks.keys() {
                if is_merged_dm_key(key) && !present.contains(key.as_str()) {
                    lapsed.push(key.clone());
                }
            }
        }
        lapsed
    }

    /// Done marks that keep what the user already answered in merged DM rows
    /// answered once `incoming` Slack contexts replace them.
    ///
    /// Before each DM message stood alone, a DM's top-level messages were one
    /// row with an empty `thread_ts`, answered by the user's latest message
    /// or settled with its thread. Each message of the same DM that now
    /// stands alone, has no status of its own, and saw nothing after that
    /// answer or settle gets Done, so the split does not bring old asks back.
    /// The marks lapse like any other once someone writes there again.
    pub(in crate::sync) fn merged_dm_marks(
        &self,
        incoming: &[Context],
    ) -> Vec<(String, ContextMark)> {
        let mut carried = Vec::new();
        for context in &self.contexts {
            let Context::Slack(merged) = context else {
                continue;
            };
            if !merged.thread_ts.is_empty() {
                continue;
            }
            let answered = merged
                .messages
                .iter()
                .filter(|message| message.from_me)
                .map(|message| message.at)
                .max();
            let settled = [
                Some(ThreadId::for_slack_thread(&merged.channel_id, "")),
                merged.ticket.as_ref().map(ThreadId::for_ticket),
            ]
            .into_iter()
            .flatten()
            .filter_map(|id| match self.marks.get(&id) {
                Some(Mark::Settled { at }) => Some(*at),
                _ => None,
            })
            .max();
            let Some(cutoff) = answered.max(settled) else {
                continue;
            };
            for split in incoming {
                let Context::Slack(slack) = split else {
                    continue;
                };
                if slack.channel_id != merged.channel_id || slack.thread_ts.is_empty() {
                    continue;
                }
                let auto = slack_turn(slack);
                if auto == Turn::Done || slack.messages.iter().any(|message| message.at > cutoff) {
                    continue;
                }
                let key = split.key();
                if self.context_marks.contains_key(&key)
                    || carried.iter().any(|(known, _)| *known == key)
                {
                    continue;
                }
                let at = incoming_at(split).map_or(cutoff, |incoming| incoming.max(cutoff));
                carried.push((
                    key,
                    ContextMark {
                        status: ContextStatus::Done,
                        auto,
                        at,
                    },
                ));
            }
        }
        carried
    }

    /// The tickets Start would move by the cache that `incoming` Jira
    /// contexts show past to do and still the user's, such as after a move
    /// made in Jira itself.
    /// A ticket the cache lacks, or that is a placeholder on either side,
    /// has no known move.
    pub(in crate::sync) fn tickets_left_to_do(&self, incoming: &[Context]) -> Vec<TicketKey> {
        self.moved_tickets(incoming, |category| category == StatusCategory::ToDo)
    }

    /// The user's tickets that are past to do by the cache and that
    /// `incoming` Jira contexts show back in to do, under the same conditions
    /// as [`Self::tickets_left_to_do`]
    pub(in crate::sync) fn tickets_returned_to_do(&self, incoming: &[Context]) -> Vec<TicketKey> {
        self.moved_tickets(incoming, |category| category != StatusCategory::ToDo)
    }

    /// The user's tickets whose cached category is on the `from` side and
    /// whose category in `incoming` is not
    fn moved_tickets(
        &self,
        incoming: &[Context],
        from: impl Fn(StatusCategory) -> bool,
    ) -> Vec<TicketKey> {
        fn mine(contexts: &[Context]) -> impl Iterator<Item = &Ticket> {
            contexts.iter().filter_map(|context| match context {
                Context::Ticket(ticket) if !ticket.not_mine && ticket.unavailable.is_none() => {
                    Some(ticket)
                }
                _ => None,
            })
        }
        let before = mine(&self.contexts)
            .filter(|ticket| from(ticket.category))
            .map(|ticket| &ticket.key)
            .collect::<HashSet<_>>();
        if before.is_empty() {
            return Vec::new();
        }
        mine(incoming)
            .filter(|ticket| !from(ticket.category) && before.contains(&ticket.key))
            .map(|ticket| ticket.key.clone())
            .collect()
    }
}

/// Whether `key` is the [`Context::key`] of a merged DM row: a Slack
/// conversation without a `thread_ts`.
fn is_merged_dm_key(key: &str) -> bool {
    key.strip_prefix("slack:")
        .is_some_and(|rest| rest.ends_with('/'))
}
