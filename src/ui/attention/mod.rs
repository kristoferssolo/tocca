//! Needs attention: every request in one list beside the source it comes
//! from. [`requests`] finds them, [`selection`] keeps the selected one,
//! [`split`] lists them, [`reading`] shows the selected one, and [`keys`] runs
//! the keyboard's actions on it.

mod done_menu;
mod keys;
mod reading;
pub mod requests;
pub mod selection;
pub mod split;

#[cfg(test)]
mod tests {
    //! Helpers the tests beside each part share

    use crate::{
        domain::Thread,
        ui::{
            attention::requests::Request,
            shortcuts::{keymap::Command, run::Focused},
            tests::Screen,
        },
    };
    use claims::assert_some;
    use dioxus::prelude::*;
    use jiff::Timestamp;

    pub const HOLDS: &str = "Payment holds API";
    pub const ELZA: &str = "Reply to Elza · #proj-payments";
    pub const RIHARDS: &str = "Reply to Rihards · PR #214 · 2 comments";

    impl Screen {
        pub fn press(&mut self, command: Command, on: &Focused) -> String {
            self.after(|state| state.run(command, on))
        }

        pub fn selected(&self) -> Option<String> {
            self.state
                .attention
                .selected_request()
                .map(|request| request.summary())
        }

        pub fn select(&mut self, summary: &str) -> String {
            let id = self.request(summary);
            self.after(|state| state.read_request(&id))
        }

        pub fn request(&self, summary: &str) -> String {
            let requests = self.state.attention.requests.peek();
            let found = requests
                .iter()
                .find(|request| request.summary() == summary)
                .map(|request| request.id.clone());
            assert_some!(found, "{summary}")
        }

        pub fn shown(&self) -> Vec<String> {
            let shown = self.state.attention.shown.peek();
            shown.iter().map(Request::summary).collect()
        }
    }

    pub fn marked_unread(mut threads: Vec<Thread>, title: &str) -> Vec<Thread> {
        for entry in threads
            .iter_mut()
            .filter(|thread| thread.title == title)
            .flat_map(|thread| &mut thread.contexts)
        {
            entry.unread = Some(Timestamp::UNIX_EPOCH);
        }
        threads
    }
}
