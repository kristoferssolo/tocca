//! Moving an issue to another status: `GET` lists the transitions the account
//! can take from the current status, and `POST` takes one by id.

use crate::{domain::TicketKey, sources::jira::JiraError};
use serde::{Deserialize, Serialize};

/// The status category key of statuses where work has not started.
const TO_DO_CATEGORY: &str = "new";

pub fn transitions_path(key: &TicketKey) -> String {
    format!("/rest/api/3/issue/{key}/transitions")
}

/// `GET /rest/api/3/issue/{key}`, limited to the current status.
pub fn issue_status_path(key: &TicketKey) -> String {
    format!("/rest/api/3/issue/{key}?fields=status")
}

/// Response of [`issue_status_path`].
#[derive(Debug, Deserialize)]
pub struct IssueStatus {
    fields: IssueStatusFields,
}

#[derive(Debug, Deserialize)]
struct IssueStatusFields {
    status: CurrentStatus,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CurrentStatus {
    name: String,
    status_category: StatusCategory,
}

impl IssueStatus {
    pub fn name(&self) -> &str {
        &self.fields.status.name
    }

    /// Whether work on the issue has not started.
    pub fn is_to_do(&self) -> bool {
        self.fields.status.status_category.key == TO_DO_CATEGORY
    }
}

/// Response of `GET /rest/api/3/issue/{key}/transitions`.
#[derive(Debug, Deserialize)]
pub struct Transitions {
    #[serde(default)]
    pub transitions: Vec<Transition>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Transition {
    id: String,
    to: TargetStatus,
    /// Absent unless the request asks for unavailable transitions too.
    is_available: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TargetStatus {
    name: String,
    /// Jira sends it; when absent, the status cannot be a to-do step.
    status_category: Option<StatusCategory>,
}

#[derive(Debug, Deserialize)]
struct StatusCategory {
    key: String,
}

impl Transition {
    /// The name of the status the transition leads to.
    pub fn target(&self) -> &str {
        &self.to.name
    }
}

/// Body of `POST /rest/api/3/issue/{key}/transitions`.
#[derive(Debug, Serialize)]
pub struct TransitionRequest<'a> {
    transition: TransitionId<'a>,
}

#[derive(Debug, Serialize)]
struct TransitionId<'a> {
    id: &'a str,
}

impl<'a> From<&'a Transition> for TransitionRequest<'a> {
    fn from(transition: &'a Transition) -> Self {
        Self {
            transition: TransitionId { id: &transition.id },
        }
    }
}

/// Picks the first available transition whose target status is `to_status`,
/// ignoring case. Transition names such as `Ready for review` are not
/// compared, because only the target status is stable across workflows.
pub fn choose<'a>(
    key: &TicketKey,
    transitions: &'a [Transition],
    to_status: &str,
) -> Result<&'a Transition, JiraError> {
    let wanted = to_status.to_lowercase();
    let available = transitions
        .iter()
        .filter(|transition| transition.is_available != Some(false));
    if let Some(found) = available
        .clone()
        .find(|transition| transition.to.name.to_lowercase() == wanted)
    {
        return Ok(found);
    }
    let mut targets: Vec<String> = Vec::new();
    for transition in available {
        if !targets.contains(&transition.to.name) {
            targets.push(transition.to.name.clone());
        }
    }
    Err(JiraError::NoMatchingTransition {
        key: key.clone(),
        requested: to_status.to_owned(),
        available: targets,
    })
}

/// The one available transition to a to-do status not among the lowercased
/// `visited` names, or `None` when there is none or more than one such
/// status. Several transitions to the same status count as one.
pub fn to_do_step<'a>(transitions: &'a [Transition], visited: &[String]) -> Option<&'a Transition> {
    let mut steps = transitions.iter().filter(|transition| {
        transition.is_available != Some(false)
            && transition
                .to
                .status_category
                .as_ref()
                .is_some_and(|category| category.key == TO_DO_CATEGORY)
            && !visited.contains(&transition.to.name.to_lowercase())
    });
    let step = steps.next()?;
    let target = step.to.name.to_lowercase();
    if steps.any(|other| other.to.name.to_lowercase() != target) {
        return None;
    }
    Some(step)
}

#[cfg(test)]
mod tests {
    use super::*;
    use claims::assert_ok;
    use rstest::{fixture, rstest};
    use serde_json::json;
    use std::assert_matches;

    const TRANSITIONS: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/jira/transitions.json"
    ));

    #[fixture]
    fn key() -> TicketKey {
        TicketKey::parse("DEMO-42").unwrap()
    }

    #[fixture]
    fn transitions() -> Vec<Transition> {
        serde_json::from_str::<Transitions>(TRANSITIONS)
            .unwrap()
            .transitions
    }

    #[rstest]
    #[case::exact("In Review", "31")]
    #[case::lowercase("in review", "31")]
    #[case::uppercase("IN PROGRESS", "21")]
    #[case::global_transition("done", "51")]
    fn transition_is_chosen_by_target_status(
        key: TicketKey,
        transitions: Vec<Transition>,
        #[case] to_status: &str,
        #[case] id: &str,
    ) {
        let chosen = assert_ok!(choose(&key, &transitions, to_status));
        assert_eq!(chosen.id, id);
    }

    #[rstest]
    #[case::unknown_status("QA")]
    #[case::unavailable_transition("Blocked")]
    fn missing_target_lists_the_available_statuses(
        key: TicketKey,
        transitions: Vec<Transition>,
        #[case] to_status: &str,
    ) {
        assert_matches!(
            choose(&key, &transitions, to_status),
            Err(JiraError::NoMatchingTransition { key: error_key, requested, available })
                if error_key == key
                    && requested == to_status
                    && available == ["In Progress", "In Review", "Done"]
        );
    }

    #[rstest]
    fn statuses_reached_by_several_transitions_are_listed_once(key: TicketKey) {
        let transitions: Transitions = serde_json::from_value(json!({
            "transitions": [
                { "id": "1", "name": "Reopen", "to": { "name": "To Do" } },
                { "id": "2", "name": "Back to backlog", "to": { "name": "To Do" } },
            ],
        }))
        .unwrap();
        assert_matches!(
            choose(&key, &transitions.transitions, "Done"),
            Err(JiraError::NoMatchingTransition { available, .. }) if available == ["To Do"]
        );
    }
}
