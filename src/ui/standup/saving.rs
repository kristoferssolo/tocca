//! Saving and copying the standup as edited.

use crate::{
    api::{self, SavedStandup, StandupId},
    ui::{
        AppState,
        standup::{Standup, StandupEdit},
    },
};
use dioxus::{core::spawn_forever, prelude::*};

impl AppState {
    /// Saves the standup as edited, unless that would change nothing. The
    /// standups saved before are kept.
    pub fn save_standup(self) {
        if *self.standup.saving.peek() {
            return;
        }
        if let Standup::Ready(edit) = &*self.standup.shown.peek() {
            self.save_edit(edit);
        }
    }

    /// Saves `edit`, whatever the panel shows by now. While another save
    /// runs, it waits its turn, so the later text is the one kept.
    pub fn save_edit(mut self, edit: &StandupEdit) {
        // A save still running can replace the one `saved` holds
        let saved = self.standup.saved.peek().clone();
        let saved = saved.filter(|_| !*self.standup.saving.peek());
        if !edit.can_save(saved.as_ref()) {
            return;
        }
        self.standup
            .to_save
            .write()
            .push_back((edit.id, edit.text.clone()));
        if self.standup.saving.replace(true) {
            return;
        }
        spawn_forever(async move {
            loop {
                let next = self.standup.to_save.write().pop_front();
                let Some((id, text)) = next else { break };
                match api::save_standup(id, text).await {
                    Ok(saved) => {
                        self.notice.set(None);
                        self.keep_saved(id, saved);
                    }
                    Err(error) => self.fail(&error),
                }
            }
            self.standup.saving.set(false);
        });
    }

    /// Keeps `saved` as the last saved standup. The draft saved as `id` is
    /// that standup from now on, also when it was saved as a new one because
    /// a later draft had replaced it.
    fn keep_saved(mut self, id: StandupId, saved: SavedStandup) {
        if let Standup::Ready(edit) = &mut *self.standup.shown.write()
            && edit.id == id
            && id != saved.id
        {
            edit.id = saved.id;
        }
        self.standup.saved.set(Some(saved));
    }

    /// Copies the standup as edited to the clipboard, and saves it: the next
    /// one then reports from there, whether or not the user also saves.
    pub fn copy_standup(mut self) {
        let edit = match &*self.standup.shown.peek() {
            Standup::Ready(edit) => edit.clone(),
            Standup::Closed | Standup::Drafting => return,
        };
        spawn_forever(async move {
            let eval = document::eval(COPY_SCRIPT);
            let done = eval.send(&edit.text).is_ok() && eval.join::<bool>().await.unwrap_or(false);
            if done {
                self.save_edit(&edit);
            }
            self.standup.copied.set(done.then_some(edit.text));
        });
    }
}

/// Copies the text it receives to the clipboard and answers `true`.
const COPY_SCRIPT: &str = "await navigator.clipboard.writeText(await dioxus.recv()); return true;";
