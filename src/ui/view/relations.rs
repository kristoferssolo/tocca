//! Ticket blockers, relations, and forms for linking, adding, and moving items.

use crate::{
    domain::{
        Context, LinkDirection, LinkType, NewRelation, RELATES, RelatedTicket, Relations,
        StatusCategory, Thread, ThreadId, ThreadState, Ticket, TicketKey,
    },
    ui::view::search::contains_ci,
};
use std::sync::Arc;

/// What blocks `tickets`, such as `Is blocked by OPS-7, OPS-9`, or `None` when
/// no ticket that is not done blocks them. The wording is Jira's.
pub(super) fn blocked_by<'a>(tickets: impl IntoIterator<Item = &'a Ticket>) -> Option<String> {
    let mut wording: Option<&str> = None;
    let mut keys: Vec<&str> = Vec::new();
    for link in tickets.into_iter().flat_map(Ticket::unresolved_blockers) {
        wording.get_or_insert_with(|| link.label());
        if !keys.contains(&link.other.key.as_str()) {
            keys.push(link.other.key.as_str());
        }
    }
    let wording = wording?;
    let mut out = String::with_capacity(
        wording
            .len()
            .saturating_add(1)
            .saturating_add(keys.len().saturating_mul(10)),
    );
    push_sentence_case(&mut out, wording);
    out.push(' ');
    for (index, key) in keys.iter().enumerate() {
        if index > 0 {
            out.push_str(", ");
        }
        out.push_str(key);
    }
    Some(out)
}

/// The tickets of `thread` that wait on a ticket that is not done
#[must_use]
pub fn thread_blocked_by(thread: &Thread) -> Option<String> {
    blocked_by(
        thread
            .contexts
            .iter()
            .filter_map(|context| match &context.context {
                Context::Ticket(ticket) => Some(ticket),
                _ => None,
            }),
    )
}

/// `is blocked by` becomes `Is blocked by`.
fn sentence_case(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    push_sentence_case(&mut out, text);
    out
}

fn push_sentence_case(out: &mut String, text: &str) {
    let mut chars = text.chars();
    if let Some(first) = chars.next() {
        for upper in first.to_uppercase() {
            out.push(upper);
        }
        out.push_str(chars.as_str());
    }
}

/// One line of a ticket's relations: how they relate, then the tickets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelationRow {
    /// Such as `Parent` or Jira's `Is blocked by`
    pub label: String,
    /// The tickets block this one and some are not done yet
    pub blocking: bool,
    pub tickets: Vec<RelatedTicket>,
}

/// A ticket's parent, then its sub-tasks, then its links grouped by how they
/// read, those that block it first.
#[must_use]
pub fn relation_rows(relations: &Relations) -> Vec<RelationRow> {
    let mut rows = Vec::new();
    if let Some(parent) = &relations.parent {
        rows.push(RelationRow {
            label: "Parent".to_owned(),
            blocking: false,
            tickets: vec![parent.clone()],
        });
    }
    if !relations.children.is_empty() {
        rows.push(RelationRow {
            label: "Sub-tasks".to_owned(),
            blocking: false,
            tickets: relations.children.clone(),
        });
    }
    let mut links: Vec<RelationRow> = Vec::new();
    for link in &relations.links {
        let label = sentence_case(link.label());
        let unresolved = link.blocks_this() && link.other.category != Some(StatusCategory::Done);
        if let Some(row) = links.iter_mut().find(|row| row.label == label) {
            row.blocking |= unresolved;
            row.tickets.push(link.other.clone());
        } else {
            links.push(RelationRow {
                label,
                blocking: unresolved,
                tickets: vec![link.other.clone()],
            });
        }
    }
    links.sort_by_key(|row| !row.blocking);
    rows.extend(links);
    rows
}

/// One relation the add-link form offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelationChoice {
    /// Stable across loading the link types, for the select's value
    pub value: String,
    /// Jira's wording, such as `Is blocked by`
    pub label: String,
    pub relation: NewRelation,
}

/// What a ticket can become toward another: each side of each link type in
/// Jira's wording, blocking ones first, then child of and parent of. A type
/// that reads the same both ways, such as `relates to`, is offered once.
#[must_use]
pub fn relation_choices(types: &[LinkType]) -> Vec<RelationChoice> {
    let mut ordered = types.iter().collect::<Vec<_>>();
    ordered.sort_by_key(|kind| !kind.is_blocking());
    let mut choices = Vec::new();
    for kind in ordered {
        let wording = |side: &str| {
            if side.trim().is_empty() {
                sentence_case(&kind.name)
            } else {
                sentence_case(side)
            }
        };
        let (inward, outward) = (wording(&kind.inward), wording(&kind.outward));
        let mut push = |label: String, direction: LinkDirection, side: &str| {
            choices.push(RelationChoice {
                value: format!("{side}:{}", kind.name),
                label,
                relation: NewRelation::Link {
                    link_type: kind.name.clone(),
                    direction,
                },
            });
        };
        if inward != outward {
            push(inward, LinkDirection::Inward, "inward");
        }
        push(outward, LinkDirection::Outward, "outward");
    }
    choices.push(RelationChoice {
        value: "child".to_owned(),
        label: "Child of".to_owned(),
        relation: NewRelation::ChildOf,
    });
    choices.push(RelationChoice {
        value: "parent".to_owned(),
        label: "Parent of".to_owned(),
        relation: NewRelation::ParentOf,
    });
    choices
}

/// The other ticket of a new relation, as typed: surrounding space and case
/// do not matter, and the input shows it in capitals.
///
/// # Errors
///
/// Why the text cannot be sent: it is empty, not a ticket key, or `this`.
fn other_ticket_key(input: &str, this: &TicketKey) -> Result<TicketKey, String> {
    let key = typed_ticket_key(input)?;
    if key == *this {
        return Err(format!("{key} cannot be related to itself"));
    }
    Ok(key)
}

/// The key the user typed, in any case, or why it is not one
///
/// # Errors
///
/// A message for blank text or text that is not a ticket key.
fn typed_ticket_key(input: &str) -> Result<TicketKey, String> {
    let typed = input.trim().to_ascii_uppercase();
    if typed.is_empty() {
        return Err("Enter a ticket key, such as OPS-123".to_owned());
    }
    TicketKey::parse(&typed).ok_or_else(|| format!("{typed} is not a ticket key"))
}

/// Whether the Jira site has the link type an added ticket is linked with
#[must_use]
pub fn can_link_added(types: &[LinkType]) -> bool {
    types
        .iter()
        .any(|kind| kind.name.eq_ignore_ascii_case(RELATES))
}

/// The add-ticket form: the typed key, whether to link it in Jira too, and
/// where the request stands.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TicketForm {
    pub input: String,
    pub link: bool,
    pub phase: LinkPhase,
}

impl TicketForm {
    #[must_use]
    pub const fn sending(&self) -> bool {
        matches!(self.phase, LinkPhase::Sending)
    }

    /// The message to show, if the last try failed
    #[must_use]
    pub fn problem(&self) -> Option<&str> {
        match &self.phase {
            LinkPhase::Invalid(message) | LinkPhase::Failed(message) => Some(message),
            LinkPhase::Editing | LinkPhase::Sending => None,
        }
    }

    /// Takes new text, clearing the last problem
    pub fn edit(&mut self, input: String) {
        if self.sending() {
            return;
        }
        self.input = input;
        self.phase = LinkPhase::Editing;
    }

    /// Validates the key and returns it to send, or keeps the reason it
    /// cannot be sent. Sends nothing while a request runs.
    pub fn submit(&mut self) -> Option<TicketKey> {
        if self.sending() {
            return None;
        }
        match typed_ticket_key(&self.input) {
            Ok(key) => {
                self.phase = LinkPhase::Sending;
                Some(key)
            }
            Err(message) => {
                self.phase = LinkPhase::Invalid(message);
                None
            }
        }
    }

    /// Shows why the request failed, keeping the typed key.
    pub fn fail(&mut self, message: String) {
        self.phase = LinkPhase::Failed(message);
    }
}

/// A work item a context can move to
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoveTarget {
    pub id: ThreadId,
    pub title: String,
    pub project: Option<String>,
}

/// How many work items the move form lists
const MOVE_TARGETS: usize = 8;

/// The work items a context of `from` can move to: the others that are not
/// settled, in inbox order, whose title, project, or id has every word of
/// `query`, ignoring case
#[must_use]
pub fn move_targets(threads: &[Arc<Thread>], from: &ThreadId, query: &str) -> Vec<MoveTarget> {
    let words = query
        .split_whitespace()
        .map(str::to_lowercase)
        .collect::<Vec<_>>();
    threads
        .iter()
        .filter(|thread| thread.id != *from)
        .filter(|thread| !matches!(thread.state, ThreadState::Settled { .. }))
        .filter(|thread| {
            words.iter().all(|word| {
                // A non-ASCII text can lowercase to an ASCII word, such as
                // the Kelvin sign to `k`, so the text picks the comparison.
                let matches = |text: &str| contains_ci(text, word, text.is_ascii());
                matches(&thread.title)
                    || thread.project.as_deref().is_some_and(matches)
                    || matches(thread.id.as_str())
            })
        })
        .take(MOVE_TARGETS)
        .map(|thread| MoveTarget {
            id: thread.id.clone(),
            title: thread.title.clone(),
            project: thread.project.clone(),
        })
        .collect()
}

/// The add-link form: the chosen relation, the typed key, and where the
/// request stands.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LinkForm {
    /// [`RelationChoice::value`]; the first choice until the user picks one
    pub choice: Option<String>,
    pub input: String,
    pub phase: LinkPhase,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum LinkPhase {
    #[default]
    Editing,
    /// The key was not sent, for this reason
    Invalid(String),
    Sending,
    /// Jira or tocca refused, with this message
    Failed(String),
}

impl LinkForm {
    /// The chosen relation among `choices`
    #[must_use]
    pub fn chosen<'a>(&self, choices: &'a [RelationChoice]) -> Option<&'a RelationChoice> {
        self.choice
            .as_ref()
            .and_then(|value| choices.iter().find(|choice| &choice.value == value))
            .or_else(|| choices.first())
    }

    #[must_use]
    pub const fn sending(&self) -> bool {
        matches!(self.phase, LinkPhase::Sending)
    }

    /// The message to show, if the last try failed
    #[must_use]
    pub fn problem(&self) -> Option<&str> {
        match &self.phase {
            LinkPhase::Invalid(message) | LinkPhase::Failed(message) => Some(message),
            LinkPhase::Editing | LinkPhase::Sending => None,
        }
    }

    /// Takes new text, clearing the last problem
    pub fn edit(&mut self, input: String) {
        if self.sending() {
            return;
        }
        self.input = input;
        self.phase = LinkPhase::Editing;
    }

    /// Validates the key and returns what to send, or keeps the reason it
    /// cannot be sent. Sends nothing while a request runs.
    pub fn submit(
        &mut self,
        this: &TicketKey,
        choices: &[RelationChoice],
    ) -> Option<(NewRelation, TicketKey)> {
        if self.sending() {
            return None;
        }
        let relation = self.chosen(choices)?.relation.clone();
        match other_ticket_key(&self.input, this) {
            Ok(other) => {
                self.phase = LinkPhase::Sending;
                Some((relation, other))
            }
            Err(message) => {
                self.phase = LinkPhase::Invalid(message);
                None
            }
        }
    }

    /// Shows why the request failed, keeping the typed key.
    pub fn fail(&mut self, message: String) {
        self.phase = LinkPhase::Failed(message);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::view::{
        groups::Groups,
        tabs::tabs,
        tests::{fixture, fixture_threads},
    };
    use claims::assert_some;
    use rstest::rstest;

    fn holds_ticket(thread: &mut Thread) -> &mut Ticket {
        let Some(Context::Ticket(ticket)) = thread.contexts.first_mut().map(|c| &mut c.context)
        else {
            panic!("expected the ticket first");
        };
        ticket
    }

    #[test]
    fn relations_list_the_parent_sub_tasks_then_blockers_first() {
        let mut thread = fixture("Payment holds API");
        let ticket = holds_ticket(&mut thread);
        ticket.relations.links.reverse();
        let rows = relation_rows(&ticket.relations)
            .into_iter()
            .map(|row| {
                let keys = row
                    .tickets
                    .iter()
                    .map(|other| other.key.to_string())
                    .collect::<Vec<_>>();
                (row.label, row.blocking, keys)
            })
            .collect::<Vec<_>>();
        let row = |label: &str, blocking: bool, keys: &[&str]| {
            (
                label.to_owned(),
                blocking,
                keys.iter().map(|&key| key.to_owned()).collect(),
            )
        };
        assert_eq!(
            rows,
            [
                row("Parent", false, &["ORB-2000"]),
                row("Sub-tasks", false, &["ORB-2109"]),
                row("Is blocked by", true, &["ORB-2111"]),
                row("Blocks", false, &["ORB-2120"]),
            ]
        );
    }

    #[rstest]
    #[case::open_blocker(StatusCategory::InProgress, Some("Is blocked by ORB-2111"))]
    #[case::done_blocker(StatusCategory::Done, None)]
    fn work_waiting_on_an_open_ticket_is_marked_blocked(
        #[case] category: StatusCategory,
        #[case] expected: Option<&str>,
    ) {
        let mut thread = fixture("Payment holds API");
        for link in &mut holds_ticket(&mut thread).relations.links {
            link.other.category = Some(category);
        }
        assert_eq!(thread_blocked_by(&thread).as_deref(), expected);
        let tabs = tabs(&thread);
        let blocked = tabs
            .iter()
            .map(|tab| tab.blocked.as_deref())
            .collect::<Vec<_>>();
        assert_eq!(blocked, [expected, None, None, None]);
    }

    fn link_type(name: &str, inward: &str, outward: &str) -> LinkType {
        LinkType {
            name: name.to_owned(),
            inward: inward.to_owned(),
            outward: outward.to_owned(),
        }
    }

    fn ops(key: &str) -> TicketKey {
        assert_some!(TicketKey::parse(key))
    }

    #[test]
    fn link_choices_use_jira_wording_with_blockers_first() {
        let types = [
            link_type("Relates", "relates to", "relates to"),
            link_type("Blocks", "is blocked by", "blocks"),
            link_type("Cloners", "", ""),
        ];
        let labels = relation_choices(&types)
            .into_iter()
            .map(|choice| choice.label)
            .collect::<Vec<_>>();
        assert_eq!(
            labels,
            [
                "Is blocked by",
                "Blocks",
                "Relates to",
                "Cloners",
                "Child of",
                "Parent of"
            ]
        );
        assert_eq!(
            relation_choices(&types)[0].relation,
            NewRelation::Link {
                link_type: "Blocks".to_owned(),
                direction: LinkDirection::Inward,
            }
        );
    }

    #[test]
    fn link_form_validates_submits_and_recovers_from_failure() {
        let choices = relation_choices(&[link_type("Blocks", "is blocked by", "blocks")]);
        let mut form = LinkForm {
            choice: Some("outward:Blocks".to_owned()),
            input: "nope".to_owned(),
            ..LinkForm::default()
        };
        assert_eq!(form.submit(&ops("OPS-7"), &choices), None);
        assert_eq!(form.problem(), Some("NOPE is not a ticket key"));
        form.edit("ops-7".to_owned());
        assert_eq!(form.submit(&ops("OPS-7"), &choices), None);
        assert_eq!(form.problem(), Some("OPS-7 cannot be related to itself"));
        form.edit("ops-9".to_owned());
        assert_eq!(form.problem(), None);

        let sent = form.submit(&ops("OPS-7"), &choices);
        assert_eq!(
            sent,
            Some((
                NewRelation::Link {
                    link_type: "Blocks".to_owned(),
                    direction: LinkDirection::Outward,
                },
                ops("OPS-9")
            ))
        );
        assert!(form.sending());
        assert_eq!(form.submit(&ops("OPS-7"), &choices), None);
        form.edit("OPS-10".to_owned());
        assert_eq!(form.input, "ops-9");

        form.fail("Jira could not find it".to_owned());
        assert_eq!(form.problem(), Some("Jira could not find it"));
        assert_eq!(form.input, "ops-9");
        assert!(form.submit(&ops("OPS-7"), &choices).is_some());
    }

    #[test]
    fn the_first_choice_stands_until_one_is_picked() {
        let mut form = LinkForm::default();
        let before = relation_choices(&[]);
        assert_eq!(
            form.chosen(&before).map(|choice| choice.label.as_str()),
            Some("Child of")
        );
        form.choice = Some("parent".to_owned());
        let loaded = relation_choices(&[link_type("Blocks", "is blocked by", "blocks")]);
        assert_eq!(
            form.chosen(&loaded).map(|choice| choice.label.as_str()),
            Some("Parent of")
        );
    }

    #[test]
    fn move_targets_leave_out_the_item_itself_and_settled_items() {
        let threads = fixture_threads();
        let from = threads[0].id.clone();

        let targets = move_targets(&threads, &from, "");

        assert_eq!(targets.len(), MOVE_TARGETS);
        assert!(targets.iter().all(|target| target.id != from));
        let settled = Groups::of(&threads).settled;
        assert!(
            move_targets(&threads, &from, "refund limit")
                .iter()
                .all(|target| settled.iter().all(|thread| thread.id != target.id))
        );
    }

    #[rstest]
    #[case::title_words("phone NUMBERS", &["Normalize stored phone numbers"])]
    #[case::ticket_key("orb-2108", &["Payment holds API"])]
    #[case::nothing("no such work", &[])]
    fn move_targets_match_every_word(#[case] query: &str, #[case] titles: &[&str]) {
        let threads = fixture_threads();
        let from = ThreadId::from_stored("none".to_owned());

        let found = move_targets(&threads, &from, query)
            .into_iter()
            .map(|target| target.title)
            .collect::<Vec<_>>();

        assert_eq!(found, titles);
    }

    #[test]
    fn move_targets_lowercase_non_ascii_titles_for_ascii_words() {
        let mut threads = fixture_threads();
        let thread = threads
            .iter_mut()
            .find(|thread| thread.title == "Payment holds API")
            .expect("fixture has the payment holds item");
        Arc::make_mut(thread).title = "\u{212a}elvin payment holds".to_owned();
        let from = ThreadId::from_stored("none".to_owned());

        let found = move_targets(&threads, &from, "kelvin")
            .into_iter()
            .map(|target| target.title)
            .collect::<Vec<_>>();

        assert_eq!(found, ["\u{212a}elvin payment holds"]);
    }

    #[rstest]
    #[case::blank("  ", Err("Enter a ticket key, such as OPS-123"))]
    #[case::not_a_key("ops 7", Err("OPS 7 is not a ticket key"))]
    #[case::lowercase(" ops-7 ", Ok("OPS-7"))]
    fn the_ticket_form_sends_only_keys(#[case] typed: &str, #[case] outcome: Result<&str, &str>) {
        let mut form = TicketForm::default();
        form.edit(typed.to_owned());

        let sent = form.submit();

        assert_eq!(
            sent.as_ref()
                .map(TicketKey::as_str)
                .ok_or_else(|| form.problem()),
            outcome.map_err(Some)
        );
        assert_eq!(form.input, typed);
        assert_eq!(form.sending(), outcome.is_ok());
        assert_eq!(form.submit(), None);
    }

    #[test]
    fn a_failed_add_keeps_the_key_until_it_is_edited() {
        let mut form = TicketForm::default();
        form.edit("OPS-7".to_owned());
        assert_some!(form.submit());

        form.fail("Jira did not return OPS-7".to_owned());

        assert_eq!(form.problem(), Some("Jira did not return OPS-7"));
        assert_eq!(form.input, "OPS-7");
        form.edit("OPS-8".to_owned());
        assert_eq!(form.problem(), None);
    }

    #[rstest]
    #[case::relates(&["Blocks", "relates"], true)]
    #[case::none(&["Blocks"], false)]
    fn added_tickets_link_only_where_relates_exists(#[case] names: &[&str], #[case] can: bool) {
        let types = names
            .iter()
            .map(|name| LinkType {
                name: (*name).to_owned(),
                inward: String::new(),
                outward: String::new(),
            })
            .collect::<Vec<_>>();
        assert_eq!(can_link_added(&types), can);
    }
}
