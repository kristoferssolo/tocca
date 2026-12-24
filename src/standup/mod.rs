//! Build and draft standup notes from the work inbox.

mod context;
mod input;
mod references;
mod reply;
mod reported;
mod runner;
mod window;

pub use crate::standup::{
    input::{Fact, StandupFacts, StandupInput, build_input},
    references::{SourceReference, ThreadReference},
    reply::{Draft, ParseError, ParseErrorKind, parse_reply},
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
    let data = serde_json::to_string_pretty(input.facts())?;
    let trimmed = instructions.trim();
    let mut out = String::with_capacity(
        trimmed
            .len()
            .saturating_add(RULES.len())
            .saturating_add(data.len())
            .saturating_add(64),
    );
    out.push_str(trimmed);
    out.push_str("\n\n");
    out.push_str(RULES);
    out.push_str("\n<standup-data>\n");
    let mut rest = data.as_str();
    while let Some(pos) = rest.find(['<', '>']) {
        out.push_str(rest.get(..pos).unwrap_or_default());
        let after = rest.get(pos..).unwrap_or_default();
        if let Some(tail) = after.strip_prefix('<') {
            out.push_str("\\u003c");
            rest = tail;
        } else if let Some(tail) = after.strip_prefix('>') {
            out.push_str("\\u003e");
            rest = tail;
        } else {
            break;
        }
    }
    out.push_str(rest);
    out.push_str("\n</standup-data>\n");
    Ok(out)
}
