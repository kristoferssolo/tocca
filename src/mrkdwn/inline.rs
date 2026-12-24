use crate::mrkdwn::{Span, Style, unescape};

pub(super) fn spans(line: &str) -> Vec<Span> {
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
    let mut no_bold = false;
    let mut no_italic = false;
    let mut no_strike = false;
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
                let exhausted = match current {
                    '*' => &mut no_bold,
                    '_' => &mut no_italic,
                    _ => &mut no_strike,
                };
                if !*exhausted {
                    if let Some(end) = closing(after, current) {
                        if let Some((inside, _)) = enclosed(after, end) {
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
                    } else if after.chars().next().is_some_and(|c| !c.is_whitespace()) {
                        *exhausted = true;
                    }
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
    let (target, raw_label) = match inner.split_once('|') {
        Some((target, label)) => (target, Some(label)),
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
        let label = raw_label.map_or_else(
            || url.trim_start_matches("mailto:").to_owned(),
            unescape,
        );
        return Some(Span::Link { label, url });
    }
    if let Some(id) = target.strip_prefix("attachment:")
        && !id.is_empty()
        && id.bytes().all(|byte| byte.is_ascii_digit())
    {
        return Some(Span::Attachment {
            id: id.to_owned(),
            label: raw_label.map_or_else(|| "attachment".to_owned(), unescape),
        });
    }
    if let Some(channel) = target.strip_prefix('#') {
        let name = raw_label.map(unescape);
        return Some(text(format!("#{}", name.as_deref().unwrap_or(channel))));
    }
    if let Some(user) = target.strip_prefix('@') {
        let name = raw_label.map(unescape);
        return Some(text(format!("@{}", name.as_deref().unwrap_or(user))));
    }
    let special = target.strip_prefix('!')?;
    if let Some(label) = raw_label {
        return Some(text(unescape(label)));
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
