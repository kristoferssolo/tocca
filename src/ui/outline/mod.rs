//! The user's work as one outline, or as what needs them while Needs
//! attention is on show. Items expand in place, several at a time, with a side
//! tab per context that the user can reorder. Todo sits behind a switch in My
//! work's header; Waiting, Snoozed, and Settled open in place from a
//! bar pinned to the bottom of the window.

mod actions;
mod header;
mod item;
mod read;
mod shelves;
mod tabs;

pub use crate::ui::outline::{
    actions::{PinButton, StartButton, StartFailure, is_marked},
    header::SEARCH_ID,
    item::row_id,
    read::use_read_after_dwell,
    shelves::Shelves,
    tabs::tab_id,
};
use crate::ui::{
    AppState, Standup,
    attention::{requests, split::AttentionSplit},
    detail::{Composer, review_source},
    outline::{
        header::{Header, Notices, SearchBar},
        item::WorkItem,
        read::ReadMenu,
    },
    snooze::CustomSnoozeSlot,
    standup::StandupPanel,
    use_replay,
    view::{self, Section},
};
use dioxus::prelude::*;
use std::{iter, sync::Arc};

#[component]
pub fn Outline() -> Element {
    let state = use_context::<AppState>();
    let (todo_count, todo_unread, any_unread) = use_memo(move || {
        let groups = state.groups.read();
        (
            groups.todo.len(),
            groups.section_unread(Section::Todo),
            !groups.unread.is_empty(),
        )
    })();
    let section = (state.section)();
    let query = state.active_query.read();
    let unread_only = (state.unread_only)();
    let shown = state.outline_threads.read();
    let attends = state.attends();
    let reviews = state.reviewing();
    let source = match shown.as_slice() {
        [thread] if reviews => view::single_review(thread).map(review_source),
        _ => None,
    };
    let source_in_header = source.is_some();
    let (title, list_id) = match &*query {
        Some(_) => ("Results", "results"),
        None => (section.title(), section.title()),
    };
    // An unread list keeps items read while open; its count is what is
    // still unread.
    let count = if attends {
        requests::immediate(&state.attention.shown.read())
    } else if unread_only || (query.is_none() && section == Section::Unread) {
        view::unread_count(&shown)
    } else {
        shown.len()
    };
    let pop = use_replay(count).class("pop-a", "pop-b");
    let empty = match (&*query, section) {
        (Some(_), _) if unread_only => "No unread matching work",
        (Some(_), _) => "No matching work",
        (None, _) if unread_only => "Nothing unread.",
        (None, Section::Inbox) => "Nothing needs you.",
        (None, _) => "Nothing here.",
    };
    rsx! {
        div {
            class: "work-outline mx-auto w-full px-5 pt-1",
            class: if attends { "attention-view" },
            class: if reviews { "reviews-view" } else { "max-w-[1100px]" },
            Header {
                source,
                title,
                count,
                pop,
                searching: query.is_some(),
                todo_count,
                todo_unread,
                any_unread,
            }
            SearchBar {}
            Notices {}
            StandupSlot {}
            ComposerSlot {}
            if attends {
                AttentionSplit {}
            } else {
                // A one-item keyed list, so switching sections mounts a new list
                // that the row motion treats as fresh instead of animating every
                // row out and in.
                for id in iter::once(list_id) {
                    ul {
                        key: "{id}",
                        class: "relative",
                        "data-motion-list": "{id}",
                        for thread in shown.iter() {
                            WorkItem {
                                key: "{thread.id}",
                                thread: Arc::clone(thread),
                                reviews,
                                source_in_header,
                            }
                        }
                    }
                }
                if shown.is_empty() {
                    p { class: "px-1 py-6 text-muted", "{empty}" }
                }
            }
            UndoToast {}
            ReadMenu {}
            CustomSnoozeSlot {}
        }
    }
}

#[component]
fn StandupSlot() -> Element {
    let state = use_context::<AppState>();
    let standup = state.standup.shown.read();
    if *standup == Standup::Closed {
        return rsx! {};
    }
    rsx! {
        StandupPanel { standup: standup.clone() }
    }
}

#[component]
fn ComposerSlot() -> Element {
    let state = use_context::<AppState>();
    if !(state.composing)() {
        return rsx! {};
    }
    rsx! {
        div { class: "mb-3 flex px-1",
            Composer { target: None }
        }
    }
}

/// Offers Undo for a few seconds after work is put away, above the shelf
/// bar, and says what brings it back.
#[component]
fn UndoToast() -> Element {
    let state = use_context::<AppState>();
    let toast = state.toast.read();
    rsx! {
        div {
            class: "toast fixed right-4 bottom-14 z-10 max-[550px]:bottom-20 flex w-[min(360px,calc(100%-32px))] items-center gap-2 rounded-[10px] border border-control-hover bg-control px-2.5 py-2 shadow-[0_14px_32px_-18px_rgba(0,0,0,0.75)]",
            role: "status",
            "data-visible": toast.visible.then_some(""),
            span { class: "flex min-w-0 flex-1 flex-col",
                span { class: "truncate", "{toast.text}" }
                if let Some(returns) = toast.returns {
                    span { class: "truncate text-xs text-muted", "{returns}" }
                }
            }
            button {
                r#type: "button",
                class: "btn-text font-medium text-link hover:text-link",
                onclick: move |_| state.undo(),
                "Undo"
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        domain::{
            Checks, Context, PrRole, StatusCategory, Thread, ThreadId, ThreadState, TicketKey,
            Waiting,
        },
        fixtures::builders,
        ui::{
            AppState,
            shortcuts::{
                keymap::Command,
                run::{Focused, Place},
            },
            tests::Screen,
            view::Section,
        },
    };
    use claims::assert_some;
    use dioxus::prelude::*;
    use jiff::Timestamp;

    fn review() -> Thread {
        let title = "ORB-2184: Let support update a signed agreement";
        let at = Timestamp::now();
        let mut pr = builders::pull_request(("agreements", 525), title, builders::elza(), at);
        pr.role = PrRole::Reviewer { requested: false };
        pr.ticket = TicketKey::parse("ORB-2184");
        pr.description = "*Summary*\n\nSupport staff can now save changes to a signed agreement.\n\n*Notes*\nExisting approvals stay valid.".to_owned();
        pr.unanswered = vec![builders::message(
            &builders::dace(),
            "Can you check the validation?",
            at,
        )];
        builders::thread(
            ThreadId::for_pull_request(&pr.repo, pr.number),
            title,
            None,
            vec![builders::theirs(Context::PullRequest(pr))],
            ThreadState::Waiting,
        )
    }

    fn outline(html: &str) -> &str {
        let (_, main) = assert_some!(html.split_once("<main"));
        assert_some!(main.split_once("</main>")).0
    }

    #[test]
    fn snooze_from_an_expanded_review_row_opens_the_visible_menu() {
        let mut thread = review();
        thread.state = ThreadState::Todo;
        let id = thread.id.clone();
        let on_row = Focused {
            item: Some(id.clone()),
            place: Place::Row,
            ..Focused::default()
        };
        let mut screen = Screen::start(vec![thread]);
        let html = screen.after(|state| {
            state.show(Section::Reviews);
            state.run(Command::ToggleItem, &on_row);
        });
        let (_, footer) = assert_some!(outline(&html).split_once("review-footer"));
        assert!(!footer.contains("Waiting"));
        let html = screen.after(|state| state.run(Command::Snooze, &on_row));
        assert!(outline(&html).contains(&format!(r#"id="snooze-detail-{id}-0""#)));
        screen.after(AppState::close_snooze_menu);
        let html = screen.after(|state| state.run(Command::MyWork, &on_row));
        assert!(outline(&html).contains("My work"));
    }

    #[test]
    fn review_keeps_the_reminder_visible_when_opened() {
        let mut thread = review();
        let id = thread.id.clone();
        thread.waiting = Some(Waiting {
            at: thread.updated_at,
            remind_at: Some(thread.updated_at),
        });
        let mut screen = Screen::start(vec![thread]);
        let html = screen.after(|state| {
            state.show(Section::Reviews);
            state.open(id);
        });
        assert!(outline(&html).contains("Remind "));
        assert!(outline(&html).contains("Resume"));
    }

    #[test]
    fn reviews_prefers_the_pr_until_the_user_selects_a_linked_tab() {
        let mut thread = review();
        let ticket = builders::ticket(
            &assert_some!(TicketKey::parse("ORB-2184")),
            "Agreement changes",
            ("In progress", StatusCategory::InProgress),
            thread.updated_at,
        );
        let key = ticket.key();
        let id = thread.id.clone();
        thread.contexts.insert(0, builders::mine(ticket));
        let mut screen = Screen::start(vec![thread]);
        let html = screen.after(|state| {
            state.show(Section::Reviews);
            state.open(id.clone());
        });
        assert!(outline(&html).contains("Can you check the validation?"));
        let html = screen.after(|state| state.choose_tab(id, key));
        assert!(outline(&html).contains("Agreement changes"));
        assert!(!outline(&html).contains("Can you check the validation?"));
    }

    #[test]
    fn review_keeps_the_request_visible_while_the_description_is_folded() {
        let mut thread = review();
        let id = thread.id.clone();
        let key = thread.contexts[0].context.key();
        let mut screen = Screen::start(vec![thread.clone()]);
        let html = screen.after(|state| {
            state.show(Section::Reviews);
            state.open(id);
        });
        let main = outline(&html);
        assert_eq!(main.matches("Let support update").count(), 1);
        assert_eq!(main.matches("ORB-2184").count(), 1);
        assert!(main.contains("agreements #525"));
        assert!(main.contains("Checks passed"));
        assert!(main.contains("Review pending"));
        assert!(main.contains("Support staff can now"));
        assert!(main.contains("Show full description"));
        assert!(!main.contains("Existing approvals"));
        assert!(main.contains("Can you check the validation?"));

        let html = screen.after(|mut state| {
            state.unfolded.write().insert(key);
        });
        assert!(outline(&html).contains("Existing approvals"));
        let Context::PullRequest(pr) = &mut thread.contexts[0].context else {
            panic!("expected a review");
        };
        pr.role = PrRole::Reviewer { requested: true };
        pr.checks = Checks::Failing;
        let html = screen.sync(vec![thread]);
        assert!(outline(&html).contains("Checks failing"));
        assert!(outline(&html).contains("Review requested"));
    }

    #[test]
    fn review_folds_a_long_code_example_away_from_the_comments() {
        let mut thread = review();
        let Context::PullRequest(pr) = &mut thread.contexts[0].context else {
            panic!("expected a review");
        };
        pr.description = format!(
            "Retries the save.\n\n```\n{}```\n\nExisting approvals stay valid.",
            "example_call();\n".repeat(100)
        );
        let id = thread.id.clone();
        let key = thread.contexts[0].context.key();
        let mut screen = Screen::start(vec![thread]);
        let html = screen.after(|state| {
            state.show(Section::Reviews);
            state.open(id);
        });
        let main = outline(&html);
        assert!(main.contains("Retries the save."));
        assert!(!main.contains("example_call"));
        assert!(main.contains("Show full description"));
        assert!(main.contains("Can you check the validation?"));

        let html = screen.after(|mut state| {
            state.unfolded.write().insert(key);
        });
        let main = outline(&html);
        assert_eq!(main.matches("example_call").count(), 100);
        assert!(main.contains("Existing approvals stay valid."));
        assert!(main.contains("Show less"));
    }
}
