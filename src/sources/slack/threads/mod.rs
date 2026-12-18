//! Threads and DM messages from the lookback window that involve the user.
//!
//! Without `search:read`, the only way to find them is to read the history of
//! every conversation the user is in. `conversations.history` returns
//! top-level messages and thread parents with their reply counts and
//! repliers, which is enough to decide which threads to read in full with
//! `conversations.replies`.
//!
//! What this cannot see:
//!
//! - A thread whose parent is older than the window, unless a reply in the
//!   window was also sent to the channel.
//! - A mention in a reply of a channel thread the user neither started, was
//!   mentioned in at the top, nor replied to, unless Slack cut the list of
//!   repliers short, in which case the thread is read to check.
//! - Mentions of a user group, `@here`, or `@channel`.

mod plan;
#[cfg(test)]
mod tests;

use crate::{
    domain::{ChannelKind, SlackThread},
    sources::slack::{
        PAGE_SIZE, SlackClient, SlackError,
        conversations::{self, Conversation, ConversationPage},
        error,
        messages::{self, MessagePage, SlackMessage},
        review::SharedPullRequests,
        threads::plan::{Plan, dm_roots, plan},
    },
};
use dioxus::logger::tracing::debug;
use jiff::Timestamp;

const REPLIES: &str = "conversations.replies";

/// The name the Jira app posts under
const JIRA_APP: &str = "Jira";

/// How many of a thread's most recent messages a [`SlackThread`] keeps.
const MAX_MESSAGES: usize = 20;

impl SlackClient {
    /// Slack threads and DM messages from the lookback window that involve
    /// the user, in the order Slack lists the conversations.
    ///
    /// - In a channel, a thread involves the user if the user wrote or was
    ///   mentioned in any of its messages. A message without replies is a
    ///   thread of its own.
    /// - In a DM or group DM, every thread does, and each top-level message
    ///   without replies is a thread of its own. The user's top-level
    ///   messages that name no work join the messages naming none that they
    ///   answer, and nothing else.
    ///
    /// Channels passed to [`Self::excluding`] are left out.
    ///
    /// Each thread's `thread_ts` and permalink are those of its first
    /// message, so it keeps its identity across syncs. It keeps its most
    /// recent messages after the first, oldest first, and its ticket is the
    /// first key found in its own messages.
    ///
    /// # Errors
    ///
    /// Any [`SlackError`] from a request, or
    /// [`SlackError::InvalidTimestamp`] for a message whose `ts` cannot be
    /// read. One failure fails the whole sync rather than hiding a thread,
    /// except a conversation whose history the token cannot read, which is
    /// logged and skipped.
    pub async fn threads(&self) -> Result<Vec<SlackThread>, SlackError> {
        self.threads_since(self.oldest()).await
    }

    async fn threads_since(&self, oldest: Timestamp) -> Result<Vec<SlackThread>, SlackError> {
        let (threads, _) = self.threads_and_shared_since(oldest, None).await?;
        Ok(threads)
    }

    #[cfg(feature = "sync")]
    pub(super) async fn threads_and_shared_pull_requests(
        &self,
        review_channel_id: &str,
    ) -> Result<(Vec<SlackThread>, SharedPullRequests), SlackError> {
        let oldest = self.oldest();
        let (threads, shared) = self
            .threads_and_shared_since(oldest, Some(review_channel_id))
            .await?;
        let shared = match shared {
            Some(shared) => shared,
            None => self.shared_since(review_channel_id, oldest).await?,
        };
        Ok((threads, shared))
    }

    async fn threads_and_shared_since(
        &self,
        oldest: Timestamp,
        review_channel_id: Option<&str>,
    ) -> Result<(Vec<SlackThread>, Option<SharedPullRequests>), SlackError> {
        let query = [
            ("types", conversations::TYPES),
            ("exclude_archived", "true"),
            ("limit", PAGE_SIZE),
        ];
        let conversations = self
            .get_all::<ConversationPage>(conversations::METHOD, &query)
            .await?;
        let projects = self.project_prefixes();
        let mut threads = Vec::new();
        let mut shared = None;
        // An excluded review channel is still read for its posts, through the
        // caller's fallback for a channel not listed here.
        let included = conversations
            .iter()
            .filter(|conversation| !conversation.is_listed_in(&self.excluded_channels));
        for conversation in included {
            let history = match self.history(&conversation.id, oldest).await {
                Ok(history) => history,
                Err(error) if unreadable(&error) => {
                    // Every poll asks again, so this stays out of the default log
                    debug!(
                        failure = %error.failure_kind(),
                        "Skipping an unreadable Slack conversation"
                    );
                    continue;
                }
                Err(error) => return Err(error),
            };
            if review_channel_id == Some(conversation.id.as_str()) {
                shared = Some(SharedPullRequests::from_messages(&history)?);
            }
            if !history.is_empty() {
                threads.extend(
                    self.conversation_threads(conversation, history, &projects)
                        .await?,
                );
            }
        }
        Ok((threads, shared))
    }

    async fn conversation_threads(
        &self,
        conversation: &Conversation,
        mut history: Vec<SlackMessage>,
        projects: &[&str],
    ) -> Result<Vec<SlackThread>, SlackError> {
        let other_person = match &conversation.user {
            Some(user) if conversation.is_direct() => Some(self.name(user).await?),
            _ => None,
        };
        let channel_name = conversation.display_name(other_person);
        // The ticket itself shows what the Jira app reports, so its messages
        // never start or join a conversation.
        let jira_app =
            conversation.kind() == ChannelKind::DirectMessage && channel_name == JIRA_APP;
        if jira_app {
            history.retain(|message| !message.is_from_bot());
        }
        let Plan {
            top_level,
            single,
            threads: parents,
        } = plan(conversation.is_direct(), history, &self.user_id);
        let mut threads = Vec::new();
        let roots = dm_roots(top_level, &self.user_id, projects);
        for messages in roots
            .into_iter()
            .chain(single.into_iter().map(|message| vec![message]))
        {
            let Some(thread_ts) = messages.first().map(|root| root.ts.clone()) else {
                continue;
            };
            threads.extend(
                self.thread(conversation, &channel_name, thread_ts, messages, projects)
                    .await?,
            );
        }
        for parent in parents {
            let query = [
                ("channel", conversation.id.as_str()),
                ("ts", parent.as_str()),
                ("limit", PAGE_SIZE),
            ];
            let mut replies = self.get_all::<MessagePage>(REPLIES, &query).await?;
            if jira_app {
                replies.retain(|message| !message.is_from_bot());
            }
            let involved = conversation.is_direct()
                || replies
                    .iter()
                    .any(|reply| reply.is_conversation() && reply.involves(&self.user_id));
            if involved {
                threads.extend(
                    self.thread(conversation, &channel_name, parent, replies, projects)
                        .await?,
                );
            }
        }
        Ok(threads)
    }

    /// Maps `messages`, oldest first, to the thread rooted at `thread_ts`.
    /// `None` when no message is one someone wrote.
    async fn thread(
        &self,
        conversation: &Conversation,
        channel_name: &str,
        thread_ts: String,
        messages: Vec<SlackMessage>,
        projects: &[&str],
    ) -> Result<Option<SlackThread>, SlackError> {
        let messages = messages
            .into_iter()
            .filter(SlackMessage::is_conversation)
            .collect::<Vec<_>>();
        if messages.is_empty() {
            return Ok(None);
        }
        let kind = conversation.kind();
        let ticket = messages::ticket(&messages, projects);
        // A mention must still release Settle or Done after it leaves the visible replies.
        let skipped_mention_at = if kind == ChannelKind::Channel {
            messages
                .iter()
                .skip(1)
                .take(messages.len().saturating_sub(MAX_MESSAGES))
                .rfind(|message| {
                    message.user.as_deref() != Some(&self.user_id)
                        && message.involves(&self.user_id)
                })
                .map(|message| error::timestamp(&message.ts))
                .transpose()?
        } else {
            None
        };
        let (messages, skipped) = messages::most_recent(messages, MAX_MESSAGES, true);
        let user_ids = messages
            .iter()
            .flat_map(|message| {
                message
                    .user
                    .as_deref()
                    .into_iter()
                    .chain(message.mentions())
            })
            .collect::<Vec<_>>();
        let (permalink, names) = tokio::try_join!(
            self.permalink(&conversation.id, &thread_ts),
            self.names(user_ids)
        )?;
        let messages = messages
            .into_iter()
            .map(|message| messages::message(message, &names, &self.user_id))
            .collect::<Result<_, SlackError>>()?;
        Ok(Some(SlackThread {
            channel_id: conversation.id.clone(),
            channel_name: channel_name.to_owned(),
            kind,
            thread_ts,
            permalink,
            messages,
            ticket,
            skipped,
            skipped_mention_at,
        }))
    }
}

/// Conversations the user is listed in but whose history the token cannot
/// read, such as a Slack Connect channel owned by another organization.
/// Skipping them keeps one such channel from failing the whole sync.
fn unreadable(error: &SlackError) -> bool {
    match error {
        SlackError::NotInChannel { .. } => true,
        SlackError::Api { code, .. } => {
            matches!(code.as_str(), "channel_not_found" | "access_denied")
        }
        _ => false,
    }
}
