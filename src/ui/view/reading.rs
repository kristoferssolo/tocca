//! Reading state, dwell tracking, message grouping, review previews, folding, and mentions.

use crate::{
    domain::{Context, Message, PrRole, PrState, PullRequest, SlackThread, Thread, ThreadContext},
    engine,
    mrkdwn::{Block, Span},
};
use jiff::{SignedDuration, Timestamp};
use std::{collections::HashMap, sync::Arc};

/// Messages after the user's last reply.
#[must_use]
pub fn after_mine(messages: &[Message]) -> &[Message] {
    let start = messages
        .iter()
        .rposition(|message| message.from_me)
        .map_or(0, |mine| mine.saturating_add(1));
    messages.get(start..).unwrap_or_default()
}

/// Messages after the user's last reply in a Slack thread.
#[must_use]
pub fn unanswered(slack: &SlackThread) -> &[Message] {
    after_mine(&slack.messages)
}

/// Whether any context of `thread` is unread
#[must_use]
pub fn is_unread(thread: &Thread) -> bool {
    thread
        .contexts
        .iter()
        .any(|context| context.unread.is_some())
}

/// How many of `threads` are unread, which the Todo switch highlights
#[must_use]
pub fn unread_count(threads: &[Arc<Thread>]) -> usize {
    threads.iter().filter(|thread| is_unread(thread)).count()
}

/// The keys of the contexts at `indexes` of `thread` that can be read or
/// unread: all but notes
#[must_use]
pub fn readable_keys(thread: &Thread, indexes: impl IntoIterator<Item = usize>) -> Vec<String> {
    indexes
        .into_iter()
        .filter_map(|index| thread.contexts.get(index))
        .filter(|context| !matches!(context.context, Context::Note(_)))
        .map(|context| context.context.key())
        .collect()
}

/// The latest activity by someone else in the contexts at `indexes` of
/// `thread`, as unread state counts it
#[must_use]
pub fn latest_activity(thread: &Thread, indexes: &[usize]) -> Option<Timestamp> {
    indexes
        .iter()
        .filter_map(|&index| thread.contexts.get(index))
        .filter_map(engine::latest_activity)
        .max()
}

/// The unread contexts of `threads` whose keys `wanted` accepts, each with
/// the latest activity the user sees in it, which marking it read reads
/// through
#[must_use]
pub fn unread_activity<'a>(
    threads: impl IntoIterator<Item = &'a Thread>,
    wanted: impl Fn(&str) -> bool,
) -> Vec<(String, Option<Timestamp>)> {
    threads
        .into_iter()
        .flat_map(|thread| &thread.contexts)
        .filter(|context| context.unread.is_some())
        .map(|context| (context.context.key(), engine::latest_activity(context)))
        .filter(|(key, _)| wanted(key))
        .collect()
}

/// How long a tab stays in view before it counts as read, in milliseconds
pub const READ_DWELL_MS: u32 = 1000;

/// Waits for a shown tab to stay in view for [`READ_DWELL_MS`] before it
/// counts as read. Showing another tab, or new activity in the shown one,
/// starts a new wait, and a wait that ends after that is stale.
#[derive(Debug, Default)]
pub struct Dwell {
    serial: u64,
    shown: Vec<String>,
    /// [`HandUnread::serial`] when the wait started
    hand_serial: u64,
}

impl Dwell {
    /// Starts a wait for the contexts with `keys`, returning its serial.
    pub fn show(&mut self, keys: Vec<String>, hand: &HandUnread) -> u64 {
        self.serial = self.serial.wrapping_add(1);
        self.shown = keys;
        self.hand_serial = hand.serial;
        self.serial
    }

    /// The contexts to mark read when the wait `serial` ends, or `None` when
    /// another wait started since. Contexts the user marked unread during
    /// the wait stay unread.
    #[must_use]
    pub fn due(&self, serial: u64, hand: &HandUnread) -> Option<Vec<String>> {
        (serial == self.serial).then(|| {
            self.shown
                .iter()
                .filter(|key| !hand.marked_since(key, self.hand_serial))
                .cloned()
                .collect()
        })
    }
}

/// When the user last marked each context unread by hand, so a [`Dwell`]
/// that started before does not read it right away
#[derive(Debug, Default, PartialEq, Eq)]
pub struct HandUnread {
    serial: u64,
    marked: HashMap<String, u64>,
}

impl HandUnread {
    /// Records that the user marked the contexts with `keys` unread
    pub fn mark(&mut self, keys: &[String]) {
        self.serial = self.serial.wrapping_add(1);
        for key in keys {
            self.marked.insert(key.clone(), self.serial);
        }
    }

    fn marked_since(&self, key: &str, serial: u64) -> bool {
        self.marked.get(key).is_some_and(|&marked| marked > serial)
    }
}

/// The first message someone else wrote after `since`, which a "New"
/// divider sits above
#[must_use]
pub fn first_unread(messages: &[Message], since: Option<Timestamp>) -> Option<usize> {
    let since = since?;
    messages
        .iter()
        .position(|message| !message.from_me && message.at > since)
}

/// How long a pause starts a new group of messages under the same author.
const MESSAGE_GROUP_GAP: SignedDuration = SignedDuration::from_mins(10);

/// Whether the message at `index` shows its author line: the first message,
/// one by another author, or one after a pause of over ten minutes.
#[must_use]
pub fn starts_group(messages: &[Message], index: usize) -> bool {
    let previous = index.checked_sub(1).and_then(|before| messages.get(before));
    let (Some(previous), Some(message)) = (previous, messages.get(index)) else {
        return true;
    };
    previous.author.id != message.author.id
        || message.at.duration_since(previous.at) > MESSAGE_GROUP_GAP
}

/// A Slack conversation as an expanded item shows it: the `earlier`
/// messages, then the unanswered `new` ones.
#[derive(Debug, PartialEq, Eq)]
pub struct SlackHistory<'a> {
    pub earlier: &'a [Message],
    pub new: &'a [Message],
    /// Hide `earlier` behind a toggle. A thread the user started shows in
    /// full, and so does one with nothing new.
    pub fold: bool,
}

#[must_use]
pub fn slack_history(slack: &SlackThread) -> SlackHistory<'_> {
    let new = unanswered(slack);
    let (earlier, _) = slack
        .messages
        .split_at(slack.messages.len().saturating_sub(new.len()));
    let started_by_me = slack
        .messages
        .first()
        .is_some_and(|message| message.from_me);
    SlackHistory {
        earlier,
        new,
        fold: !started_by_me && !new.is_empty() && !earlier.is_empty(),
    }
}

/// Only open reviews can be the focus of PR reviews.
pub const fn open_review(entry: &ThreadContext) -> Option<&PullRequest> {
    match &entry.context {
        Context::PullRequest(pr)
            if matches!(pr.role, PrRole::Reviewer { .. })
                && matches!(pr.state, PrState::Open | PrState::Draft) =>
        {
            Some(pr)
        }
        _ => None,
    }
}

/// A review with no other tabs can use the item's title and toolbar for its PR.
pub const fn single_review(thread: &Thread) -> Option<&PullRequest> {
    match thread.contexts.as_slice() {
        [entry] => open_review(entry),
        _ => None,
    }
}

/// Drop a leading ticket label only when the same key appears in the metadata.
pub fn review_title(pr: &PullRequest) -> &str {
    pr.ticket
        .as_ref()
        .and_then(|key| pr.title.strip_prefix(key.as_str()))
        .and_then(|rest| rest.strip_prefix(':'))
        .map(str::trim_start)
        .filter(|title| !title.is_empty())
        .unwrap_or(&pr.title)
}

/// Lines of a review's opening paragraph its preview shows.
const REVIEW_PREVIEW_LINES: usize = 3;

/// The opening paragraph of a review under its headings, up to
/// [`REVIEW_PREVIEW_LINES`] lines of source text, or `None` when that is the
/// whole description. A code block or table that does not fit is left out,
/// unless the body opens with it; then its first lines or rows show.
pub fn review_preview(blocks: &[Block]) -> Option<Vec<Block>> {
    // GitHub headings are bold lines followed by a gap, which the parser drops
    // before a code block. Inline code and links lose the surrounding bold
    // style when parsed as mrkdwn.
    let mut body = blocks;
    while let [Block::Line(spans), rest @ ..] = body
        && let [Block::Gap | Block::Code(_), ..] = rest
        && spans.iter().all(|span| match span {
            Span::Text { style, .. } => style.bold,
            _ => true,
        })
    {
        body = rest.strip_prefix(&[Block::Gap]).unwrap_or(rest);
    }
    let headings = blocks.len().saturating_sub(body.len());
    let mut preview = blocks.iter().take(headings).cloned().collect::<Vec<_>>();
    if let [Block::Code(code), ..] = body
        && code.lines().count() > REVIEW_PREVIEW_LINES
    {
        let opening = code.lines().take(REVIEW_PREVIEW_LINES).collect::<Vec<_>>();
        preview.push(Block::Code(opening.join("\n")));
        return Some(preview);
    }
    if let [table @ Block::Table { head, rows }, ..] = body
        && block_lines(table) > REVIEW_PREVIEW_LINES
    {
        let kept = REVIEW_PREVIEW_LINES.saturating_sub(usize::from(head.is_some()));
        preview.push(Block::Table {
            head: head.clone(),
            rows: rows.iter().take(kept).cloned().collect(),
        });
        return Some(preview);
    }
    let mut shown = 0_usize;
    for block in body {
        shown = shown.saturating_add(block_lines(block));
        if matches!(block, Block::Gap) || shown > REVIEW_PREVIEW_LINES {
            break;
        }
        preview.push(block.clone());
    }
    (!preview.is_empty() && preview.len() < blocks.len()).then_some(preview)
}

/// Lines of source text in `block`: each line of a code block, each row of
/// a table, a suggested change's heading and each of its lines, none for a
/// gap.
fn block_lines(block: &Block) -> usize {
    match block {
        Block::Code(code) => code.lines().count().max(1),
        Block::Suggestion { removed, added } => {
            removed.len().saturating_add(added.len()).saturating_add(1)
        }
        Block::Table { head, rows } => rows.len().saturating_add(usize::from(head.is_some())),
        Block::Gap => 0,
        Block::Line(_) | Block::Quote(_) | Block::Item { .. } | Block::Attachment { .. } => 1,
    }
}

/// Lines a description may run to before it folds.
const FOLD_AFTER_LINES: usize = 12;
/// Lines a folded description still shows.
const FOLDED_LINES: usize = 6;

/// How many of a description's `blocks` show while it is folded, or `None`
/// when it is short enough to show whole. A code block counts each of its
/// lines; at least one block shows.
#[must_use]
pub fn folded_len(blocks: &[Block]) -> Option<usize> {
    if blocks.iter().map(block_lines).sum::<usize>() <= FOLD_AFTER_LINES {
        return None;
    }
    let mut shown = 0_usize;
    let mut count = 0_usize;
    for block in blocks {
        shown = shown.saturating_add(block_lines(block));
        if shown > FOLDED_LINES && count > 0 {
            break;
        }
        count = count.saturating_add(1);
    }
    while count > 1 && matches!(blocks.get(count.saturating_sub(1)), Some(Block::Gap)) {
        count = count.saturating_sub(1);
    }
    Some(count)
}

/// Splits `text` around mentions of the user: `@` followed by one of `names`
/// in any case. An `@` inside a word, as in an email address, and a name that
/// runs on into a longer word do not count. Each part says whether it is a
/// mention.
#[must_use]
pub fn mention_parts<'a>(text: &'a str, names: &[String]) -> Vec<(&'a str, bool)> {
    if text.is_empty() {
        return Vec::new();
    }
    if names.is_empty() || !text.contains('@') {
        return vec![(text, false)];
    }
    let mut parts = Vec::new();
    let mut consumed = 0_usize;
    for (at, _) in text.match_indices('@') {
        if at < consumed {
            continue;
        }
        let before = text.get(..at).and_then(|before| before.chars().next_back());
        if before.is_some_and(char::is_alphanumeric) {
            continue;
        }
        let Some(rest) = text.get(at..).and_then(|rest| rest.strip_prefix('@')) else {
            continue;
        };
        let Some(length) = names
            .iter()
            .filter_map(|name| mention_len(rest, name))
            .max()
        else {
            continue;
        };
        let end = text.len().saturating_sub(rest.len()).saturating_add(length);
        if let Some(plain) = text.get(consumed..at).filter(|plain| !plain.is_empty()) {
            parts.push((plain, false));
        }
        if let Some(mention) = text.get(at..end) {
            parts.push((mention, true));
        }
        consumed = end;
    }
    if let Some(plain) = text.get(consumed..).filter(|plain| !plain.is_empty()) {
        parts.push((plain, false));
    }
    parts
}

/// Returns the matched byte length in `rest` when `rest` starts with the whole
/// of `name`, in any case.
fn mention_len(rest: &str, name: &str) -> Option<usize> {
    if name.is_empty() {
        return None;
    }
    let matched = if name.is_ascii() {
        let candidate = rest.get(..name.len())?;
        if !candidate.eq_ignore_ascii_case(name) {
            return None;
        }
        name.len()
    } else {
        let mut name_lower = name.chars().flat_map(char::to_lowercase).peekable();
        let mut end = 0_usize;
        for ch in rest.chars() {
            for lower in ch.to_lowercase() {
                if name_lower.next() != Some(lower) {
                    return None;
                }
            }
            end = end.saturating_add(ch.len_utf8());
            if name_lower.peek().is_none() {
                break;
            }
        }
        if name_lower.peek().is_some() {
            return None;
        }
        end
    };
    let after = rest.get(matched..)?;
    let continues = after
        .chars()
        .next()
        .is_some_and(|next| next.is_alphanumeric() || matches!(next, '_' | '-'));
    (!continues).then_some(matched)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::{ChannelKind, Person},
        mrkdwn,
        ui::view::tests::ts,
    };
    use claims::assert_some;
    use rstest::rstest;

    #[rstest]
    #[case::started_by_me(&[true, false, false], 1, 2, false)]
    #[case::started_by_someone_else(&[false, true, false], 2, 1, true)]
    #[case::nothing_new(&[false, true], 2, 0, false)]
    #[case::never_replied(&[false, false], 0, 2, false)]
    fn slack_history_folds_only_others_threads_with_news(
        #[case] from_me: &[bool],
        #[case] earlier: usize,
        #[case] new: usize,
        #[case] fold: bool,
    ) {
        let slack = SlackThread {
            channel_id: "C-TOWERS".to_owned(),
            channel_name: "tower-planning".to_owned(),
            kind: ChannelKind::Channel,
            thread_ts: "1.000100".to_owned(),
            permalink: "https://example.test/slack/towers".to_owned(),
            messages: from_me
                .iter()
                .map(|&from_me| Message {
                    author: Person {
                        id: "pat".to_owned(),
                        name: "Pat".to_owned(),
                    },
                    from_me,
                    text: "How tall is the tower?".to_owned(),
                    at: ts("2026-12-10T12:00:00Z"),
                    url: None,
                    mentions_me: false,
                })
                .collect(),
            ticket: None,
            skipped: 0,
            skipped_mention_at: None,
        };
        let history = slack_history(&slack);
        assert_eq!(
            (history.earlier.len(), history.new.len(), history.fold),
            (earlier, new, fold)
        );
    }

    #[rstest]
    #[case::first_message(&[("pat", "12:00")], 0, true)]
    #[case::same_author_soon_after(&[("pat", "12:00"), ("pat", "12:09")], 1, false)]
    #[case::another_author(&[("pat", "12:00"), ("sam", "12:01")], 1, true)]
    #[case::after_a_pause(&[("pat", "12:00"), ("pat", "12:11")], 1, true)]
    fn messages_group_by_author_until_a_pause(
        #[case] sent: &[(&str, &str)],
        #[case] index: usize,
        #[case] expected: bool,
    ) {
        let messages = sent
            .iter()
            .map(|&(author, at)| Message {
                author: Person {
                    id: author.to_owned(),
                    name: author.to_owned(),
                },
                from_me: false,
                text: "Ready?".to_owned(),
                at: ts(&format!("2026-12-10T{at}:00Z")),
                url: None,
                mentions_me: false,
            })
            .collect::<Vec<_>>();
        assert_eq!(starts_group(&messages, index), expected);
    }

    #[rstest]
    #[case::inline_code("*Changes to `api`*")]
    #[case::link("*<https://example.com/ORB-2184|ORB-2184>*")]
    #[case::stacked("*Summary*\n\n*Why*")]
    fn review_preview_includes_the_paragraph_after_headings(#[case] heading: &str) {
        let opening = format!("{heading}\n\nKeeps contacts on edits.");
        let blocks = mrkdwn::parse(&format!("{opening}\n\nMore details."));
        assert_eq!(review_preview(&blocks), Some(mrkdwn::parse(&opening)));
    }

    #[rstest]
    #[case::long_code_after_prose("Intro\n```\n1\n2\n3\n```\nClosing", Some("Intro"))]
    #[case::short_code_fits("Intro\n```\n1\n2\n```\nClosing", Some("Intro\n```\n1\n2\n```"))]
    #[case::whole_description_fits("Intro\n```\n1\n```\nClosing", None)]
    #[case::opens_with_long_code("```\n1\n2\n3\n4\n```\nClosing", Some("```\n1\n2\n3\n```"))]
    #[case::only_long_code("```\n1\n2\n3\n4\n```", Some("```\n1\n2\n3\n```"))]
    #[case::heading_over_code(
        "*Usage*\n\n```\n1\n2\n3\n```\nClosing",
        Some("*Usage*\n```\n1\n2\n3\n```")
    )]
    #[case::long_paragraph("1\n2\n3\n4", Some("1\n2\n3"))]
    #[case::opens_with_long_table(
        "| a |\n| --- |\n| 1 |\n| 2 |\n| 3 |\nClosing",
        Some("| a |\n| --- |\n| 1 |\n| 2 |")
    )]
    #[case::heading_over_long_table(
        "*Usage*\n\n| 1 |\n| 2 |\n| 3 |\n| 4 |",
        Some("*Usage*\n\n| 1 |\n| 2 |\n| 3 |")
    )]
    fn review_preview_counts_lines_of_code(#[case] text: &str, #[case] expected: Option<&str>) {
        assert_eq!(
            review_preview(&mrkdwn::parse(text)),
            expected.map(mrkdwn::parse)
        );
    }

    #[rstest]
    #[case::short("one\ntwo\n\nthree", None)]
    #[case::long_text(&"line\n".repeat(20), Some(6))]
    #[case::drops_a_trailing_gap("a\nb\nc\nd\ne\nf\n\ng\nh\ni\nj\nk\nl\nm", Some(6))]
    #[case::long_code_block(&format!("Intro\n```\n{}```", "x\n".repeat(30)), Some(1))]
    fn long_descriptions_fold_to_their_first_lines(
        #[case] text: &str,
        #[case] expected: Option<usize>,
    ) {
        assert_eq!(folded_len(&mrkdwn::parse(text)), expected);
    }

    #[rstest]
    #[case::display_name("by @Anete Bērziņa in", &[("by ", false), ("@Anete Bērziņa", true), (" in", false)])]
    #[case::login_any_case("@AneteB, see", &[("@AneteB", true), (", see", false)])]
    #[case::two_mentions("@aneteb and @Anete Bērziņa", &[("@aneteb", true), (" and ", false), ("@Anete Bērziņa", true)])]
    #[case::longer_login("@aneteb2 asked", &[("@aneteb2 asked", false)])]
    #[case::email("mail anete@aneteb.dev", &[("mail anete@aneteb.dev", false)])]
    #[case::someone_else("by @Pat Ozols", &[("by @Pat Ozols", false)])]
    fn mentions_of_the_user_are_split_out(#[case] text: &str, #[case] expected: &[(&str, bool)]) {
        let names = ["Anete Bērziņa".to_owned(), "aneteb".to_owned()];
        assert_eq!(mention_parts(text, &names), expected);
    }

    #[test]
    fn a_tab_shown_briefly_is_not_read() {
        let hand = HandUnread::default();
        let mut dwell = Dwell::default();
        let first = dwell.show(vec!["slack:C1/1.0".to_owned()], &hand);
        let second = dwell.show(vec!["ticket:OPS-7".to_owned()], &hand);
        assert_eq!(
            dwell.due(first, &hand),
            None,
            "the user moved on before the wait ended"
        );
        assert_eq!(
            dwell.due(second, &hand),
            Some(vec!["ticket:OPS-7".to_owned()])
        );

        // New activity in the same tab starts the wait over
        let again = dwell.show(vec!["ticket:OPS-7".to_owned()], &hand);
        assert_eq!(dwell.due(second, &hand), None);
        assert_some!(dwell.due(again, &hand));
    }

    #[test]
    fn marking_a_shown_tab_unread_outlasts_the_wait() {
        let mut hand = HandUnread::default();
        hand.mark(&["slack:C1/1.0".to_owned()]);
        let mut dwell = Dwell::default();
        let keys = vec!["slack:C1/1.0".to_owned(), "ticket:OPS-7".to_owned()];
        let wait = dwell.show(keys, &hand);
        assert_eq!(
            dwell.due(wait, &hand),
            Some(vec!["slack:C1/1.0".to_owned(), "ticket:OPS-7".to_owned()]),
            "a mark from before the wait does not keep it unread"
        );

        hand.mark(&["ticket:OPS-7".to_owned()]);
        assert_eq!(
            dwell.due(wait, &hand),
            Some(vec!["slack:C1/1.0".to_owned()])
        );
    }

    #[rstest]
    #[case::never_read(None, None)]
    #[case::before_others_wrote(Some("2026-12-10T10:30:00Z"), Some(1))]
    #[case::after_the_first(Some("2026-12-10T11:00:00Z"), Some(3))]
    #[case::after_everything(Some("2026-12-10T12:00:00Z"), None)]
    fn the_new_divider_sits_above_the_first_message_others_wrote(
        #[case] since: Option<&str>,
        #[case] expected: Option<usize>,
    ) {
        let message = |from_me: bool, at: &str| Message {
            author: Person {
                id: if from_me { "me" } else { "pat" }.to_owned(),
                name: "Pat".to_owned(),
            },
            from_me,
            text: "Rollout plan?".to_owned(),
            at: ts(at),
            url: None,
            mentions_me: false,
        };
        let messages = [
            message(true, "2026-12-10T10:00:00Z"),
            message(false, "2026-12-10T10:45:00Z"),
            message(true, "2026-12-10T11:30:00Z"),
            message(false, "2026-12-10T11:40:00Z"),
        ];
        assert_eq!(first_unread(&messages, since.map(ts)), expected);
    }
}
