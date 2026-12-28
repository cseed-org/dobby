use super::{Shared, fake};
use async_trait::async_trait;
use dobby_core::{
    Error, ErrorKind, Result,
    ids::UserId,
    ports::meeting_notes::{MeetingNotes, NotedMeeting, NotesDraft, NotesProgress},
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct FakeMeetingNotes(Shared<MeetingNotesState>);
fake!(FakeMeetingNotes, MeetingNotesState);

#[derive(Default)]
pub struct MeetingNotesState {
    /// By who started it, and its ID.
    pub meetings: BTreeMap<(UserId, String), NotedMeeting>,
    /// Who isn't an active officer any more.
    pub left: BTreeSet<UserId>,
    pub progress: Vec<(String, NotesProgress)>,
    keys: BTreeSet<String>,
}

impl FakeMeetingNotes {
    /// A meeting in person that waits to be recorded.
    pub fn planned(title: &str) -> NotedMeeting {
        NotedMeeting {
            url: "https://dashboard.example.org/meeting-notes?id=m1".into(),
            is_done: false,
            draft: Some(NotesDraft {
                title: title.into(),
                is_in_person: true,
                event: Some("Spring mixer".into()),
                attendees: vec!["Kim".into(), "Sam".into()],
            }),
        }
    }
}

#[async_trait]
impl MeetingNotes for FakeMeetingNotes {
    async fn meeting(&self, officer: UserId, meeting: &str) -> Result<Option<NotedMeeting>> {
        self.0.call(|state| {
            if state.left.contains(&officer) {
                return Err(Error::new(ErrorKind::NotAllowed, "reading a meeting's notes"));
            }
            Ok(state.meetings.get(&(officer, meeting.to_owned())).cloned())
        })
    }

    async fn set_progress(
        &self,
        officer: UserId,
        meeting: &str,
        progress: NotesProgress,
        key: &str,
    ) -> Result<()> {
        self.0.call(|state| {
            let context = "telling how far a meeting's notes are";
            if state.left.contains(&officer) {
                return Err(Error::new(ErrorKind::NotAllowed, context));
            }
            let noted = state.meetings.get(&(officer, meeting.to_owned()));
            let noted = noted.ok_or(Error::new(ErrorKind::NotFound, context))?;
            if noted.is_done {
                return Err(Error::new(ErrorKind::Conflict, context));
            }
            if state.keys.insert(key.to_owned()) {
                state.progress.push((meeting.to_owned(), progress));
            }
            Ok(())
        })
    }
}
