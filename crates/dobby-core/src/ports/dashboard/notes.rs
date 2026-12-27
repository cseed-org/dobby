//! Meeting Notes on the dashboard, as its contract with Dobby is: Dobby makes drafts for the officer whose
//! meeting it was, and learns nothing of what became of them but their state.

use super::Ref;
use crate::{Sensitive, ids::UserId};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use std::fmt;

/// Whose meeting it was, and the key that makes a repeat harmless. A draft needs no card: only that officer
/// sees it, and nothing goes to anyone else before they share it. That is all this allows. Every other
/// change needs an [`Approved`](super::Approved). Only meetings make one (tested).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Filing<'a> {
    officer: UserId,
    key: &'a str,
}

impl<'a> Filing<'a> {
    /// The key is as for [`Approved::new`](super::Approved::new).
    pub const fn new(officer: UserId, key: &'a str) -> Self {
        Self { officer, key }
    }

    pub const fn officer(&self) -> UserId {
        self.officer
    }

    pub const fn key(&self) -> &'a str {
        self.key
    }
}

/// What came of a call about one meeting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NoteAnswer {
    Now(Box<MeetingNote>),
    /// Dobby has nothing more to do for this meeting, and keeps nothing of it.
    Over(NoteEnd),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoteEnd {
    /// An officer changed what Dobby wrote.
    Edited,
    /// It is shared or private by now.
    NotDraft,
    /// It has its result, so its state doesn't change any more.
    Done,
    /// It was deleted, or it is not this officer's.
    #[serde(skip)]
    Gone,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MeetingNote {
    pub id: String,
    pub status: NoteStatus,
    /// `None` for one that an officer writes, or that is not recorded yet.
    pub recording: Option<Recording>,
    /// Its page.
    pub url: String,
    /// `None` once it is no longer a draft.
    pub draft: Option<NoteDraft>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NoteDraft {
    pub title: Sensitive,
    pub kind: NoteKind,
    pub starts_at: Option<Timestamp>,
    pub ends_at: Option<Timestamp>,
    /// What it was started for.
    pub event: Option<Ref>,
    pub attendees: Vec<Ref>,
    pub restricted: bool,
    pub text_edited: bool,
}

/// How the meeting was held.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoteKind {
    /// The only one that is recorded.
    InPerson,
    /// In a channel: Dobby made the draft.
    Discord,
    /// An officer writes the notes.
    Written,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoteStatus {
    Draft,
    Shared,
    Private,
}

/// How far Dobby is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Recording {
    Recording,
    Processing,
    Failed,
    Done,
}

/// A meeting in Discord.
#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NewMeetingNote {
    /// One line, at most 200 characters.
    pub title: String,
    pub starts_at: Timestamp,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ends_at: Option<Timestamp>,
    pub recording: Recording,
    /// Not every officer can read where it was. In doubt true.
    pub restricted: bool,
    /// The dashboard's IDs.
    pub attendee_ids: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event_id: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct NoteState {
    pub recording: Recording,
    /// With [`Recording::Failed`] only. The officer reads it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<&'static str>,
}

/// All that Dobby wrote. It replaces what Dobby wrote before.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MeetingResult {
    /// Each time is ignored if an officer set it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub starts_at: Option<Timestamp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ends_at: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attendee_ids: Vec<String>,
    /// Can be empty.
    pub summary: String,
    pub gaps: Vec<String>,
    pub items: Vec<NoteItem>,
}

impl MeetingResult {
    pub const MAX_ITEMS: usize = 100;
    pub const MAX_GAPS: usize = 20;
    /// Of one gap, in characters.
    pub const MAX_GAP: usize = 300;
    pub const MAX_ATTENDEES: usize = 200;
}

/// One plain sentence that stands alone.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NoteItem {
    pub kind: NoteItemKind,
    pub certainty: Certainty,
    /// No Markdown and no links.
    pub text: String,
    /// As said, like `due`.
    pub owner: Option<String>,
    pub due: Option<String>,
    pub event_ids: Vec<String>,
    pub project_ids: Vec<String>,
}

impl NoteItem {
    pub const MAX_TEXT: usize = 500;
    /// Of the owner, and of the due date.
    pub const MAX_DETAIL: usize = 100;
    /// Of events, and of projects.
    pub const MAX_LINKS: usize = 20;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoteItemKind {
    Decision,
    Update,
    Task,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Certainty {
    Decided,
    Proposed,
    Unclear,
}

macro_rules! hidden {
    ($($name:ident),*) => {$(
        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(concat!(stringify!($name), "([hidden])"))
            }
        }
    )*};
}
hidden!(NewMeetingNote, MeetingResult, NoteItem);
