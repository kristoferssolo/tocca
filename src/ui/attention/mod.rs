//! What is the user's move, one step at a time. [`requests`] finds what each
//! source asks for, [`items`] gathers it into work items with their steps,
//! [`selection`] keeps the selected one, [`pane`] shows it, and [`keys`] runs
//! the keyboard's actions on it.

mod choice;
mod done_menu;
pub mod items;
mod keys;
pub mod pane;
pub mod requests;
pub mod selection;
mod update;

#[cfg(test)]
mod tests {
    //! Helpers the tests beside each part share

    use crate::ui::{
        shortcuts::{keymap::Command, run::Focused},
        tests::Screen,
    };
    use claims::assert_some;
    use dioxus::prelude::*;

    pub const HOLDS: &str = "Payment holds API";
    pub const ELZA: &str = "Reply to Elza · #proj-payments";

    impl Screen {
        pub fn press(&mut self, command: Command, on: &Focused) {
            self.after(|state| state.run(command, on));
        }

        pub fn selected(&self) -> Option<String> {
            self.state
                .attention
                .selected_request()
                .map(|request| request.summary())
        }

        pub fn select(&mut self, summary: &str) {
            let id = self.request(summary);
            self.after(|state| state.select_request(&id));
        }

        pub fn request(&self, summary: &str) -> String {
            let requests = self.state.attention.requests.peek();
            let found = requests
                .iter()
                .find(|request| request.summary() == summary)
                .map(|request| request.id.clone());
            assert_some!(found, "{summary}")
        }

        /// The titles of the items the sidebar lists as the user's move
        pub fn rows(&self) -> Vec<String> {
            let listed = self.state.attention.items.peek();
            listed
                .iter()
                .map(|item| item.thread.title.clone())
                .collect()
        }
    }
}
