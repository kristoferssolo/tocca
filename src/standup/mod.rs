//! Build and draft standup notes from the work inbox.

mod context;
mod input;
mod references;
mod reply;
mod runner;
mod window;

pub use crate::standup::{
    input::{Fact, StandupFacts, StandupInput, build_input},
    references::{SourceReference, ThreadReference},
    reply::{Draft, ParseError, ParseErrorKind, parse_reply},
    runner::{Claude, RunError},
    window::{MeetingSchedule, MeetingWindow, ScheduleError, meeting_window},
};

const PROMPT: &str = include_str!("prompt.md");

/// Render the drafting instructions and a JSON payload containing only the facts
///
/// # Errors
///
/// Returns an error if the facts cannot be serialized.
pub fn render_prompt(input: &StandupInput) -> Result<String, serde_json::Error> {
    let data = serde_json::to_string_pretty(input.facts())?
        .replace('<', "\\u003c")
        .replace('>', "\\u003e");
    Ok(format!(
        "{PROMPT}\n<standup-data>\n{data}\n</standup-data>\n"
    ))
}
