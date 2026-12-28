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

use crate::mrkdwn::{is_rule, join_lines, push_escaped, table_row, table_rule};
pub use crate::sources::jira::adf::files::{Files, needs_media_ids_for_names};
use jiff::Timestamp;
use serde_json::Value;
use std::{borrow::Cow, fmt::Write, slice};

/// The document `doc` as mrkdwn, with an empty line between blocks. Media
/// refers to the attachments in `files`.
#[must_use]
pub fn to_mrkdwn(doc: &Value, files: &Files) -> String {
    let mut lines = Vec::new();
    blocks(children(doc), files, &mut lines);
    join_lines(&lines)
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
            kind if is_list(kind) => list(node, 0, files, out),
            "codeBlock" => {
                out.push("```".to_owned());
                let mut escaped = String::new();
                push_plain_escaped(node, &mut escaped);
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

fn is_list(kind: &str) -> bool {
    matches!(
        kind,
        "bulletList" | "orderedList" | "taskList" | "decisionList"
    )
}

/// Appends a list's items, `depth` levels in. Slack's parser reads indented
/// items as nested, so each level adds four spaces. Action items show
/// whether they are done.
fn list(node: &Value, depth: usize, files: &Files, out: &mut Vec<String>) {
    let ordered = kind(node) == "orderedList";
    let start = node
        .pointer("/attrs/order")
        .and_then(Value::as_u64)
        .unwrap_or(1);
    let indent = "    ".repeat(depth);
    let mut lines = Vec::new();
    for (number, item) in (start..).zip(children(node)) {
        // A nested task list is a sibling of the items, not inside one.
        if is_list(kind(item)) {
            list(item, depth.saturating_add(1), files, out);
            continue;
        }
        let marker: Cow<'static, str> = match kind(item) {
            "taskItem" | "blockTaskItem" if attr(item, "state") == Some("DONE") => {
                Cow::Borrowed("• ☑")
            }
            "taskItem" | "blockTaskItem" => Cow::Borrowed("• ☐"),
            _ if ordered => Cow::Owned(format!("{number}.")),
            _ => Cow::Borrowed("•"),
        };
        // These hold text directly, where other items hold blocks.
        let holds_text = matches!(kind(item), "taskItem" | "decisionItem");
        let parts = if holds_text {
            slice::from_ref(item)
        } else {
            children(item)
        };
        let mut first = true;
        for child in parts {
            if is_list(kind(child)) {
                list(child, depth.saturating_add(1), files, out);
                continue;
            }
            lines.clear();
            if holds_text {
                lines.push(inline(children(child), files));
            } else {
                blocks(slice::from_ref(child), files, &mut lines);
            }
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

/// The escaped text of every node under `node`, for code blocks.
fn push_plain_escaped(node: &Value, out: &mut String) {
    if let Some(text) = node.get("text").and_then(Value::as_str) {
        push_escaped(out, text);
        return;
    }
    for child in children(node) {
        push_plain_escaped(child, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{domain::Attachment, mrkdwn};
    use rstest::rstest;
    use serde_json::json;
    use std::collections::HashMap;

    fn inline_node(node: &Value) -> String {
        let mut out = String::new();
        push_inline_node(node, &Files::default(), &mut out);
        out
    }

    fn render(doc: &Value) -> String {
        to_mrkdwn(doc, &Files::default())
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
            render(&description),
            "*Acceptance criteria*\n\n\
             Store *every* contact in `user_contacts`, see <https://example.test/spec?a=1&amp;b=2|the spec>.\n\n\
             1. Normalize phones\n    • LV: +371\n2. Keep the newest email\n\n\
             ```\nif a &lt; b &amp;&amp; c &gt; d {}\n```\n\n\
             &gt; Ask @Pat\n\n\
             [attachment]"
        );
    }

    #[test]
    fn action_items_and_decisions_stay_whole_list_items() {
        let task = |state: &str, content: Value| {
            let mut item = node("taskItem", content);
            item["attrs"] = json!({ "localId": "1", "state": state });
            item
        };
        let description = doc(json!([
            node(
                "taskList",
                json!([
                    task(
                        "DONE",
                        json!([
                            text("Map "),
                            marked_text("every", json!([{ "type": "strong" }])),
                            text(" status"),
                        ])
                    ),
                    node("taskList", json!([task("TODO", json!([text("Ask Pat")]))])),
                ])
            ),
            node(
                "decisionList",
                json!([node("decisionItem", json!([text("Keep the old names")]))])
            ),
        ]));
        assert_eq!(
            render(&description),
            "• ☑ Map *every* status\n    • ☐ Ask Pat\n\n• Keep the old names"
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
        let blocks = mrkdwn::parse(&render(&description));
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
            mrkdwn::plain(&render(&description)),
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
    fn tables_become_pipe_rows() {
        let cell = |kind: &str, value: &str| json!({ "type": kind, "content": [paragraph(json!([text(value)]))] });
        let table = |head: &str| {
            doc(json!([{ "type": "table", "content": [
                { "type": "tableRow", "content": [cell(head, "Country"), cell(head, "Prefix")] },
                { "type": "tableRow", "content": [cell("tableCell", "LV"), cell("tableCell", "+371 | 2")] },
            ]}]))
        };
        assert_eq!(
            render(&table("tableHeader")),
            "| Country | Prefix |\n| --- | --- |\n| LV | +371 \\| 2 |"
        );
        assert_eq!(
            render(&table("tableCell")),
            "| Country | Prefix |\n| LV | +371 \\| 2 |"
        );
    }

    #[test]
    fn a_hard_break_keeps_its_cell_on_the_row() {
        let cell = json!({ "type": "tableCell", "content": [paragraph(json!([
            text("a"), { "type": "hardBreak" }, text("b"),
        ]))] });
        let table = doc(json!([{ "type": "table", "content": [
            { "type": "tableRow", "content": [cell, cell] },
            { "type": "tableRow", "content": [cell, cell] },
        ]}]));
        assert_eq!(render(&table), "| a b | a b |\n| a b | a b |");
    }

    #[rstest]
    #[case::code_in_a_cell(json!({ "type": "codeBlock", "content": [text("a | b")] }))]
    #[case::quoted_code_in_a_cell(json!({ "type": "blockquote", "content": [
        { "type": "codeBlock", "content": [text("a | b")] },
    ]}))]
    #[case::dashes_under_the_first_row(paragraph(json!([text("-")])))]
    fn rows_that_would_not_parse_back_stay_text(#[case] content: Value) {
        let cell = |content: Value| json!({ "type": "tableCell", "content": [content] });
        let table = doc(json!([{ "type": "table", "content": [
            { "type": "tableRow", "content": [cell(paragraph(json!([text("LV")]))), cell(paragraph(json!([text("ok")])))] },
            { "type": "tableRow", "content": [cell(paragraph(json!([text("-")]))), cell(content)] },
        ]}]));
        let rendered = render(&table);
        assert!(rendered.starts_with("LV | ok\n- | "), "{rendered}");
        assert!(!rendered.contains("\\|"), "{rendered}");
    }

    #[test]
    fn a_lone_row_without_a_head_stays_a_line() {
        let cell = |value: &str| json!({ "type": "tableCell", "content": [paragraph(json!([text(value)]))] });
        let table = doc(json!([{ "type": "table", "content": [
            { "type": "tableRow", "content": [cell("LV"), cell("+371 | 2")] },
        ]}]));
        assert_eq!(
            mrkdwn::parse(&render(&table)),
            mrkdwn::parse("LV | +371 | 2")
        );
    }

    #[test]
    fn an_empty_document_is_empty() {
        assert_eq!(render(&doc(json!([paragraph(json!([]))]))), "");
        assert_eq!(render(&Value::Null), "");
    }

    fn attachment(id: &str, filename: &str, mime_type: &str) -> Attachment {
        Attachment {
            id: id.to_owned(),
            filename: filename.to_owned(),
            mime_type: mime_type.to_owned(),
            size: 2048,
            url: format!("https://example.test/rest/api/3/attachment/content/{id}"),
        }
    }

    /// `shot.png` twice, the newer as 10003, and `api.json`, whose Media
    /// Services id is known
    fn files() -> Files {
        Files::new(
            vec![
                attachment("10001", "shot.png", "image/png"),
                attachment("10002", "api.json", "application/json"),
                attachment("10003", "shot.png", "image/png"),
                attachment("10004", "unused & old.txt", "text/plain"),
            ],
            HashMap::from([("media-json".to_owned(), "10002".to_owned())]),
        )
    }

    fn media(attrs: Value) -> Value {
        let mut node = json!({ "type": "media" });
        node["attrs"] = attrs;
        node
    }

    #[rstest]
    #[case::newest_file_named_by_alt(
        json!({ "type": "file", "id": "media-shot", "alt": "shot.png", "collection": "" }),
        "<attachment:10003|shot.png>"
    )]
    #[case::media_id_wins_over_alt(
        json!({ "type": "file", "id": "media-json", "alt": "shot.png" }),
        "<attachment:10002|api.json>"
    )]
    #[case::unmatched_keeps_alt(
        json!({ "type": "file", "id": "media-gone", "alt": "gone <1>.png" }),
        "[gone &lt;1&gt;.png]"
    )]
    #[case::external_is_not_an_attachment(
        json!({ "type": "external", "url": "https://example.test/shot.png", "alt": "shot.png" }),
        "[shot.png]"
    )]
    fn media_single_refers_to_its_attachment(#[case] attrs: Value, #[case] expected: &str) {
        let description = doc(json!([node("mediaSingle", json!([media(attrs)]))]));
        assert_eq!(to_mrkdwn(&description, &files()), expected);
    }

    #[test]
    fn a_caption_keeps_its_text_below_the_image() {
        let description = doc(json!([node(
            "mediaSingle",
            json!([
                media(json!({ "type": "file", "id": "media-json" })),
                node("caption", json!([text("Before the fix")])),
            ])
        )]));
        assert_eq!(
            to_mrkdwn(&description, &files()),
            "<attachment:10002|api.json>\nBefore the fix"
        );
    }

    #[test]
    fn media_group_puts_each_file_on_its_own_line() {
        let description = doc(json!([node(
            "mediaGroup",
            json!([
                media(json!({ "type": "file", "id": "a", "alt": "shot.png" })),
                media(json!({ "type": "file", "id": "b" })),
            ])
        )]));
        let blocks = mrkdwn::parse(&to_mrkdwn(&description, &files()));
        assert_eq!(
            blocks,
            [
                mrkdwn::Block::Attachment {
                    id: "10003".to_owned(),
                    label: "shot.png".to_owned(),
                },
                mrkdwn::Block::Line(vec![mrkdwn::Span::Text {
                    text: "[attachment]".to_owned(),
                    style: mrkdwn::Style::default(),
                }]),
            ]
        );
    }

    #[rstest]
    #[case::named_by_alt(json!({ "type": "file", "id": "m", "alt": "api.json" }), false)]
    #[case::known_media_id(json!({ "type": "file", "id": "media-json" }), false)]
    #[case::inline_without_alt(json!({ "type": "file", "id": "m" }), true)]
    #[case::alt_names_no_attachment(json!({ "type": "file", "id": "m", "alt": "x.png" }), true)]
    #[case::alt_names_two_attachments(json!({ "type": "file", "id": "m", "alt": "shot.png" }), true)]
    #[case::external(json!({ "type": "external", "url": "https://example.test/x.png" }), false)]
    fn media_ids_are_needed_only_for_files_alt_cannot_name(
        #[case] attrs: Value,
        #[case] expected: bool,
    ) {
        let comment = doc(json!([paragraph(json!([
            { "type": "mediaInline", "attrs": attrs },
        ]))]));
        assert_eq!(files().needs_media_ids(&comment), expected);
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
