use super::*;
#[cfg(any(feature = "jira", feature = "github"))]
use crate::mrkdwn::table::table_cells;
use rstest::rstest;

fn text(text: &str) -> Span {
    Span::Text {
        text: text.to_owned(),
        style: Style::default(),
    }
}

fn bold(text: &str) -> Span {
    Span::Text {
        text: text.to_owned(),
        style: Style {
            bold: true,
            ..Style::default()
        },
    }
}

#[rstest]
#[case::bold_heading("*AI hackathon feedback* Guys", "AI hackathon feedback Guys")]
#[case::link_label("<https://youtu.be/abc|youtu.be/abc> watch", "youtu.be/abc watch")]
#[case::bare_link(
    "<https://example.test/a?b=1&amp;c=2>",
    "https://example.test/a?b=1&c=2"
)]
#[case::entities("a &lt; b &amp;&amp; c &gt; d", "a < b && c > d")]
#[case::channel_and_broadcast("<!here> see <#C123|general>", "@here see #general")]
#[case::code_fence("Run ```cargo test\n--lib``` now", "Run cargo test --lib now")]
#[case::snake_case("keep snake_case_names as is", "keep snake_case_names as is")]
#[case::unpaired_marker("5 * 3 = 15", "5 * 3 = 15")]
#[case::lines_join("first\n\nsecond", "first second")]
fn flattens_to_plain_text(#[case] input: &str, #[case] expected: &str) {
    assert_eq!(plain(input), expected);
}

#[test]
fn parses_blocks_and_styles() {
    let blocks = parse("*1. Title*\n&gt; quoted\n1. first\n• _second_\n\n```let x = 1;```");
    assert_eq!(
        blocks,
        [
            Block::Line(vec![bold("1. Title")]),
            Block::Quote(vec![text("quoted")]),
            Block::Item {
                marker: "1.".to_owned(),
                spans: vec![text("first")],
                nested: false,
            },
            Block::Item {
                marker: "•".to_owned(),
                spans: vec![Span::Text {
                    text: "second".to_owned(),
                    style: Style {
                        italic: true,
                        ..Style::default()
                    },
                }],
                nested: false,
            },
            Block::Code("let x = 1;".to_owned()),
        ]
    );
}

#[rstest]
#[case::lettered("a. 5 → smaller", "a.", true)]
#[case::lettered_paren("b) later", "b.", true)]
#[case::slack_nested_bullet("◦ detail", "◦", true)]
#[case::indented_bullet("    • detail", "◦", true)]
#[case::indented_number("   1. step", "1.", true)]
fn marks_nested_list_items(#[case] line: &str, #[case] marker: &str, #[case] nested: bool) {
    let blocks = parse(line);
    let Some(Block::Item {
        marker: parsed,
        nested: parsed_nested,
        ..
    }) = blocks.first()
    else {
        panic!("expected a list item in {blocks:?}");
    };
    assert_eq!((parsed.as_str(), *parsed_nested), (marker, nested));
}

#[rstest]
#[case::sentence("a sentence. Not a list")]
#[case::abbreviation("e.g. this one")]
#[case::capital("A. Capital letters stay text")]
fn keeps_lookalike_lines_as_text(#[case] line: &str) {
    assert!(matches!(parse(line).as_slice(), [Block::Line(_)]));
}

#[rstest]
#[case::own_line("<attachment:10001|shot &amp; more.png>")]
#[case::indented_under_an_item("    <attachment:10001|shot &amp; more.png>")]
fn an_attachment_alone_on_a_line_is_a_block(#[case] line: &str) {
    assert_eq!(
        parse(line),
        [Block::Attachment {
            id: "10001".to_owned(),
            label: "shot & more.png".to_owned(),
        }]
    );
}

#[test]
fn an_attachment_in_a_sentence_is_a_span() {
    assert_eq!(
        spans("Docs: <attachment:10002|api.json> here"),
        [
            text("Docs: "),
            Span::Attachment {
                id: "10002".to_owned(),
                label: "api.json".to_owned(),
            },
            text(" here"),
        ]
    );
    assert_eq!(plain("Docs: <attachment:10002|api.json>"), "Docs: api.json");
}

#[rstest]
#[case::not_a_number("<attachment:../etc|x>")]
#[case::no_id("<attachment:|x>")]
fn malformed_attachment_references_stay_text(#[case] line: &str) {
    assert_eq!(parse(line), [Block::Line(vec![text(line)])]);
}

#[test]
fn nests_styles_and_keeps_code_literal() {
    assert_eq!(
        spans("*bold ~gone~* and `*raw*`"),
        [
            bold("bold "),
            Span::Text {
                text: "gone".to_owned(),
                style: Style {
                    bold: true,
                    strike: true,
                    ..Style::default()
                },
            },
            text(" and "),
            Span::Code("*raw*".to_owned()),
        ]
    );
}

#[test]
fn pipe_rows_under_a_rule_are_a_table_with_a_head() {
    let blocks = parse(
        "Measured:\n\n| Page | Time |\n| :--- | ---: |\n| *System* | <https://x.test|a | b> |\n| `a\\|b` |  |\nAfter",
    );
    assert_eq!(
        blocks,
        [
            Block::Line(vec![text("Measured:")]),
            Block::Gap,
            Block::Table {
                head: Some(vec![vec![text("Page")], vec![text("Time")]]),
                rows: vec![
                    vec![
                        vec![bold("System")],
                        vec![Span::Link {
                            label: "a | b".to_owned(),
                            url: "https://x.test".to_owned(),
                        }],
                    ],
                    vec![vec![Span::Code("a|b".to_owned())], vec![]],
                ],
            },
            Block::Line(vec![text("After")]),
        ]
    );
    assert_eq!(
        plain("| Page | Time |\n| --- | --- |\n| LV | 47 ms |"),
        "Page | Time LV | 47 ms"
    );
}

#[rstest]
#[case::one_row("| alone |")]
#[case::open_end("| a | b\n| c | d")]
fn lone_or_open_pipe_rows_stay_text(#[case] text: &str) {
    assert!(
        parse(text)
            .iter()
            .all(|block| matches!(block, Block::Line(_)))
    );
}

#[test]
fn pipe_rows_without_a_rule_have_no_head() {
    assert_eq!(
        parse("| a | b |\n| c | d |"),
        [Block::Table {
            head: None,
            rows: vec![
                vec![vec![text("a")], vec![text("b")]],
                vec![vec![text("c")], vec![text("d")]],
            ],
        }]
    );
}

#[cfg(any(feature = "jira", feature = "github"))]
#[test]
fn written_rows_read_back_as_cells() {
    let cells = [
        "a | b",
        "<https://x.test|c | d>",
        "<https://x.test|e\\|f>",
        "",
    ];
    let row = table_row(&cells);
    assert_eq!(
        row,
        "| a \\| b | <https://x.test|c | d> | <https://x.test|e\\|f> |  |"
    );
    assert_eq!(table_cells(&row), cells);
    assert_eq!(table_rule(2), "| --- | --- |");
}

#[test]
fn an_unclosed_fence_stays_text() {
    assert_eq!(parse("a ```b"), [Block::Line(vec![text("a ```b")])]);
}
