//! GitHub-flavored Markdown, the format of pull request descriptions,
//! converted to Slack mrkdwn so an expanded item renders it like messages.
//!
//! Paragraphs, headings, lists, task lists, quotes, code, tables, links, and
//! the text styles carry over, and images become links. HTML, such as the
//! comments in pull request templates, is dropped. GitHub shows single line
//! breaks in descriptions, so they stay line breaks, except inside a table
//! cell, which stays on one line. Tables become the pipe rows
//! [`crate::mrkdwn`] reads as tables. Text is escaped, so `&`, `<`, and `>`
//! read as written. In a review comment, a `suggestion` code block becomes
//! the suggested change [`crate::mrkdwn`] reads.

use crate::mrkdwn::{SUGGESTION, push_escaped, table_row, table_rule};
use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};

/// The description `markdown` as mrkdwn, with an empty line between blocks.
#[must_use]
pub fn to_mrkdwn(markdown: &str) -> String {
    write(markdown, Writer::default())
}

/// The review comment `markdown` as mrkdwn, its suggestions replacing
/// `commented`, the lines the comment is on.
#[must_use]
pub fn comment_to_mrkdwn(markdown: &str, commented: Vec<String>) -> String {
    write(
        markdown,
        Writer {
            commented: Some(commented),
            ..Writer::default()
        },
    )
}

fn write(markdown: &str, mut writer: Writer) -> String {
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    for event in Parser::new_ext(markdown, options) {
        writer.event(event);
    }
    writer.finish()
}

#[derive(Default)]
struct Writer {
    lines: Vec<String>,
    /// The line being written, without its quote or list prefix
    line: String,
    /// Open lists, innermost last, with the next number of an ordered one
    lists: Vec<Option<u64>>,
    /// The marker of the list item whose first line is being written
    marker: Option<String>,
    quotes: usize,
    /// Where each open link or image label starts in `line`, and its address
    links: Vec<(usize, String)>,
    /// The text of the code block being read
    code: Option<String>,
    /// Whether that code block is a suggestion
    suggesting: bool,
    /// The lines a review comment is on, which its suggestions replace, or
    /// `None` outside review comments, where suggestions stay code
    commented: Option<Vec<String>>,
    /// The rows read so far of the table being read, its head first
    rows: Option<Vec<Vec<String>>>,
    /// The cells read so far of the table row being read
    cells: Option<Vec<String>>,
}

impl Writer {
    fn event(&mut self, event: Event<'_>) {
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(text) => match self.code.as_mut() {
                Some(code) => code.push_str(&text),
                None => push_escaped(&mut self.line, &text),
            },
            Event::Code(code) => {
                self.line.push('`');
                push_escaped(&mut self.line, &code);
                self.line.push('`');
            }
            Event::SoftBreak | Event::HardBreak => self.line_break(),
            Event::InlineHtml(html) if html.trim_start().starts_with("<br") => self.line_break(),
            Event::TaskListMarker(done) => self.line.push_str(if done { "☑ " } else { "☐ " }),
            _ => {}
        }
    }

    fn start(&mut self, tag: Tag<'_>) {
        match tag {
            Tag::Paragraph | Tag::Heading { .. } => self.flush(),
            Tag::Table(_) => {
                self.flush();
                self.rows = Some(Vec::new());
            }
            Tag::BlockQuote(_) => {
                self.flush();
                self.quotes = self.quotes.saturating_add(1);
            }
            Tag::CodeBlock(kind) => {
                self.flush();
                // A block opening a list item is written without its marker,
                // which would otherwise land on the next paragraph.
                self.marker = None;
                self.code = Some(String::new());
                self.suggesting = self.commented.is_some()
                    && matches!(&kind, CodeBlockKind::Fenced(info)
                        if info.split_whitespace().next() == Some("suggestion"));
            }
            Tag::List(start) => {
                self.flush();
                self.lists.push(start);
            }
            Tag::Item => {
                self.flush();
                let marker = match self.lists.last_mut() {
                    Some(Some(number)) => {
                        let marker = format!("{number}.");
                        *number = number.saturating_add(1);
                        marker
                    }
                    _ => "•".to_owned(),
                };
                self.marker = Some(marker);
            }
            Tag::TableHead | Tag::TableRow => self.cells = Some(Vec::new()),
            Tag::Emphasis => self.line.push('_'),
            Tag::Strong => self.line.push('*'),
            Tag::Strikethrough => self.line.push('~'),
            Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. } => {
                self.links.push((self.line.len(), dest_url.into_string()));
            }
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Heading(_) => {
                let trimmed = self.line.trim();
                if trimmed.is_empty() {
                    self.line.clear();
                } else {
                    let mut heading = String::with_capacity(trimmed.len().saturating_add(2));
                    heading.push('*');
                    heading.push_str(trimmed);
                    heading.push('*');
                    self.line = heading;
                }
                self.flush();
                self.lines.push(String::new());
            }
            TagEnd::Paragraph => {
                self.flush();
                if self.lists.is_empty() {
                    self.lines.push(String::new());
                }
            }
            TagEnd::BlockQuote(_) => {
                self.flush();
                self.quotes = self.quotes.saturating_sub(1);
                self.lines.push(String::new());
            }
            TagEnd::CodeBlock if std::mem::take(&mut self.suggesting) => {
                let code = self.code.take().unwrap_or_default();
                self.end_suggestion(&code);
            }
            TagEnd::CodeBlock => {
                let code = self.code.take().unwrap_or_default();
                self.lines.push("```".to_owned());
                self.lines
                    .extend(code.trim_end_matches('\n').split('\n').map(|line| {
                        let mut escaped = String::with_capacity(line.len());
                        push_escaped(&mut escaped, line);
                        escaped
                    }));
                self.lines.push("```".to_owned());
                self.lines.push(String::new());
            }
            TagEnd::List(_) => {
                self.flush();
                self.lists.pop();
                if self.lists.is_empty() {
                    self.lines.push(String::new());
                }
            }
            TagEnd::Item => self.flush(),
            TagEnd::TableCell => {
                let cell = std::mem::take(&mut self.line);
                if let Some(cells) = self.cells.as_mut() {
                    cells.push(cell);
                }
            }
            TagEnd::TableHead | TagEnd::TableRow => {
                let cells = self.cells.take().unwrap_or_default();
                if let Some(rows) = self.rows.as_mut() {
                    rows.push(cells);
                }
            }
            TagEnd::Table => self.end_table(),
            TagEnd::Emphasis => self.line.push('_'),
            TagEnd::Strong => self.line.push('*'),
            TagEnd::Strikethrough => self.line.push('~'),
            TagEnd::Link => self.close_link("link"),
            TagEnd::Image => self.close_link("image"),
            _ => {}
        }
    }

    /// Writes the suggestion `code` as a fence of the commented lines it
    /// replaces, each after `-`, and its own lines, each after `+`. An empty
    /// suggestion deletes the lines.
    fn end_suggestion(&mut self, code: &str) {
        let added = (!code.is_empty())
            .then(|| code.strip_suffix('\n').unwrap_or(code).split('\n'))
            .into_iter()
            .flatten();
        let removed = self.commented.iter().flatten().map(String::as_str);
        self.lines.push("```".to_owned());
        self.lines.push(SUGGESTION.to_owned());
        for (marker, line) in removed
            .map(|line| ('-', line))
            .chain(added.map(|line| ('+', line)))
        {
            let mut out = String::with_capacity(line.len().saturating_add(1));
            out.push(marker);
            push_escaped(&mut out, line);
            self.lines.push(out.replace('`', "&#96;"));
        }
        self.lines.push("```".to_owned());
        self.lines.push(String::new());
    }

    /// Writes the table whose rows were just read as pipe rows, with a rule
    /// under the head. The parser reads quoted lines as quotes, list lines as
    /// items, and code fences before rows, so in a quote or list, or with a
    /// fence in a cell, each row's cells stay on a line of their own.
    fn end_table(&mut self) {
        let rows = self.rows.take().unwrap_or_default();
        let flat = self.quotes > 0
            || !self.lists.is_empty()
            || rows.iter().flatten().any(|cell| cell.contains("```"));
        for (index, cells) in rows.iter().enumerate() {
            if flat {
                self.line = cells
                    .iter()
                    .map(|cell| cell.trim())
                    .collect::<Vec<_>>()
                    .join(" | ");
                self.flush();
                continue;
            }
            self.line = table_row(cells);
            self.flush();
            if index == 0 {
                self.line = table_rule(cells.len());
                self.flush();
            }
        }
        self.lines.push(String::new());
    }

    /// Ends the line, or inside a table cell, which must stay on one line,
    /// leaves a space.
    fn line_break(&mut self) {
        if self.cells.is_some() {
            self.line.push(' ');
        } else {
            self.flush();
        }
    }

    /// Turns the label written since the link opened into `<url|label>`, or
    /// `<url|fallback>` when it has none.
    fn close_link(&mut self, fallback: &str) {
        let Some((start, url)) = self.links.pop() else {
            return;
        };
        // A line break inside the label has already written its start.
        let start = if self.line.is_char_boundary(start) {
            start
        } else {
            self.line.len()
        };
        let label = self.line.split_off(start);
        let label = if label.trim().is_empty() {
            fallback
        } else {
            label.trim()
        };
        self.line.push('<');
        push_escaped(&mut self.line, &url);
        self.line.push('|');
        self.line.push_str(label);
        self.line.push('>');
    }

    /// Ends the current line, with the quote marker and list marker or
    /// indent in front. Slack's parser reads indented items as nested, so
    /// each list level adds four spaces.
    fn flush(&mut self) {
        let trimmed = self.line.trim();
        if trimmed.is_empty() {
            self.line.clear();
            return;
        }
        let indent_levels = self.lists.len().saturating_sub(1);
        let marker = self.marker.take();
        let mut out = String::with_capacity(
            trimmed
                .len()
                .saturating_add(indent_levels.saturating_mul(4))
                .saturating_add(12),
        );
        if self.quotes > 0 {
            out.push_str("&gt; ");
        }
        for _ in 0..indent_levels {
            out.push_str("    ");
        }
        if let Some(marker) = marker {
            out.push_str(&marker);
            out.push(' ');
        } else if !self.lists.is_empty() {
            out.push_str("    ");
        }
        out.push_str(trimmed);
        self.lines.push(out);
        self.line.clear();
    }

    /// The lines with single empty lines between blocks and none at the ends.
    fn finish(mut self) -> String {
        self.flush();
        let mut kept: Vec<String> = Vec::with_capacity(self.lines.len());
        for line in self.lines {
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mrkdwn::{self, Block};
    use rstest::rstest;

    #[rstest]
    #[case::template_comments_dropped(
        "<!-- Describe the change -->\nKeeps contacts on edits",
        "Keeps contacts on edits"
    )]
    #[case::heading_then_paragraph(
        "## Summary\nKeeps contacts.\nOnly on single edits.",
        "*Summary*\n\nKeeps contacts.\nOnly on single edits."
    )]
    #[case::inline_styles(
        "Use **bold**, _it_, ~~old~~, `a<b` and [docs](https://x.test/a?b=1&c=2)",
        "Use *bold*, _it_, ~old~, `a&lt;b` and <https://x.test/a?b=1&amp;c=2|docs>"
    )]
    #[case::tasks_and_nested_numbers(
        "- [x] done\n- [ ] todo\n  1. first\n  2. second",
        "• ☑ done\n• ☐ todo\n    1. first\n    2. second"
    )]
    #[case::code_block(
        "Run:\n\n```rust\nlet a = 1 < 2;\n```\nDone",
        "Run:\n\n```\nlet a = 1 &lt; 2;\n```\n\nDone"
    )]
    #[case::image_and_bare_link(
        "![shot](https://x.test/a.png) and [](https://x.test)",
        "<https://x.test/a.png|shot> and <https://x.test|link>"
    )]
    #[case::table(
        "Before\n\n| Case | Result |\n|---|--:|\n| LV | a<br>b |\n| `x\\|y` | [c](https://x.test) |\n\nAfter",
        "Before\n\n| Case | Result |\n| --- | --- |\n| LV | a b |\n| `x\\|y` | <https://x.test|c> |\n\nAfter"
    )]
    #[case::quoted_table(
        "> | Case | Result |\n> |---|---|\n> | LV | ok |",
        "&gt; Case | Result\n&gt; LV | ok"
    )]
    #[case::table_opening_an_item(
        "- | Case | Result |\n  | --- | --- |\n  | LV | ok |",
        "• Case | Result\n    LV | ok"
    )]
    #[case::fence_in_a_cell(
        "| Marker |\n| --- |\n| \\`\\`\\` |\n| \\`\\`\\` |",
        "Marker\n```\n```"
    )]
    #[case::quote_and_break("> Careful<br>here", "&gt; Careful\n&gt; here")]
    #[case::empty("", "")]
    fn markdown_becomes_mrkdwn(#[case] markdown: &str, #[case] expected: &str) {
        assert_eq!(to_mrkdwn(markdown), expected);
    }

    #[rstest]
    #[case::replacement(
        "Try this:\n\n```suggestion\ndata = {\"a\": 1 < 2}\n```\nOr not.",
        &["data = {}"],
        "Try this:\n\n```\n<suggestion>\n-data = {}\n+data = {\"a\": 1 &lt; 2}\n```\n\nOr not."
    )]
    #[case::several_lines(
        "```suggestion\nif a:\n    b()\n```",
        &["if a:", "    c()"],
        "```\n<suggestion>\n-if a:\n-    c()\n+if a:\n+    b()\n```"
    )]
    #[case::deletion("```suggestion\n```", &["gone()"], "```\n<suggestion>\n-gone()\n```")]
    #[case::other_code_stays_code("```py\nx\n```", &["y"], "```\nx\n```")]
    #[case::opening_an_item(
        "- ```suggestion\n  b\n  ```\n\nThanks",
        &["a"],
        "```\n<suggestion>\n-a\n+b\n```\n\nThanks"
    )]
    fn comment_suggestions_become_suggested_changes(
        #[case] markdown: &str,
        #[case] commented: &[&str],
        #[case] expected: &str,
    ) {
        let commented = commented.iter().map(|line| (*line).to_owned()).collect();
        assert_eq!(comment_to_mrkdwn(markdown, commented), expected);
    }

    #[test]
    fn description_suggestions_stay_code() {
        assert_eq!(to_mrkdwn("```suggestion\nx\n```"), "```\nx\n```");
    }

    #[test]
    fn code_opening_an_item_keeps_its_marker_off_the_next_paragraph() {
        assert_eq!(
            to_mrkdwn("- ```\n  x\n  ```\n\nThanks"),
            "```\nx\n```\n\nThanks"
        );
    }

    #[test]
    fn backticks_in_suggestions_survive_the_fence() {
        let blocks = mrkdwn::parse(&comment_to_mrkdwn(
            "```suggestion\nconst fence = \"\";\n```\nThanks",
            vec!["const fence = \"```\";".to_owned()],
        ));
        assert_eq!(
            blocks,
            [
                Block::Suggestion {
                    removed: vec!["const fence = \"```\";".to_owned()],
                    added: vec!["const fence = \"\";".to_owned()],
                },
                Block::Line(vec![mrkdwn::Span::Text {
                    text: "Thanks".to_owned(),
                    style: mrkdwn::Style::default(),
                }]),
            ]
        );
    }

    #[test]
    fn comment_suggestions_parse_as_suggested_changes() {
        let blocks = mrkdwn::parse(&comment_to_mrkdwn(
            "```suggestion\na && b\n```",
            vec!["a & b".to_owned()],
        ));
        assert_eq!(
            blocks,
            [Block::Suggestion {
                removed: vec!["a & b".to_owned()],
                added: vec!["a && b".to_owned()],
            }]
        );
    }

    #[test]
    fn tables_parse_as_tables() {
        let blocks = mrkdwn::parse(&to_mrkdwn(
            "| Page | Queries |\n|---|---|\n| System product | 88 |",
        ));
        let [Block::Table { head, rows }] = blocks.as_slice() else {
            panic!("expected one table in {blocks:?}");
        };
        assert_eq!((head.as_ref().map(Vec::len), rows.len()), (Some(2), 1));
    }

    #[test]
    fn nested_items_parse_as_nested_list_items() {
        let blocks = mrkdwn::parse(&to_mrkdwn("1. Contacts\n   - phone\n2. Consent"));
        let items = blocks
            .into_iter()
            .filter_map(|block| match block {
                Block::Item { marker, nested, .. } => Some((marker, nested)),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            items,
            [
                ("1.".to_owned(), false),
                ("◦".to_owned(), true),
                ("2.".to_owned(), false)
            ]
        );
    }
}
