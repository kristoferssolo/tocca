use thiserror::Error;

/// The three items of a standup draft, with list markers removed
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Draft {
    pub since_last_meeting: String,
    pub next_work: String,
    pub blockers: String,
}

/// A malformed reply and its original text for display or manual editing
#[derive(Debug, Error, PartialEq, Eq)]
#[error("{kind}")]
pub struct ParseError {
    #[source]
    pub kind: ParseErrorKind,
    pub raw: String,
}

/// A violation of the expected three-item response format
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ParseErrorKind {
    #[error("expected three numbered standup items, found {found}")]
    ItemCount { found: usize },
    #[error("expected item {expected}, found item {found}")]
    ItemOrder { expected: usize, found: String },
    #[error("standup item {number} is empty")]
    EmptyItem { number: usize },
    #[error("unexpected text on line {line}")]
    UnexpectedText { line: usize },
}

/// Parse three sequentially numbered items, allowing indented continuation lines
///
/// # Errors
///
/// Returns the original text if it does not contain exactly three non-empty
/// items in order, or if it contains text outside the numbered list.
pub fn parse_reply(raw: String) -> Result<Draft, ParseError> {
    parse(&raw).map_err(|kind| ParseError { kind, raw })
}

fn parse(text: &str) -> Result<Draft, ParseErrorKind> {
    let mut items: Vec<String> = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some((number, body)) = list_item(trimmed) {
            let expected = items.len().saturating_add(1);
            if number.parse::<usize>() != Ok(expected) {
                return Err(ParseErrorKind::ItemOrder {
                    expected,
                    found: number.to_owned(),
                });
            }
            items.push(body.trim().to_owned());
            continue;
        }
        let Some(item) = items.last_mut().filter(|_| {
            line.starts_with(char::is_whitespace) && !trimmed.starts_with(['#', '`', '~'])
        }) else {
            return Err(ParseErrorKind::UnexpectedText {
                line: index.saturating_add(1),
            });
        };
        if !item.is_empty() {
            item.push(' ');
        }
        item.push_str(trimmed);
    }
    if let Some(index) = items.iter().position(String::is_empty) {
        return Err(ParseErrorKind::EmptyItem {
            number: index.saturating_add(1),
        });
    }
    let found = items.len();
    let [since_last_meeting, next_work, blockers] = items
        .try_into()
        .map_err(|_| ParseErrorKind::ItemCount { found })?;
    Ok(Draft {
        since_last_meeting,
        next_work,
        blockers,
    })
}

fn list_item(line: &str) -> Option<(&str, &str)> {
    let (number, body) = line.split_once(['.', ')'])?;
    (!number.is_empty()
        && number.bytes().all(|byte| byte.is_ascii_digit())
        && (body.is_empty() || body.starts_with(char::is_whitespace)))
    .then_some((number, body))
}

#[cfg(test)]
mod tests {
    use claims::{assert_err, assert_ok_eq};
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::plain("1. Resolved the retry issue.\n2. I will check alerts.\n3. Blockers: None.")]
    #[case::wrapped(
        "1. Resolved the\r\n   retry issue.\r\n\r\n2. I will check alerts.\r\n3. Blockers: None."
    )]
    fn reads_three_items(#[case] text: &str) {
        assert_ok_eq!(
            parse_reply(text.to_owned()),
            Draft {
                since_last_meeting: "Resolved the retry issue.".to_owned(),
                next_work: "I will check alerts.".to_owned(),
                blockers: "Blockers: None.".to_owned(),
            }
        );
    }

    #[rstest]
    #[case::empty("", ParseErrorKind::ItemCount { found: 0 })]
    #[case::too_few("1. Done.\n2. Next.", ParseErrorKind::ItemCount { found: 2 })]
    #[case::too_many(
        "1. Done.\n2. Next.\n3. Blocked.\n4. More.",
        ParseErrorKind::ItemCount { found: 4 }
    )]
    #[case::empty_item("1. Done.\n2.   \n3. Blocked.", ParseErrorKind::EmptyItem { number: 2 })]
    #[case::out_of_order(
        "1. Done.\n3. Blocked.\n2. Next.",
        ParseErrorKind::ItemOrder { expected: 2, found: "3".to_owned() },
    )]
    #[case::heading(
        "## Standup\n1. Done.\n2. Next.\n3. Blocked.",
        ParseErrorKind::UnexpectedText { line: 1 },
    )]
    #[case::trailing_text(
        "1. Done.\n2. Next.\n3. Blocked.\n\nLet me know if you want changes.",
        ParseErrorKind::UnexpectedText { line: 5 },
    )]
    fn preserves_an_invalid_reply(#[case] raw: &str, #[case] kind: ParseErrorKind) {
        let error = assert_err!(parse_reply(raw.to_owned()));
        assert_eq!(error.kind, kind);
        assert_eq!(error.raw, raw);
    }
}
