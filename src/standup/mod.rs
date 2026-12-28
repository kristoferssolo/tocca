//! Build and draft standup notes from the work inbox.

mod context;
mod input;
mod references;
mod reply;
mod reported;
mod runner;
mod window;

pub use crate::standup::{
    input::{StandupInput, build_input},
    reply::parse_reply,
    reported::Reported,
    runner::{Cli, RunError},
    window::{MeetingSchedule, MeetingWindow, ScheduleError},
};

/// The reply format [`parse_reply`] reads and what the facts mean, kept apart
/// from the instructions the user can edit
const RULES: &str = include_str!("rules.md");

/// Render the drafting `instructions`, the fixed rules, and a JSON payload
/// containing only the facts
///
/// # Errors
///
/// Returns an error if the facts cannot be serialized.
pub fn render_prompt(
    instructions: &str,
    input: &StandupInput,
) -> Result<String, serde_json::Error> {
    let data = serde_json::to_string_pretty(&input.facts)?
        .replace('<', "\\u003c")
        .replace('>', "\\u003e");
    Ok(format!(
        "{}\n\n{RULES}\n<standup-data>\n{data}\n</standup-data>\n",
        instructions.trim()
    ))
}
