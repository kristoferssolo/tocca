//! Slack's `mrkdwn` message format, parsed into blocks of styled spans for the
//! thread panel and flattened to plain text for titles.
//!
//! Covers what Slack sends in a message's `text`: `*bold*`, `_italic_`,
//! `~strike~`, inline and fenced code, `>` quotes, bulleted and numbered list
//! lines, `<url|label>` links, channel, group, and broadcast references, and
//! the `&amp;`, `&lt;`, `&gt;` escapes. User mentions arrive already rendered
//! as `@Name`. Web addresses written without `<...>`, as Jira and GitHub text
//! has them, are links too. Anything unrecognized stays as written.
//!
//! tocca adds one reference of its own, `<attachment:ID|name>`, for a Jira
//! attachment. Alone on a line, it is a block the panel can show an image in.
//! It also reads two or more lines of Markdown pipe rows, such as
//! `| a | b |`, as a table, so the Jira and GitHub converters can keep one,
//! and a code fence opening with a `<suggestion>` line as a suggested change
//! from a GitHub review.

mod inline;
mod table;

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
    /// A change suggested in a review: the lines it replaces, which may be
    /// unknown and so empty, and the lines it puts in their place, none when
    /// it deletes them
    Suggestion {
        removed: Vec<String>,
        added: Vec<String>,
    },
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

/// The line opening a code fence that holds a suggested change. Each line
/// after it starts with `-` for a line it replaces or `+` for a line it puts
/// in, with backticks written as `&#96;` so a fence in the code cannot close
/// it. Slack escapes `<` in what people write, so no message can open a fence
/// with it.
pub(crate) const SUGGESTION: &str = "<suggestion>";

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
    if !text.contains(['\n', '`', '<', '*', '_', '~', '&']) && !has_list_prefix(text.trim_start()) {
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
            Block::Code(code) => push_words(&mut line, &code),
            Block::Suggestion { added, .. } => {
                for added in &added {
                    push_words(&mut line, added);
                }
                if line.is_empty() {
                    line.push_str("Suggested change");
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

/// The words of `text`, each after a space unless `out` is empty.
fn push_words(out: &mut String, text: &str) {
    for word in text.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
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
    let code = code.strip_suffix('\n').unwrap_or(code);
    let block = code
        .strip_prefix(SUGGESTION)
        .filter(|rest| rest.is_empty() || rest.starts_with('\n'))
        .map_or_else(|| Block::Code(unescape(code)), suggestion);
    push_block(blocks, block);
}

/// The suggested change in the `-` and `+` lines of a fence opened with
/// [`SUGGESTION`]. Other lines are left out.
fn suggestion(lines: &str) -> Block {
    let mut removed = Vec::new();
    let mut added = Vec::new();
    for raw in lines.split('\n') {
        let decode = |line: &str| {
            // Other escapes start `&amp;`, `&lt;`, or `&gt;`, so this finds
            // only escaped backticks.
            if line.contains("&#96;") {
                unescape(&line.replace("&#96;", "`"))
            } else {
                unescape(line)
            }
        };
        if let Some(line) = raw.strip_prefix('-') {
            removed.push(decode(line));
        } else if let Some(line) = raw.strip_prefix('+') {
            added.push(decode(line));
        }
    }
    Block::Suggestion { removed, added }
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
    if matches!(block, Block::Code(_) | Block::Suggestion { .. })
        && blocks.last() == Some(&Block::Gap)
    {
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
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Block::Gap;
    }
    if let Some(quoted) = line.strip_prefix("&gt;") {
        return Block::Quote(spans(quoted.trim_start()));
    }
    if trimmed.starts_with("<attachment:")
        && trimmed.ends_with('>')
        && let Ok([Span::Attachment { id, label }]) = <[Span; 1]>::try_from(spans(trimmed))
    {
        return Block::Attachment { id, label };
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

/// Zero-allocation check matching [`list_item`] for the [`plain`] fast path
fn has_list_prefix(line: &str) -> bool {
    if ["• ", "- ", "* ", "◦ ", "▪ "]
        .iter()
        .any(|bullet| line.starts_with(bullet))
    {
        return true;
    }
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    let prefix = if digits > 0 {
        digits
    } else if line.starts_with(|c: char| c.is_ascii_lowercase()) {
        1
    } else {
        return false;
    };
    line.get(prefix..)
        .is_some_and(|rest| rest.starts_with(". ") || rest.starts_with(") "))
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

/// Joins `lines` with single empty lines between blocks and none at the ends
#[cfg(any(feature = "jira", feature = "github"))]
pub(crate) fn join_lines(lines: &[String]) -> String {
    let cap: usize = lines.iter().map(|line| line.len().saturating_add(1)).sum();
    let mut out = String::with_capacity(cap);
    let mut pending_blank = false;
    for line in lines {
        if line.trim().is_empty() {
            if !out.is_empty() {
                pending_blank = true;
            }
            continue;
        }
        if !out.is_empty() {
            out.push('\n');
            if pending_blank {
                out.push('\n');
            }
        }
        pending_blank = false;
        out.push_str(line);
    }
    out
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

#[cfg(test)]
mod tests {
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

    #[rstest]
    #[case::comma("Finea: ", "https://x.test/issues/SERVICE-DQ", ",")]
    #[case::sentence_end("See ", "https://x.test/a.html", ".")]
    #[case::parentheses("(", "https://x.test/a", ").")]
    #[case::own_parentheses("", "https://x.test/a_(b)", "")]
    #[case::markers_inside("", "https://x.test/_a_/*b*/c", " now")]
    #[case::marker_at_the_end("", "https://x.test/a_", " now")]
    #[case::address_inside("", "https://x.test/?to=https://y.test", "")]
    #[case::unpaired_marker_before("5 * 3 ", "http://x.test", "")]
    #[case::query("", "https://x.test/?a=1&amp;b=2", "; next")]
    #[case::escaped_brackets("&lt;", "https://x.test/a", "&gt;")]
    fn bare_urls_are_links(#[case] before: &str, #[case] url: &str, #[case] after: &str) {
        let link = Span::Link {
            label: unescape(url),
            url: unescape(url),
        };
        let mut expected = vec![text(&unescape(before)), link, text(&unescape(after))];
        expected.retain(|span| *span != text(""));
        assert_eq!(spans(&format!("{before}{url}{after}")), expected);
    }

    #[test]
    fn a_comma_alone_separates_bare_urls_in_bold() {
        let link = |url: &str| Span::Link {
            label: url.to_owned(),
            url: url.to_owned(),
        };
        assert_eq!(
            spans("*https://x.test/a,https://y.test/b*"),
            [
                link("https://x.test/a"),
                bold(","),
                link("https://y.test/b")
            ]
        );
    }

    #[rstest]
    #[case::no_host("https:// and http://.")]
    #[case::inside_a_word("xhttps://x.test")]
    fn lookalike_urls_stay_text(#[case] line: &str) {
        assert_eq!(spans(line), [text(line)]);
    }

    #[test]
    fn nests_styles_and_keeps_code_literal() {
        assert_eq!(
            spans("*bold ~gone~* and `*raw* https://x.test`"),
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
                Span::Code("*raw* https://x.test".to_owned()),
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

    fn suggestion(removed: &[&str], added: &[&str]) -> Block {
        Block::Suggestion {
            removed: removed.iter().map(|line| (*line).to_owned()).collect(),
            added: added.iter().map(|line| (*line).to_owned()).collect(),
        }
    }

    #[rstest]
    #[case::replacement(
        "Try:\n\n```\n<suggestion>\n-a = b &amp;&amp; c\n+a = 1 &lt; 2\n```\nThanks",
        vec![
            Block::Line(vec![text("Try:")]),
            suggestion(&["a = b && c"], &["a = 1 < 2"]),
            Block::Line(vec![text("Thanks")]),
        ]
    )]
    #[case::deletion_of_unknown_lines("```\n<suggestion>\n```", vec![suggestion(&[], &[])])]
    #[case::empty_line_and_indent(
        "```\n<suggestion>\n-    a\n+\n+    b\n```",
        vec![suggestion(&["    a"], &["", "    b"])]
    )]
    #[case::escaped_marker_is_code(
        "```&lt;suggestion&gt;\n+a```",
        vec![Block::Code("<suggestion>\n+a".to_owned())]
    )]
    #[case::marker_with_more_is_code(
        "```<suggestions>\n+a```",
        vec![Block::Code("<suggestions>\n+a".to_owned())]
    )]
    fn suggestion_fences_are_suggested_changes(
        #[case] message: &str,
        #[case] expected: Vec<Block>,
    ) {
        assert_eq!(parse(message), expected);
    }

    #[test]
    fn a_deletion_flattens_to_its_heading() {
        assert_eq!(plain("```\n<suggestion>\n-old\n```"), "Suggested change");
    }

    #[test]
    fn a_suggestion_flattens_to_its_new_lines() {
        assert_eq!(
            plain("Use:\n```\n<suggestion>\n-old\n+new  value\n```"),
            "Use: new value"
        );
    }
}
