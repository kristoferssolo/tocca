//! Recognizes the Jira app's direct messages about tickets.
//!
//! The app's wording is not documented, so only known sentences count and
//! anything else stays an ordinary message. Two forms are known: `Ann
//! transitioned INV-7 Round totals from …`, and `Ann transitioned a Task you
//! are assigned to from …` with the ticket on the next line. The second form
//! puts `of` before the ticket where the first has nothing, as in `updated the
//! description of an Epic`.

use crate::{
    domain::{JiraNotice, TicketKey},
    mrkdwn,
};

/// The name the Jira app posts under
const JIRA: &str = "Jira";

/// What comes right before the ticket in each known sentence. The article of
/// `mentioned you in a comment on` ends its words as an issue type's would.
const SENTENCES: [(&[&str], JiraNotice); 9] = [
    (&["transitioned"], JiraNotice::Update),
    (&["updated", "the", "description"], JiraNotice::Update),
    (&["updated", "the", "description", "of"], JiraNotice::Update),
    (&["updated", "the", "attachments"], JiraNotice::Update),
    (&["updated", "the", "attachments", "of"], JiraNotice::Update),
    (&["commented", "on"], JiraNotice::Update),
    (&["mentioned", "you", "in"], JiraNotice::Mention),
    (&["assigned"], JiraNotice::Assignment),
    (&["created"], JiraNotice::Assignment),
];

/// Whether `name` is the name the Jira app posts under
pub fn is_jira_app(name: &str) -> bool {
    name == JIRA
}

/// What a direct message that the bot `author` posted reports, if it is a
/// known Jira notice. Only the words before the first ticket key or issue
/// type count, as a ticket's title can hold any of the verbs.
pub fn jira_notice(author: &str, text: &str) -> Option<JiraNotice> {
    if author != JIRA {
        return None;
    }
    let sentence = mrkdwn::plain(text.trim_start().lines().next()?);
    let words = sentence.split_whitespace().collect::<Vec<_>>();
    let ticket = words.iter().position(|word| names_ticket(word))?;
    let before = words.get(..ticket)?;
    let &(verb, notice) = SENTENCES.iter().find(|(verb, _)| before.ends_with(verb))?;
    // Whoever did it comes first. Anything else there, such as `commented:`,
    // means a comment quotes the sentence before any ticket is named.
    let who = before.get(..before.len().checked_sub(verb.len())?)?;
    if who
        .iter()
        .any(|word| word.starts_with("comment") || word.starts_with("mention"))
    {
        return None;
    }
    Some(notice)
}

/// Whether `word` starts the ticket part of a sentence: its key, or the
/// article before its issue type
fn names_ticket(word: &str) -> bool {
    matches!(word, "a" | "an")
        || TicketKey::parse(word.trim_matches(|c: char| !c.is_ascii_alphanumeric())).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    #[rstest]
    #[case::transition(
        "Ann Berg transitioned INV-7 Round totals from Review ⟶ Done",
        Some(JiraNotice::Update)
    )]
    #[case::linked_ticket(
        "*Ann Berg* transitioned *<https://jira.example/browse/INV-7?a=1|INV-7 Round totals>* from `Review` ⟶ `Done`",
        Some(JiraNotice::Update)
    )]
    #[case::transition_of_a_type(
        "*<@U0ANN|Ann Berg> transitioned a Task you are assigned to from `Review` ⟶ `Done`*\n*<https://jira.example/browse/INV-7|INV-7 Round totals>*",
        Some(JiraNotice::Update)
    )]
    #[case::description(
        "*@Ann Berg updated the description of an Epic you are watching*",
        Some(JiraNotice::Update)
    )]
    #[case::description_of_a_ticket(
        "Ann Berg updated the description INV-7 Round totals",
        Some(JiraNotice::Update)
    )]
    #[case::attachments(
        "Ann Berg updated the attachments INV-7 Round totals",
        Some(JiraNotice::Update)
    )]
    #[case::attachments_of_a_type(
        "*@Ann Berg updated the attachments of a Task you are assigned to*",
        Some(JiraNotice::Update)
    )]
    #[case::assignment(
        "Ann Berg assigned INV-7 Round totals from Unassigned ⟶ you",
        Some(JiraNotice::Assignment)
    )]
    #[case::creation(
        "*@Ann Berg created a Story you are assigned to*",
        Some(JiraNotice::Assignment)
    )]
    #[case::verb_in_assigned_title(
        "Ann Berg assigned INV-7 Log who transitioned INV-8 from Unassigned ⟶ you",
        Some(JiraNotice::Assignment)
    )]
    #[case::comment("Ann Berg commented on INV-7 Round totals", Some(JiraNotice::Update))]
    #[case::comment_on_a_type(
        "*@Ann Berg commented on a Story you are assigned to*",
        Some(JiraNotice::Update)
    )]
    #[case::mention(
        "Ann Berg mentioned you in a comment on INV-7 Round totals",
        Some(JiraNotice::Mention)
    )]
    #[case::mention_on_a_type(
        "*@Ann Berg mentioned you in a comment on a Story*",
        Some(JiraNotice::Mention)
    )]
    #[case::verb_in_commented_title(
        "Ann Berg commented on INV-7 Log who transitioned INV-8",
        Some(JiraNotice::Update)
    )]
    #[case::verb_in_mentioned_title(
        "Ann Berg mentioned you in a comment on INV-7 Log who assigned INV-8",
        Some(JiraNotice::Mention)
    )]
    #[case::mention_in_comment("Ann Berg commented: Sam mentioned you in a comment on INV-7", None)]
    #[case::verb_in_comment("Ann Berg commented: I transitioned INV-7", None)]
    #[case::verb_on_a_later_line("Ann Berg replied\ntransitioned INV-7 to Done", None)]
    #[case::unknown_update("Ann Berg updated INV-7 Round totals", None)]
    #[case::no_ticket("Ann Berg transitioned", None)]
    fn only_known_jira_sentences_are_notices(
        #[case] text: &str,
        #[case] expected: Option<JiraNotice>,
    ) {
        assert_eq!(jira_notice("Jira", text), expected);
        assert_eq!(jira_notice("Deploys", text), None);
    }
}
