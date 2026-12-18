//! Atlassian Document Format, the JSON that Jira's v3 API uses for rich text,
//! converted to Slack mrkdwn so the thread panel renders descriptions and
//! comments like Slack messages.
//!
//! Paragraphs, headings, lists, quotes, code, tables, mentions, and the text
//! marks carry over, and unknown nodes keep their text. Text is escaped, so
//! `&`, `<`, and `>` read as written.
//!
//! Media nodes (`media` inside `mediaSingle` or `mediaGroup`, and
//! `mediaInline` within text) name a file by its Media Services id, not by
//! the REST attachment id. [`Files`] matches them to the ticket's attachments,
//! and a match becomes `<attachment:ID|name>`, on its own line for block
//! media. Media that matches nothing shows its `alt` text, usually the file
//! name, as `[name]`, or `[attachment]` without one.

mod files;
#[cfg(test)]
mod tests;

use crate::mrkdwn::{is_rule, push_escaped, table_row, table_rule};
pub use crate::sources::jira::adf::files::{Files, needs_media_ids_for_names};
use jiff::Timestamp;
use serde_json::Value;
use std::{fmt::Write, slice};

/// The document `doc` as mrkdwn, with an empty line between blocks. Media
/// refers to the attachments in `files`.
#[must_use]
pub fn to_mrkdwn(doc: &Value, files: &Files) -> String {
    let mut lines = Vec::new();
    blocks(children(doc), files, &mut lines);
    let mut kept: Vec<String> = Vec::with_capacity(lines.len());
    for line in lines {
        let blank = line.trim().is_empty();
        if blank && kept.last().is_none_or(String::is_empty) {
            continue;
        }
        kept.push(if blank { String::new() } else { line });
    }
    if kept.last().is_some_and(String::is_empty) {
        kept.pop();
    }
    kept.join("\n")
}

/// Whether the document mentions the account `account_id`
pub fn mentions(doc: &Value, account_id: &str) -> bool {
    (kind(doc) == "mention" && attr(doc, "id") == Some(account_id))
        || children(doc)
            .iter()
            .any(|child| mentions(child, account_id))
}

/// Appends the table `node` as pipe rows, with a rule under a first row of
/// header cells. Its cells stay lines of text, as before tables showed, when
/// the rows would not parse back as this table: a lone row without a head, a
/// second row of dashes that would read as a rule, or a code block, whose
/// fences the parser reads before rows.
fn table(node: &Value, files: &Files, out: &mut Vec<String>) {
    let rows = children(node)
        .iter()
        .filter(|row| !children(row).is_empty())
        .collect::<Vec<_>>();
    let headed = rows
        .first()
        .is_some_and(|row| children(row).iter().all(|cell| kind(cell) == "tableHeader"));
    let mut fenced = false;
    let rows = rows
        .into_iter()
        .map(|row| {
            children(row)
                .iter()
                .map(|cell| {
                    let mut lines = Vec::new();
                    blocks(children(cell), files, &mut lines);
                    // A hard break would end the row early.
                    let lines = lines
                        .iter()
                        .flat_map(|line| line.split('\n'))
                        .map(str::trim)
                        .filter(|line| !line.is_empty())
                        .collect::<Vec<_>>();
                    fenced |= lines.iter().any(|line| line.contains("```"));
                    lines.join(" ")
                })
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    let flat =
        fenced || (!headed && (rows.len() == 1 || rows.get(1).is_some_and(|row| is_rule(row))));
    for (index, cells) in rows.iter().enumerate() {
        if flat {
            out.push(cells.join(" | "));
            continue;
        }
        out.push(table_row(cells));
        if index == 0 && headed {
            out.push(table_rule(cells.len()));
        }
    }
}

fn children(node: &Value) -> &[Value] {
    node.get("content")
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

fn kind(node: &Value) -> &str {
    node.get("type").and_then(Value::as_str).unwrap_or_default()
}

fn attr<'a>(node: &'a Value, name: &str) -> Option<&'a str> {
    node.get("attrs")?.get(name)?.as_str()
}

/// Appends `nodes` as lines, each block followed by an empty line.
fn blocks(nodes: &[Value], files: &Files, out: &mut Vec<String>) {
    for node in nodes {
        match kind(node) {
            "paragraph" => out.push(inline(children(node), files)),
            "heading" => {
                let text = inline(children(node), files);
                if !text.trim().is_empty() {
                    out.push(format!("*{}*", text.trim()));
                }
            }
            "bulletList" | "orderedList" => list(node, 0, files, out),
            "codeBlock" => {
                out.push("```".to_owned());
                let mut raw = String::new();
                push_plain(node, &mut raw);
                let mut escaped = String::with_capacity(raw.len());
                push_escaped(&mut escaped, &raw);
                out.push(escaped);
                out.push("```".to_owned());
            }
            "blockquote" => {
                let mut quoted = Vec::new();
                blocks(children(node), files, &mut quoted);
                for line in quoted.iter().filter(|line| !line.trim().is_empty()) {
                    out.push(format!("&gt; {line}"));
                }
            }
            "table" => table(node, files, out),
            "rule" => {}
            "mediaSingle" | "mediaGroup" => {
                for child in children(node) {
                    let mut line = String::new();
                    if kind(child) == "media" {
                        push_media(child, files, &mut line);
                    } else {
                        push_inline(children(child), files, &mut line);
                    }
                    out.push(line);
                }
            }
            "media" => {
                let mut line = String::new();
                push_media(node, files, &mut line);
                out.push(line);
            }
            _ if node.get("content").is_some() => {
                blocks(children(node), files, out);
                continue;
            }
            _ => out.push(inline(slice::from_ref(node), files)),
        }
        out.push(String::new());
    }
}

/// Appends a list's items, `depth` levels in. Slack's parser reads indented
/// items as nested, so each level adds four spaces.
fn list(node: &Value, depth: usize, files: &Files, out: &mut Vec<String>) {
    let ordered = kind(node) == "orderedList";
    let start = node
        .pointer("/attrs/order")
        .and_then(Value::as_u64)
        .unwrap_or(1);
    let indent = "    ".repeat(depth);
    for (number, item) in (start..).zip(children(node)) {
        let marker = if ordered {
            format!("{number}.")
        } else {
            "•".to_owned()
        };
        let mut first = true;
        for child in children(item) {
            if matches!(kind(child), "bulletList" | "orderedList") {
                list(child, depth.saturating_add(1), files, out);
                continue;
            }
            let mut lines = Vec::new();
            blocks(slice::from_ref(child), files, &mut lines);
            for line in lines.iter().filter(|line| !line.trim().is_empty()) {
                if first {
                    out.push(format!("{indent}{marker} {line}"));
                    first = false;
                } else {
                    out.push(format!("{indent}    {line}"));
                }
            }
        }
    }
}

fn inline(nodes: &[Value], files: &Files) -> String {
    let mut out = String::new();
    push_inline(nodes, files, &mut out);
    out
}

fn push_inline(nodes: &[Value], files: &Files, out: &mut String) {
    for node in nodes {
        push_inline_node(node, files, out);
    }
}

fn push_inline_node(node: &Value, files: &Files, out: &mut String) {
    match kind(node) {
        "text" => push_marked(node, out),
        "hardBreak" => out.push('\n'),
        "mention" => {
            let name = attr(node, "text").unwrap_or("someone");
            out.push('@');
            push_escaped(out, name.trim_start_matches('@'));
        }
        "emoji" => push_escaped(
            out,
            attr(node, "text")
                .or_else(|| attr(node, "shortName"))
                .unwrap_or_default(),
        ),
        "inlineCard" | "blockCard" | "embedCard" => {
            if let Some(url) = attr(node, "url") {
                out.push('<');
                push_escaped(out, url);
                out.push('>');
            }
        }
        "status" => push_escaped(out, attr(node, "text").unwrap_or_default()),
        "date" => {
            if let Some(at) = attr(node, "timestamp")
                .and_then(|millis| millis.parse().ok())
                .and_then(|millis| Timestamp::from_millisecond(millis).ok())
            {
                let _ = write!(out, "{}", at.strftime("%Y-%m-%d"));
            }
        }
        "mediaInline" => push_media(node, files, out),
        _ => push_inline(children(node), files, out),
    }
}

/// A media node as an attachment reference, or as its `alt` text when it
/// matches no attachment
fn push_media(node: &Value, files: &Files, out: &mut String) {
    if let Some(file) = files.find(node) {
        out.push_str("<attachment:");
        out.push_str(&file.id);
        out.push('|');
        push_escaped(out, &file.filename);
        out.push('>');
        return;
    }
    out.push('[');
    push_escaped(
        out,
        attr(node, "alt")
            .filter(|alt| !alt.trim().is_empty())
            .unwrap_or("attachment"),
    );
    out.push(']');
}

/// A text node with its marks as mrkdwn markers. Spaces stay outside the
/// markers, where Slack's parser expects them.
fn push_marked(node: &Value, out: &mut String) {
    let raw = node.get("text").and_then(Value::as_str).unwrap_or_default();
    let marks = node
        .get("marks")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    if marks.is_empty() {
        push_escaped(out, raw);
        return;
    }

    let mut code = false;
    let mut strike = false;
    let mut em = false;
    let mut strong = false;
    let mut href: Option<&str> = None;
    for mark in marks {
        match kind(mark) {
            "code" => code = true,
            "strike" => strike = true,
            "em" => em = true,
            "strong" => strong = true,
            "link" if href.is_none() => href = attr(mark, "href"),
            _ => {}
        }
    }
    if !code && !strike && !em && !strong && href.is_none() {
        push_escaped(out, raw);
        return;
    }

    let trimmed = raw.trim();
    if trimmed.is_empty() {
        push_escaped(out, raw);
        return;
    }
    let lead_len = raw.len().saturating_sub(raw.trim_start().len());
    let (lead, rest) = raw.split_at_checked(lead_len).unwrap_or(("", raw));
    let trail = rest.get(trimmed.len()..).unwrap_or_default();

    out.push_str(lead);
    if !code {
        if strong {
            out.push('*');
        }
        if em {
            out.push('_');
        }
        if strike {
            out.push('~');
        }
    }
    if let Some(href) = href {
        out.push('<');
        push_escaped(out, href);
        out.push('|');
    }
    if code {
        out.push('`');
        push_escaped(out, trimmed);
        out.push('`');
    } else {
        push_escaped(out, trimmed);
    }
    if href.is_some() {
        out.push('>');
    }
    if !code {
        if strike {
            out.push('~');
        }
        if em {
            out.push('_');
        }
        if strong {
            out.push('*');
        }
    }
    out.push_str(trail);
}

/// The text of every node under `node`, for code blocks.
fn push_plain(node: &Value, out: &mut String) {
    if let Some(text) = node.get("text").and_then(Value::as_str) {
        out.push_str(text);
        return;
    }
    for child in children(node) {
        push_plain(child, out);
    }
}
