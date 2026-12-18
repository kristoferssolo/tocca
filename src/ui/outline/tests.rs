use crate::{
    domain::{
        Checks, Context, PrRole, StatusCategory, Thread, ThreadId, ThreadState, TicketKey, Waiting,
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
