//! GitHub-flavored Markdown, the format of pull request descriptions,
//! converted to Slack mrkdwn so an expanded item renders it like messages.
//!
//! Paragraphs, headings, lists, task lists, quotes, code, tables, links, and
//! the text styles carry over, and images become links. HTML, such as the
//! comments in pull request templates, is dropped. GitHub shows single line
//! breaks in descriptions, so they stay line breaks. Text is escaped, so `&`,
//! `<`, and `>` read as written.

use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};

/// The description `markdown` as mrkdwn, with an empty line between blocks.
#[must_use]
pub fn to_mrkdwn(markdown: &str) -> String {
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut writer = Writer::default();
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
            Event::SoftBreak | Event::HardBreak => self.flush(),
            Event::InlineHtml(html) if html.trim_start().starts_with("<br") => self.flush(),
            Event::TaskListMarker(done) => self.line.push_str(if done { "☑ " } else { "☐ " }),
            _ => {}
        }
    }

    fn start(&mut self, tag: Tag<'_>) {
        match tag {
            Tag::Paragraph | Tag::Heading { .. } | Tag::Table(_) => self.flush(),
            Tag::BlockQuote(_) => {
                self.flush();
                self.quotes = self.quotes.saturating_add(1);
            }
            Tag::CodeBlock(_) => {
                self.flush();
                self.code = Some(String::new());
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
            Tag::TableCell if !self.line.is_empty() => self.line.push_str(" | "),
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
            TagEnd::Item | TagEnd::TableHead | TagEnd::TableRow => self.flush(),
            TagEnd::Table => self.lines.push(String::new()),
            TagEnd::Emphasis => self.line.push('_'),
            TagEnd::Strong => self.line.push('*'),
            TagEnd::Strikethrough => self.line.push('~'),
            TagEnd::Link => self.close_link("link"),
            TagEnd::Image => self.close_link("image"),
            _ => {}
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
    #[case::table("| Case | Result |\n|---|---|\n| LV | ok |", "Case | Result\nLV | ok")]
    #[case::quote_and_break("> Careful<br>here", "&gt; Careful\n&gt; here")]
    #[case::empty("", "")]
    fn markdown_becomes_mrkdwn(#[case] markdown: &str, #[case] expected: &str) {
        assert_eq!(to_mrkdwn(markdown), expected);
    }

    #[test]
    fn nested_items_parse_as_nested_list_items() {
        let blocks = mrkdwn::parse(&to_mrkdwn("1. Contacts\n   - phone\n2. Consent"));
        let items: Vec<(String, bool)> = blocks
            .into_iter()
            .filter_map(|block| match block {
                Block::Item { marker, nested, .. } => Some((marker, nested)),
                _ => None,
            })
            .collect();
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
