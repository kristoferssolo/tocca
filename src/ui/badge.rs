//! The mark in front of a thread's project: repository initials, or an
//! icon for Slack threads and notes.

use dioxus::prelude::*;

use crate::{
    domain::{Context, Thread},
    ui::icons::{Glyph, Icon},
};

/// The mark in front of a thread's project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Badge {
    /// Two letters from a repository name, tinted by the name.
    Repo {
        letters: String,
        tint: Tint,
    },
    Slack,
    Note,
}

/// Background and text colour pairs for repository badges. Each repository
/// keeps its tint across launches because it is derived from the name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tint {
    Rose,
    Green,
    Blue,
    Violet,
    Teal,
}

impl Tint {
    const ALL: [Self; 5] = [
        Self::Rose,
        Self::Green,
        Self::Blue,
        Self::Violet,
        Self::Teal,
    ];

    fn for_name(name: &str) -> Self {
        let hash = name.bytes().fold(0_usize, |hash, byte| {
            hash.wrapping_mul(31).wrapping_add(usize::from(byte))
        });
        Self::ALL
            .get(hash.checked_rem(Self::ALL.len()).unwrap_or(0))
            .copied()
            .unwrap_or(Self::Rose)
    }

    /// Tailwind classes. Each is a complete literal so Tailwind finds it.
    #[must_use]
    pub const fn classes(self) -> &'static str {
        match self {
            Self::Rose => "bg-[#3a161c] text-[#f0607a]",
            Self::Green => "bg-[#12301f] text-[#4fd08a]",
            Self::Blue => "bg-[#132640] text-[#6aa8f5]",
            Self::Violet => "bg-[#291a3d] text-[#b08cf0]",
            Self::Teal => "bg-[#0f2d2f] text-[#4cc6cc]",
        }
    }
}

impl Badge {
    #[must_use]
    pub fn for_thread(thread: &Thread) -> Self {
        let has_code = thread
            .contexts
            .iter()
            .any(|context| matches!(context.context, Context::PullRequest(_)));
        let first = thread.contexts.first().map(|context| &context.context);
        match (first, thread.project.as_deref()) {
            (Some(Context::Slack(_)), _) if !has_code => Self::Slack,
            (_, Some(project)) => Self::Repo {
                letters: initials(project),
                tint: Tint::for_name(project),
            },
            (_, None) => Self::Note,
        }
    }
}

/// `ledger-api` becomes `LA` and `portal` becomes `PO`.
fn initials(project: &str) -> String {
    let words: Vec<&str> = project
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    let letters: String = match words.as_slice() {
        [] => String::new(),
        [word] => word.chars().take(2).collect(),
        [first, second, ..] => first
            .chars()
            .take(1)
            .chain(second.chars().take(1))
            .collect(),
    };
    letters.to_uppercase()
}

/// Renders a [`Badge`] at the size the sidebar and header share.
#[component]
pub fn BadgeMark(badge: Badge) -> Element {
    const BASE: &str = "inline-flex h-[18px] w-5 shrink-0 items-center justify-center rounded-[5px] font-mono text-[10px] font-bold";
    match badge {
        Badge::Repo { letters, tint } => rsx! {
            span { class: "{BASE} {tint.classes()}", "{letters}" }
        },
        Badge::Slack => rsx! {
            span { class: "{BASE} bg-control text-[#bdbdbd]",
                Icon { glyph: Glyph::Hash }
            }
        },
        Badge::Note => rsx! {
            span { class: "{BASE} bg-control text-[#bdbdbd]",
                Icon { glyph: Glyph::Pencil }
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use claims::{assert_ok, assert_some};
    use rstest::rstest;

    use super::*;
    use crate::fixtures;

    fn fixture(title: &str) -> Thread {
        let threads = assert_some!(fixtures::threads(assert_ok!(
            "2026-12-10T12:00:00Z".parse()
        )));
        assert_some!(threads.into_iter().find(|thread| thread.title == title))
    }

    #[rstest]
    #[case::hyphenated("ledger-api", "LA")]
    #[case::three_words("notify-service-v2", "NS")]
    #[case::one_word("portal", "PO")]
    #[case::short("x", "X")]
    #[case::symbols_only("--", "")]
    fn initials_take_the_first_two_words(#[case] project: &str, #[case] expected: &str) {
        assert_eq!(initials(project), expected);
    }

    #[rstest]
    #[case::repository("Payment holds API", "LA")]
    #[case::channel("Should the welcome email wait until KYC passes?", "#")]
    #[case::note("Dace, QA environment data", "note")]
    fn badges_follow_the_first_context(#[case] title: &str, #[case] expected: &str) {
        let badge = match Badge::for_thread(&fixture(title)) {
            Badge::Repo { letters, .. } => letters,
            Badge::Slack => "#".to_owned(),
            Badge::Note => "note".to_owned(),
        };
        assert_eq!(badge, expected);
    }
}
