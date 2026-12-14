//! Atlassian Document Format, the JSON that Jira's v3 API uses for rich text,
//! converted to Slack mrkdwn so the thread panel renders descriptions and
//! comments like Slack messages.
//!
//! Paragraphs, headings, lists, quotes, code, tables, mentions, and the text
//! marks carry over. Media becomes `[attachment]`, and unknown nodes keep
//! their text. Text is escaped, so `&`, `<`, and `>` read as written.

use jiff::Timestamp;
use serde_json::Value;
use std::{fmt::Write, slice};

/// The document `doc` as mrkdwn, with an empty line between blocks.
#[must_use]
pub fn to_mrkdwn(doc: &Value) -> String {
    let mut lines = Vec::new();
    blocks(children(doc), &mut lines);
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
fn blocks(nodes: &[Value], out: &mut Vec<String>) {
    for node in nodes {
        match kind(node) {
            "paragraph" => out.push(inline(children(node))),
            "heading" => {
                let text = inline(children(node));
                if !text.trim().is_empty() {
                    out.push(format!("*{}*", text.trim()));
                }
            }
            "bulletList" | "orderedList" => list(node, 0, out),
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
                blocks(children(node), &mut quoted);
                for line in quoted.iter().filter(|line| !line.trim().is_empty()) {
                    out.push(format!("&gt; {line}"));
                }
            }
            "table" => {
                for row in children(node) {
                    let cells: Vec<String> = children(row)
                        .iter()
                        .map(|cell| {
                            let mut lines = Vec::new();
                            blocks(children(cell), &mut lines);
                            lines
                                .iter()
                                .map(|line| line.trim())
                                .filter(|line| !line.is_empty())
                                .collect::<Vec<_>>()
                                .join(" ")
                        })
                        .collect();
                    out.push(cells.join(" | "));
                }
            }
            "rule" => {}
            "mediaSingle" | "mediaGroup" | "media" => out.push("[attachment]".to_owned()),
            _ if node.get("content").is_some() => {
                blocks(children(node), out);
                continue;
            }
            _ => out.push(inline(slice::from_ref(node))),
        }
        out.push(String::new());
    }
}

/// Appends a list's items, `depth` levels in. Slack's parser reads indented
/// items as nested, so each level adds four spaces.
fn list(node: &Value, depth: usize, out: &mut Vec<String>) {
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
                list(child, depth.saturating_add(1), out);
                continue;
            }
            let mut lines = Vec::new();
            blocks(slice::from_ref(child), &mut lines);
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

fn inline(nodes: &[Value]) -> String {
    let mut out = String::new();
    push_inline(nodes, &mut out);
    out
}

fn push_inline(nodes: &[Value], out: &mut String) {
    for node in nodes {
        push_inline_node(node, out);
    }
}

fn push_inline_node(node: &Value, out: &mut String) {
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
        _ => push_inline(children(node), out),
    }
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

fn push_escaped(out: &mut String, text: &str) {
    let mut rest = text;
    while let Some(pos) = rest.find(['&', '<', '>']) {
        out.push_str(rest.get(..pos).unwrap_or_default());
        let after = rest.get(pos..).unwrap_or_default();
        if let Some(tail) = after.strip_prefix('&') {
            out.push_str("&amp;");
            rest = tail;
        } else if let Some(tail) = after.strip_prefix('<') {
            out.push_str("&lt;");
            rest = tail;
        } else if let Some(tail) = after.strip_prefix('>') {
            out.push_str("&gt;");
            rest = tail;
        } else {
            break;
        }
    }
    out.push_str(rest);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mrkdwn;
    use rstest::rstest;
    use serde_json::json;

    fn inline_node(node: &Value) -> String {
        let mut out = String::new();
        push_inline_node(node, &mut out);
        out
    }

    /// A node of `kind` holding `content`.
    fn node(kind: &str, content: Value) -> Value {
        let mut node = json!({ "type": kind });
        node["content"] = content;
        node
    }

    fn doc(content: Value) -> Value {
        node("doc", content)
    }

    fn text(text: &str) -> Value {
        json!({ "type": "text", "text": text })
    }

    fn marked_text(text: &str, marks: Value) -> Value {
        let mut node = json!({ "type": "text", "text": text });
        node["marks"] = marks;
        node
    }

    fn paragraph(content: Value) -> Value {
        node("paragraph", content)
    }

    fn item(content: Value) -> Value {
        node("listItem", content)
    }

    #[test]
    fn converts_a_ticket_description() {
        let description = doc(json!([
            { "type": "heading", "attrs": { "level": 2 }, "content": [text("Acceptance criteria")] },
            paragraph(json!([
                text("Store "),
                marked_text("every", json!([{ "type": "strong" }])),
                text(" contact in "),
                marked_text("user_contacts", json!([{ "type": "code" }])),
                text(", see "),
                marked_text("the spec", json!([{ "type": "link", "attrs": { "href": "https://example.test/spec?a=1&b=2" } }])),
                text("."),
            ])),
            { "type": "orderedList", "attrs": { "order": 1 }, "content": [
                item(json!([
                    paragraph(json!([text("Normalize phones")])),
                    { "type": "bulletList", "content": [item(json!([paragraph(json!([text("LV: +371")]))]))] },
                ])),
                item(json!([paragraph(json!([text("Keep the newest email")]))])),
            ]},
            { "type": "codeBlock", "content": [text("if a < b && c > d {}")] },
            { "type": "blockquote", "content": [paragraph(json!([text("Ask "), { "type": "mention", "attrs": { "id": "1", "text": "@Pat" } }]))] },
            { "type": "mediaSingle", "content": [{ "type": "media", "attrs": { "id": "x" } }] },
        ]));
        assert_eq!(
            to_mrkdwn(&description),
            "*Acceptance criteria*\n\n\
             Store *every* contact in `user_contacts`, see <https://example.test/spec?a=1&amp;b=2|the spec>.\n\n\
             1. Normalize phones\n    • LV: +371\n2. Keep the newest email\n\n\
             ```\nif a &lt; b &amp;&amp; c &gt; d {}\n```\n\n\
             &gt; Ask @Pat\n\n\
             [attachment]"
        );
    }

    #[test]
    fn renders_through_the_mrkdwn_parser() {
        let description = doc(json!([
            { "type": "orderedList", "content": [item(json!([
                paragraph(json!([text("Question")])),
                { "type": "bulletList", "content": [item(json!([paragraph(json!([text("Answer")]))]))] },
            ]))]},
            paragraph(json!([text("a < b & c")])),
        ]));
        let blocks = mrkdwn::parse(&to_mrkdwn(&description));
        assert!(matches!(
            blocks.as_slice(),
            [
                mrkdwn::Block::Item { nested: false, .. },
                mrkdwn::Block::Item { nested: true, .. },
                mrkdwn::Block::Gap,
                mrkdwn::Block::Line(_),
            ]
        ));
        assert_eq!(
            mrkdwn::plain(&to_mrkdwn(&description)),
            "1. Question ◦ Answer a < b & c"
        );
    }

    #[rstest]
    #[case::spaces_stay_outside(marked_text(" bold ", json!([{ "type": "strong" }])), " *bold* ")]
    #[case::stacked_marks(
        marked_text("gone", json!([{ "type": "strong" }, { "type": "strike" }])),
        "*~gone~*"
    )]
    #[case::code_ignores_other_marks(
        marked_text("x", json!([{ "type": "code" }, { "type": "strong" }])),
        "`x`"
    )]
    #[case::hard_break(json!({ "type": "hardBreak" }), "\n")]
    #[case::smart_link(json!({ "type": "inlineCard", "attrs": { "url": "https://example.test/a" } }), "<https://example.test/a>")]
    #[case::date(json!({ "type": "date", "attrs": { "timestamp": "1796860800000" } }), "2026-12-10")]
    #[case::emoji(json!({ "type": "emoji", "attrs": { "shortName": ":tada:", "text": "🎉" } }), "🎉")]
    fn converts_inline_nodes(#[case] node: Value, #[case] expected: &str) {
        assert_eq!(inline_node(&node), expected);
    }

    #[test]
    fn tables_become_one_line_per_row() {
        let cell = |value: &str| json!({ "type": "tableCell", "content": [paragraph(json!([text(value)]))] });
        let table = doc(json!([{ "type": "table", "content": [
            { "type": "tableRow", "content": [cell("Country"), cell("Prefix")] },
            { "type": "tableRow", "content": [cell("LV"), cell("+371")] },
        ]}]));
        assert_eq!(to_mrkdwn(&table), "Country | Prefix\nLV | +371");
    }

    #[test]
    fn an_empty_document_is_empty() {
        assert_eq!(to_mrkdwn(&doc(json!([paragraph(json!([]))]))), "");
        assert_eq!(to_mrkdwn(&Value::Null), "");
    }

    #[rstest]
    #[case::nested_mention("acc-me", true)]
    #[case::someone_else("acc-other", false)]
    fn mentions_find_the_account_anywhere_in_the_document(
        #[case] account_id: &str,
        #[case] expected: bool,
    ) {
        let body = doc(json!([
            { "type": "paragraph", "content": [{ "type": "text", "text": "Ready for QA" }] },
            {
                "type": "bulletList",
                "content": [{
                    "type": "listItem",
                    "content": [{
                        "type": "paragraph",
                        "content": [
                            { "type": "mention", "attrs": { "id": "acc-me", "text": "@Sam" } },
                            { "type": "text", "text": " can you check?" }
                        ]
                    }]
                }]
            }
        ]));
        assert_eq!(mentions(&body, account_id), expected);
    }
}
