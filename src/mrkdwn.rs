//! Slack's `mrkdwn` message format, parsed into blocks of styled spans for the
//! thread panel and flattened to plain text for titles.
//!
//! Covers what Slack sends in a message's `text`: `*bold*`, `_italic_`,
//! `~strike~`, inline and fenced code, `>` quotes, bulleted and numbered list
//! lines, `<url|label>` links, channel, group, and broadcast references, and
//! the `&amp;`, `&lt;`, `&gt;` escapes. User mentions arrive already rendered
//! as `@Name`. Anything unrecognized stays as written.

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
    Text { text: String, style: Style },
    Code(String),
    Link { label: String, url: String },
}

/// Parses a Slack message. Code fences split the text first, so markup inside
/// them stays literal; an unclosed fence is text.
#[must_use]
pub fn parse(text: &str) -> Vec<Block> {
    let mut parts: Vec<String> = text.split("```").map(str::to_owned).collect();
    if parts.len().is_multiple_of(2)
        && let Some(unclosed) = parts.pop()
        && let Some(before) = parts.last_mut()
    {
        before.push_str("```");
        before.push_str(&unclosed);
    }
    let mut blocks = Vec::new();
    for (index, part) in parts.iter().enumerate() {
        if index.is_multiple_of(2) {
            blocks.extend(part.split('\n').map(line_block));
            continue;
        }
        let code = part.strip_prefix('\n').unwrap_or(part);
        blocks.push(Block::Code(unescape(
            code.strip_suffix('\n').unwrap_or(code),
        )));
    }
    drop_stray_gaps(blocks)
}

/// The message as one line of plain text, for titles.
#[must_use]
pub fn plain(text: &str) -> String {
    let mut lines = Vec::new();
    for block in parse(text) {
        let line = match block {
            Block::Line(spans) | Block::Quote(spans) => spans_text(&spans),
            Block::Item { marker, spans, .. } => format!("{marker} {}", spans_text(&spans)),
            Block::Code(code) => code.split_whitespace().collect::<Vec<_>>().join(" "),
            Block::Gap => continue,
        };
        if !line.trim().is_empty() {
            lines.push(line.trim().to_owned());
        }
    }
    lines.join(" ")
}

fn spans_text(spans: &[Span]) -> String {
    spans
        .iter()
        .map(|span| match span {
            Span::Text { text, .. } | Span::Code(text) => text.as_str(),
            Span::Link { label, .. } => label.as_str(),
        })
        .collect()
}

/// Gaps only separate content: none at either end, next to a code block, or
/// twice in a row.
fn drop_stray_gaps(blocks: Vec<Block>) -> Vec<Block> {
    let mut kept: Vec<Block> = Vec::with_capacity(blocks.len());
    for block in blocks {
        let after_content = matches!(
            kept.last(),
            Some(Block::Line(_) | Block::Quote(_) | Block::Item { .. })
        );
        if block == Block::Gap && !after_content {
            continue;
        }
        if matches!(block, Block::Code(_)) && kept.last() == Some(&Block::Gap) {
            kept.pop();
        }
        kept.push(block);
    }
    if kept.last() == Some(&Block::Gap) {
        kept.pop();
    }
    kept
}

fn line_block(line: &str) -> Block {
    if line.trim().is_empty() {
        return Block::Gap;
    }
    if let Some(quoted) = line.strip_prefix("&gt;") {
        return Block::Quote(spans(quoted.trim_start()));
    }
    let unindented = line.trim_start();
    if let Some((marker, rest, nested)) = list_item(unindented) {
        let nested = nested || unindented.len() < line.len();
        let marker = if nested && marker == "•" {
            "◦".to_owned()
        } else {
            marker
        };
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
/// lettered items answer the numbered one above. Bullets come back as `•`.
fn list_item(line: &str) -> Option<(String, &str, bool)> {
    for (bullet, nested) in [
        ("• ", false),
        ("- ", false),
        ("* ", false),
        ("◦ ", true),
        ("▪ ", true),
    ] {
        if let Some(rest) = line.strip_prefix(bullet) {
            return Some(("•".to_owned(), rest.trim_start(), nested));
        }
    }
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    let letter = usize::from(digits == 0 && line.starts_with(|c: char| c.is_ascii_lowercase()));
    let (label, rest) = line.split_at_checked(digits.max(letter))?;
    let rest = rest
        .strip_prefix(". ")
        .or_else(|| rest.strip_prefix(") "))?;
    (!label.is_empty()).then(|| (format!("{label}."), rest.trim_start(), letter > 0))
}

fn spans(line: &str) -> Vec<Span> {
    let mut out = Vec::new();
    inline(line, Style::default(), &mut out);
    out
}

fn inline(text: &str, style: Style, out: &mut Vec<Span>) {
    let mut rest = text;
    let mut pending = String::new();
    let mut previous = None;
    while let Some(current) = rest.chars().next() {
        let after = rest.get(current.len_utf8()..).unwrap_or_default();
        let consumed = match current {
            '`' => after
                .find('`')
                .filter(|&end| end > 0)
                .and_then(|end| enclosed(after, end))
                .map(|(inside, tail)| (Span::Code(unescape(inside)), tail)),
            '<' => after
                .find('>')
                .and_then(|end| enclosed(after, end))
                .and_then(|(inside, tail)| reference(inside).map(|span| (span, tail))),
            '*' | '_' | '~' if previous.is_none_or(|before: char| !before.is_alphanumeric()) => {
                if let Some((inside, tail)) =
                    closing(after, current).and_then(|end| enclosed(after, end))
                {
                    flush(&mut pending, style, out);
                    inline(inside, styled(style, current), out);
                    rest = tail;
                    previous = Some(current);
                    continue;
                }
                None
            }
            _ => None,
        };
        if let Some((span, tail)) = consumed {
            flush(&mut pending, style, out);
            out.push(span);
            rest = tail;
            previous = Some(current);
            continue;
        }
        pending.push(current);
        previous = Some(current);
        rest = after;
    }
    flush(&mut pending, style, out);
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

fn flush(pending: &mut String, style: Style, out: &mut Vec<Span>) {
    if pending.is_empty() {
        return;
    }
    out.push(Span::Text {
        text: unescape(pending),
        style,
    });
    pending.clear();
}

fn unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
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
    #[case::numbered("2. Scope", "2.", false)]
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
    fn an_unclosed_fence_stays_text() {
        assert_eq!(parse("a ```b"), [Block::Line(vec![text("a ```b")])]);
    }
}
