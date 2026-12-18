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

/// A line that starts and ends with `|`, like a Markdown table row
fn is_table_row(line: &str) -> bool {
    let line = line.trim();
    line.len() > 1 && line.starts_with('|') && line.ends_with('|')
}

/// The pipe `rows` as a table, with the first as its head when a rule of
/// dashes, such as `| --- | :-: |`, follows it.
fn table(rows: &[&str]) -> Block {
    let headed = rows.get(1).is_some_and(|row| is_rule(&table_cells(row)));
    let mut cells = rows
        .iter()
        .map(|row| table_cells(row).iter().map(|cell| spans(cell)).collect());
    let head = if headed { cells.next() } else { None };
    Block::Table {
        head,
        rows: cells.skip(usize::from(headed)).collect(),
    }
}

/// Whether the trimmed `cells` of a row are a rule of dashes, such as
/// `| --- | :-: |`, which marks the row above as a table's head.
pub(crate) fn is_rule<S: AsRef<str>>(cells: &[S]) -> bool {
    cells.iter().all(|cell| {
        let dashes = cell.as_ref().trim_start_matches(':').trim_end_matches(':');
        !dashes.is_empty() && dashes.bytes().all(|byte| byte == b'-')
    })
}

/// The trimmed cells of a pipe `row`. A `|` inside a `<...>` reference, or
/// escaped as `\|` outside one, belongs to its cell. A reference stays as
/// written, as [`table_row`] leaves it.
fn table_cells(row: &str) -> Vec<String> {
    let row = row.trim();
    let row = row.strip_prefix('|').unwrap_or(row);
    let row = row.strip_suffix('|').unwrap_or(row);
    let mut cells = Vec::new();
    let mut cell = String::new();
    let mut in_reference = false;
    let mut chars = row.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' if !in_reference && chars.as_str().starts_with('|') => {
                chars.next();
                cell.push('|');
            }
            '|' if !in_reference => {
                cells.push(cell.trim().to_owned());
                cell.clear();
            }
            _ => {
                if c == '<' {
                    in_reference = true;
                } else if c == '>' {
                    in_reference = false;
                }
                cell.push(c);
            }
        }
    }
    cells.push(cell.trim().to_owned());
    cells
}

/// `cells`, each one line of mrkdwn, as a pipe row that [`parse`] reads back
/// as a table row. A `|` outside a `<...>` reference is escaped as `\|`.
#[cfg(any(feature = "jira", feature = "github"))]
pub(crate) fn table_row<S: AsRef<str>>(cells: &[S]) -> String {
    let mut row = String::from("|");
    for cell in cells {
        row.push(' ');
        let mut in_reference = false;
        for c in cell.as_ref().trim().chars() {
            match c {
                '<' => in_reference = true,
                '>' => in_reference = false,
                '|' if !in_reference => row.push('\\'),
                _ => {}
            }
            row.push(c);
        }
        row.push_str(" |");
    }
    row
}

/// The `| --- |` rule that marks the row above it as a table's head
#[cfg(any(feature = "jira", feature = "github"))]
pub(crate) fn table_rule(columns: usize) -> String {
    let mut rule = String::from("|");
    for _ in 0..columns {
        rule.push_str(" --- |");
    }
    rule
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

fn spans(line: &str) -> Vec<Span> {
    let mut out = Vec::new();
    inline(line, Style::default(), &mut out);
    out
}

fn inline(text: &str, style: Style, out: &mut Vec<Span>) {
    let mut plain_start = 0;
    let mut pos = 0;
    let mut previous = None;
    let mut no_backtick = false;
    let mut no_gt = false;
    while let Some(rest) = text.get(pos..) {
        let Some(offset) = rest.find(['`', '<', '*', '_', '~']) else {
            break;
        };
        if offset > 0 {
            previous = rest
                .get(..offset)
                .and_then(|prefix| prefix.chars().next_back());
        }
        let marker_pos = pos.saturating_add(offset);
        let Some(current) = text.get(marker_pos..).and_then(|s| s.chars().next()) else {
            break;
        };
        let after_pos = marker_pos.saturating_add(current.len_utf8());
        let after = text.get(after_pos..).unwrap_or_default();
        match current {
            '`' if !no_backtick => {
                if let Some(end) = after.find('`') {
                    if end > 0
                        && let Some((inside, _)) = enclosed(after, end)
                    {
                        flush_slice(
                            text.get(plain_start..marker_pos).unwrap_or_default(),
                            style,
                            out,
                        );
                        out.push(Span::Code(unescape(inside)));
                        pos = after_pos.saturating_add(end).saturating_add(1);
                        plain_start = pos;
                        previous = Some(current);
                        continue;
                    }
                } else {
                    no_backtick = true;
                }
            }
            '<' if !no_gt => {
                if let Some(end) = after.find('>') {
                    if let Some((inside, _)) = enclosed(after, end)
                        && let Some(span) = reference(inside)
                    {
                        flush_slice(
                            text.get(plain_start..marker_pos).unwrap_or_default(),
                            style,
                            out,
                        );
                        out.push(span);
                        pos = after_pos.saturating_add(end).saturating_add(1);
                        plain_start = pos;
                        previous = Some(current);
                        continue;
                    }
                } else {
                    no_gt = true;
                }
            }
            '*' | '_' | '~' if previous.is_none_or(|before: char| !before.is_alphanumeric()) => {
                if let Some(end) = closing(after, current)
                    && let Some((inside, _)) = enclosed(after, end)
                {
                    flush_slice(
                        text.get(plain_start..marker_pos).unwrap_or_default(),
                        style,
                        out,
                    );
                    inline(inside, styled(style, current), out);
                    pos = after_pos.saturating_add(end).saturating_add(1);
                    plain_start = pos;
                    previous = Some(current);
                    continue;
                }
            }
            _ => {}
        }
        previous = Some(current);
        pos = after_pos;
    }
    flush_slice(text.get(plain_start..).unwrap_or_default(), style, out);
}

/// Splits `text` around the one-byte closing marker at `end`.
fn enclosed(text: &str, end: usize) -> Option<(&str, &str)> {
    let (inside, tail) = text.split_at_checked(end)?;
    Some((inside, tail.get(1..)?))
}

const fn styled(mut style: Style, marker: char) -> Style {
    match marker {
        '*' => style.bold = true,
        '_' => style.italic = true,
        _ => style.strike = true,
    }
    style
}

/// Where the one-byte `marker` closes a span that starts at the beginning of
/// `text`: the span is not empty, does not start or end with whitespace, and
/// the closing marker is not followed by a letter or digit.
fn closing(text: &str, marker: char) -> Option<usize> {
    if text.chars().next().is_none_or(char::is_whitespace) {
        return None;
    }
    text.match_indices(marker).map(|(end, _)| end).find(|&end| {
        enclosed(text, end).is_some_and(|(inside, tail)| {
            !inside.is_empty()
                && !inside.ends_with(char::is_whitespace)
                && tail
                    .chars()
                    .next()
                    .is_none_or(|next| !next.is_alphanumeric())
        })
    })
}

/// The inside of `<...>`: a link, a channel, group, or broadcast reference,
/// or a user Slack could not name.
fn reference(inner: &str) -> Option<Span> {
    let (target, label) = match inner.split_once('|') {
        Some((target, label)) => (target, Some(unescape(label))),
        None => (inner, None),
    };
    let text = |text: String| Span::Text {
        text,
        style: Style::default(),
    };
    if ["http://", "https://", "mailto:"]
        .iter()
        .any(|scheme| target.starts_with(scheme))
    {
        let url = unescape(target);
        let label = label.unwrap_or_else(|| url.trim_start_matches("mailto:").to_owned());
        return Some(Span::Link { label, url });
    }
    if let Some(id) = target.strip_prefix("attachment:")
        && !id.is_empty()
        && id.bytes().all(|byte| byte.is_ascii_digit())
    {
        return Some(Span::Attachment {
            id: id.to_owned(),
            label: label.unwrap_or_else(|| "attachment".to_owned()),
        });
    }
    if let Some(channel) = target.strip_prefix('#') {
        return Some(text(format!("#{}", label.as_deref().unwrap_or(channel))));
    }
    if let Some(user) = target.strip_prefix('@') {
        return Some(text(format!("@{}", label.as_deref().unwrap_or(user))));
    }
    let special = target.strip_prefix('!')?;
    if let Some(label) = label {
        return Some(text(label));
    }
    matches!(special, "here" | "channel" | "everyone").then(|| text(format!("@{special}")))
}

fn flush_slice(pending: &str, style: Style, out: &mut Vec<Span>) {
    if pending.is_empty() {
        return;
    }
    out.push(Span::Text {
        text: unescape(pending),
        style,
    });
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

fn unescape(text: &str) -> String {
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
}
