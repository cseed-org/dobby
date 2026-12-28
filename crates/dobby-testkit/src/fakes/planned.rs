use super::{FakeDashboard, NoteHere};
use dobby_core::{
    ids::UserId,
    ports::dashboard::{MeetingNote, NoteDraft, NoteKind, NoteStatus, Ref},
};

impl FakeDashboard {
    /// One in person that an officer made in the tab and hasn't recorded yet.
    pub fn planned_note(officer: UserId, id: &str, title: &str) -> NoteHere {
        let named = |id: &str, name: &str| Ref { id: id.into(), name: name.into() };
        let draft = NoteDraft {
            title: title.into(),
            kind: NoteKind::InPerson,
            starts_at: Some("2026-12-26T12:00:00Z".parse().unwrap()),
            ends_at: None,
            event: Some(named("mixer", "Spring mixer")),
            attendees: vec![named("1", "Kim"), named("2", "Sam")],
            restricted: false,
            text_edited: false,
        };
        let note = MeetingNote {
            id: id.into(),
            status: NoteStatus::Draft,
            recording: None,
            url: format!("https://dashboard.example.org/meeting-notes?id={id}"),
            draft: Some(draft),
        };
        NoteHere { officer, note, result: None, reason: None }
    }
}
