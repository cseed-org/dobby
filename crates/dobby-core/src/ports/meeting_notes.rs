//! The Meeting Notes tab of the officer dashboard, as far as the recorder needs it.

use crate::{Result, Sensitive, ids::UserId};
use async_trait::async_trait;

#[async_trait]
pub trait MeetingNotes: Send + Sync {
    /// A meeting that this officer started in the tab. `None` for an unknown or deleted one, and for someone
    /// else's. `ErrorKind::NotAllowed` for anyone who isn't an active officer now.
    async fn meeting(&self, officer: UserId, meeting: &str) -> Result<Option<NotedMeeting>>;

    /// Tells the tab how far Dobby is. `key` is 8 to 128 letters, digits or `. _ : -`; a repeat with the same
    /// one changes nothing. `ErrorKind::Conflict` once the notes are there.
    async fn set_progress(
        &self,
        officer: UserId,
        meeting: &str,
        progress: NotesProgress,
        key: &str,
    ) -> Result<()>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotesProgress {
    Recording,
    Processing,
    /// With a sentence for the officer, never with anything from the meeting.
    Failed(&'static str),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotedMeeting {
    /// Its page on the dashboard.
    pub url: String,
    /// Dobby's notes are there already.
    pub is_done: bool,
    /// `None` once it is shared or private: Dobby has nothing to do with it any more.
    pub draft: Option<NotesDraft>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotesDraft {
    pub title: Sensitive,
    /// Neither written by hand nor a meeting in Discord.
    pub is_in_person: bool,
    /// The name of the event it is about, if one was chosen.
    pub event: Option<Sensitive>,
    /// The names of those who are there.
    pub attendees: Vec<Sensitive>,
}

impl NotedMeeting {
    /// What to record, if there is something to record.
    pub fn to_record(&self) -> Option<&NotesDraft> {
        self.draft.as_ref().filter(|draft| draft.is_in_person && !self.is_done)
    }
}
