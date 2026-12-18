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
    let cell =
        |value: &str| json!({ "type": "tableCell", "content": [paragraph(json!([text(value)]))] });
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
