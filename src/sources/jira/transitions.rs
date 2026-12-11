//! Moving an issue to another status: `GET` lists the transitions the account
//! can take from the current status, and `POST` takes one by id.

use serde::{Deserialize, Serialize};

use crate::{domain::TicketKey, sources::jira::JiraError};

pub fn transitions_path(key: &TicketKey) -> String {
    format!("/rest/api/3/issue/{key}/transitions")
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
struct TargetStatus {
    name: String,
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

#[cfg(test)]
mod tests {
    use std::assert_matches;

    use claims::assert_ok;
    use rstest::{fixture, rstest};
    use serde_json::json;

    use super::*;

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
