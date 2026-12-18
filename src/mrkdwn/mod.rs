//! Slack's `mrkdwn` message format, parsed into blocks of styled spans for the
//! thread panel and flattened to plain text for titles.
//!
//! Covers what Slack sends in a message's `text`: `*bold*`, `_italic_`,
//! `~strike~`, inline and fenced code, `>` quotes, bulleted and numbered list
//! lines, `<url|label>` links, channel, group, and broadcast references, and
//! the `&amp;`, `&lt;`, `&gt;` escapes. User mentions arrive already rendered
//! as `@Name`. Anything unrecognized stays as written.
//!
//! tocca adds one reference of its own, `<attachment:ID|name>`, for a Jira
//! attachment. Alone on a line, it is a block the panel can show an image in.
//! It also reads two or more lines of Markdown pipe rows, such as
//! `| a | b |`, as a table, so the Jira and GitHub converters can keep one.

mod inline;
mod table;
#[cfg(test)]
mod tests;

pub(crate) use crate::mrkdwn::table::is_rule;
#[cfg(any(feature = "jira", feature = "github"))]
pub(crate) use crate::mrkdwn::table::{table_row, table_rule};
use crate::mrkdwn::{
    inline::spans,
    table::{is_table_row, table},
};

/// One line or code block of a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    Line(Vec<Span>),
    Quote(Vec<Span>),
    /// A list line with its marker, such as `•` or `2.`. A `nested` item
    /// sits one level in, under the item before it.
    Item {
        marker: String,
        spans: Vec<Span>,
        nested: bool,
    },
    Code(String),
    /// Rows of cells, each cell a run of spans. `head` is the first row when
    /// a `| --- |` rule follows it.
    Table {
        head: Option<Vec<Vec<Span>>>,
        rows: Vec<Vec<Vec<Span>>>,
    },
    /// A line holding only an attachment reference
    Attachment {
        id: String,
        label: String,
    },
    /// An empty line between paragraphs.
    Gap,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Span {
    Text {
        text: String,
        style: Style,
    },
    Code(String),
    Link {
        label: String,
        url: String,
    },
    /// A Jira attachment by its id, with the file name to show for it
    Attachment {
        id: String,
        label: String,
    },
}

/// Parses a Slack message. Code fences split the text first, so markup inside
/// them stays literal; an unclosed fence is text.
#[must_use]
pub fn parse(text: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once("```")
        && let Some((code, tail)) = after.split_once("```")
    {
        push_plain_part(&mut blocks, before);
        push_code_part(&mut blocks, code);
        rest = tail;
    }
    push_plain_part(&mut blocks, rest);
    trim_trailing_gap(&mut blocks);
    blocks
}

/// The message as one line of plain text, for titles.
#[must_use]
pub fn plain(text: &str) -> String {
    if !text.contains(['\n', '`', '<', '*', '_', '~', '&'])
        && list_item(text.trim_start(), false).is_none()
    {
        return text.trim().to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut line = String::new();
    for block in parse(text) {
        line.clear();
        match block {
            Block::Line(spans) | Block::Quote(spans) => push_spans_text(&mut line, &spans),
            Block::Item { marker, spans, .. } => {
                line.push_str(&marker);
                line.push(' ');
                push_spans_text(&mut line, &spans);
            }
            Block::Attachment { label, .. } => line.push_str(&label),
            Block::Table { head, rows } => {
                for row in head.iter().chain(&rows) {
                    if !line.is_empty() {
                        line.push(' ');
                    }
                    for (index, cell) in row.iter().enumerate() {
                        if index > 0 {
                            line.push_str(" | ");
                        }
                        push_spans_text(&mut line, cell);
                    }
                }
            }
            Block::Code(code) => {
                for word in code.split_whitespace() {
                    if !line.is_empty() {
                        line.push(' ');
                    }
                    line.push_str(word);
                }
            }
            Block::Gap => continue,
        }
        let trimmed = line.trim();
        if !trimmed.is_empty() {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(trimmed);
        }
    }
    out
}

fn push_spans_text(out: &mut String, spans: &[Span]) {
    for span in spans {
        match span {
            Span::Text { text, .. } | Span::Code(text) => out.push_str(text),
            Span::Link { label, .. } | Span::Attachment { label, .. } => out.push_str(label),
        }
    }
}

fn push_plain_part(blocks: &mut Vec<Block>, part: &str) {
    let mut lines = part.split('\n').peekable();
    while let Some(line) = lines.next() {
        if is_table_row(line) && lines.peek().is_some_and(|next| is_table_row(next)) {
            let mut rows = vec![line];
            while let Some(row) = lines.next_if(|next| is_table_row(next)) {
                rows.push(row);
            }
            push_block(blocks, table(&rows));
        } else {
            push_block(blocks, line_block(line));
        }
    }
}

fn push_code_part(blocks: &mut Vec<Block>, part: &str) {
    let code = part.strip_prefix('\n').unwrap_or(part);
    push_block(
        blocks,
        Block::Code(unescape(code.strip_suffix('\n').unwrap_or(code))),
    );
}

/// Gaps only separate content: none at either end, next to a code block, or
/// twice in a row.
fn push_block(blocks: &mut Vec<Block>, block: Block) {
    let after_content = matches!(
        blocks.last(),
        Some(
            Block::Line(_)
                | Block::Quote(_)
                | Block::Item { .. }
                | Block::Table { .. }
                | Block::Attachment { .. }
        )
    );
    if block == Block::Gap && !after_content {
        return;
    }
    if matches!(block, Block::Code(_)) && blocks.last() == Some(&Block::Gap) {
        blocks.pop();
    }
    blocks.push(block);
}

fn trim_trailing_gap(blocks: &mut Vec<Block>) {
    if blocks.last() == Some(&Block::Gap) {
        blocks.pop();
    }
}

fn line_block(line: &str) -> Block {
    if line.trim().is_empty() {
        return Block::Gap;
    }
    if let Some(quoted) = line.strip_prefix("&gt;") {
        return Block::Quote(spans(quoted.trim_start()));
    }
    if line.contains("<attachment:")
        && let [Span::Attachment { id, label }] = spans(line.trim()).as_slice()
    {
        return Block::Attachment {
            id: id.clone(),
            label: label.clone(),
        };
    }
    let unindented = line.trim_start();
    if let Some((marker, rest, nested)) = list_item(unindented, unindented.len() < line.len()) {
        return Block::Item {
            marker,
            spans: spans(rest),
            nested,
        };
    }
    Block::Line(spans(line))
}

/// `• item`, `- item`, `3. item`, or `b. item`: the marker, the text, and
/// whether the item is nested. Slack draws nested bullets as `◦` and `▪`, and
/// lettered items answer the numbered one above. Bullets come back as `•`
/// (or `◦` when nested).
fn list_item(line: &str, indented: bool) -> Option<(String, &str, bool)> {
    for (bullet, nested) in [
        ("• ", false),
        ("- ", false),
        ("* ", false),
        ("◦ ", true),
        ("▪ ", true),
    ] {
        if let Some(rest) = line.strip_prefix(bullet) {
            let nested = nested || indented;
            let marker = if nested { "◦" } else { "•" };
            return Some((marker.to_owned(), rest.trim_start(), nested));
        }
    }
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    let letter = usize::from(digits == 0 && line.starts_with(|c: char| c.is_ascii_lowercase()));
    let (label, rest) = line.split_at_checked(digits.max(letter))?;
    let rest = rest
        .strip_prefix(". ")
        .or_else(|| rest.strip_prefix(") "))?;
    (!label.is_empty()).then(|| {
        (
            format!("{label}."),
            rest.trim_start(),
            letter > 0 || indented,
        )
    })
}

/// Escapes text shared by the Jira, GitHub and Slack converters
#[cfg(any(feature = "jira", feature = "github", feature = "slack"))]
pub(crate) fn push_escaped(out: &mut String, text: &str) {
    let mut rest = text;
    while let Some(index) = rest.find(['&', '<', '>']) {
        let (prefix, tail) = rest.split_at(index);
        out.push_str(prefix);
        out.push_str(match tail.as_bytes().first() {
            Some(b'&') => "&amp;",
            Some(b'<') => "&lt;",
            _ => "&gt;",
        });
        rest = tail.get(1..).unwrap_or_default();
    }
    out.push_str(rest);
}

pub(super) fn unescape(text: &str) -> String {
    if !text.contains('&') {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(amp) = rest.find('&') {
        out.push_str(rest.get(..amp).unwrap_or_default());
        let after = rest.get(amp..).unwrap_or_default();
        if let Some(tail) = after.strip_prefix("&lt;") {
            out.push('<');
            rest = tail;
        } else if let Some(tail) = after.strip_prefix("&gt;") {
            out.push('>');
            rest = tail;
        } else if let Some(tail) = after.strip_prefix("&amp;") {
            out.push('&');
            rest = tail;
        } else {
            out.push('&');
            rest = after.get(1..).unwrap_or_default();
        }
    }
    out.push_str(rest);
    out
}
