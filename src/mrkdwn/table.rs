use crate::mrkdwn::{Block, inline::spans};

/// A line that starts and ends with `|`, like a Markdown table row
pub(super) fn is_table_row(line: &str) -> bool {
    let line = line.trim();
    line.len() > 1 && line.starts_with('|') && line.ends_with('|')
}

/// The pipe `rows` as a table, with the first as its head when a rule of
/// dashes, such as `| --- | :-: |`, follows it.
pub(super) fn table(rows: &[&str]) -> Block {
    let parse_cells = |cells: &[String]| cells.iter().map(|cell| spans(cell)).collect();
    let parse_row = |row: &&str| parse_cells(&table_cells(row));
    let second = rows.get(1).map(|row| table_cells(row));
    if second.as_deref().is_some_and(is_rule) {
        Block::Table {
            head: rows.first().map(parse_row),
            rows: rows
                .get(2..)
                .unwrap_or_default()
                .iter()
                .map(parse_row)
                .collect(),
        }
    } else {
        let mut parsed = Vec::with_capacity(rows.len());
        if let Some(first) = rows.first() {
            parsed.push(parse_row(first));
        }
        if let Some(second) = second {
            parsed.push(parse_cells(&second));
        }
        for row in rows.get(2..).unwrap_or_default() {
            parsed.push(parse_row(row));
        }
        Block::Table {
            head: None,
            rows: parsed,
        }
    }
}

/// Whether the trimmed `cells` of a row are a rule of dashes, such as
/// `| --- | :-: |`, which marks the row above as a table's head.
pub fn is_rule<S: AsRef<str>>(cells: &[S]) -> bool {
    cells.iter().all(|cell| {
        let dashes = cell.as_ref().trim_start_matches(':').trim_end_matches(':');
        !dashes.is_empty() && dashes.bytes().all(|byte| byte == b'-')
    })
}

/// The trimmed cells of a pipe `row`. A `|` inside a `<...>` reference, or
/// escaped as `\|` outside one, belongs to its cell. A reference stays as
/// written, as [`table_row`] leaves it.
pub(super) fn table_cells(row: &str) -> Vec<String> {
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

/// `cells`, each one line of mrkdwn, as a pipe row that [`crate::mrkdwn::parse`] reads back
/// as a table row. A `|` outside a `<...>` reference is escaped as `\|`.
#[cfg(any(feature = "jira", feature = "github"))]
pub fn table_row<S: AsRef<str>>(cells: &[S]) -> String {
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
pub fn table_rule(columns: usize) -> String {
    let mut rule = String::with_capacity(columns.saturating_mul(6).saturating_add(1));
    rule.push('|');
    for _ in 0..columns {
        rule.push_str(" --- |");
    }
    rule
}
