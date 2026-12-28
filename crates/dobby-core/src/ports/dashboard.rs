//! The officer dashboard, as its API for Dobby is: `/api/agent/dobby/*`, described in its
//! `docs/integrations.md#dobby`. The types read and write its JSON.

mod changes;
mod notes;
mod records;
mod status;

pub use changes::{
    DesignType, EventChange, Field, Invitee, MeetingChange, NewDesign, NewMeeting, NewPurchase,
    NoteTarget, ProjectChange, PurchaseType, Receipt, Urgency,
};
pub use notes::{
    Certainty, Filing, MeetingNote, MeetingResult, NewMeetingNote, NoteAnswer, NoteDraft, NoteEnd,
    NoteItem, NoteItemKind, NoteKind, NoteState, NoteStatus, Recording,
};
pub use records::{
    CalendarEmail, ChangeKind, Changed, Changes, Design, DesignNeeds, DesignStage, DesignState,
    Event, EventStatus, Guests, Meeting, MeetingKind, Moment, Officer, Program, ProgramException,
    Project, Purchase, PurchaseNeeds, PurchaseStatus, Ref, RequestOptions, Revision, Rsvps,
};
pub use status::{BotAnswer, BotStatus, Check, KeyInfo, Told};

use crate::{Result, Sensitive, ids::UserId};
use async_trait::async_trait;
use jiff::civil::Date;
use std::borrow::Cow;

/// Dobby's token can act as any officer, so the officer always comes from the Discord event, never
/// from what a message says. The dashboard applies the lower of the token's and that officer's
/// permission, and refuses anyone else with `ErrorKind::NotAllowed`.
#[async_trait]
pub trait Dashboard: Send + Sync {
    /// Whether there is a dashboard to ask. Without one, everything else fails with
    /// `ErrorKind::NotConfigured`.
    fn is_set_up(&self) -> bool;

    /// Says that Dobby runs and how it is. Never tried again by itself: the next one is a minute away.
    async fn tell(&self, status: &BotStatus) -> Result<Told>;

    /// What changed after `cursor`. Without one, it only gives the cursor to start from.
    async fn changes(&self, cursor: Option<&str>) -> Result<Changes>;

    /// Everyone with an account, also the inactive ones.
    async fn officers(&self) -> Result<Vec<Officer>>;

    /// Whether an officer who is active now signs in to the dashboard with each of these email addresses,
    /// in the same order. False also for one that the dashboard doesn't know. No other address of an
    /// officer counts, such as one for the calendar: people can change those themselves, and an address
    /// that counts gets files without a second officer's approval. The dashboard gives no addresses, so
    /// this is the only way to ask. It is for `officer`, and all of Dobby may ask for 30 addresses a
    /// minute.
    async fn are_active_officers(
        &self,
        officer: UserId,
        addresses: &[Sensitive],
    ) -> Result<Vec<bool>>;

    /// The latest start first.
    async fn events(&self, reader: Reader, query: &EventQuery) -> Result<Vec<Event>>;

    async fn event(&self, reader: Reader, id: &str) -> Result<Option<Event>>;

    /// Weekly programs.
    async fn programs(&self, reader: Reader) -> Result<Vec<Program>>;

    /// The projects of active cohorts.
    async fn projects(&self, reader: Reader) -> Result<Vec<Project>>;

    /// What is on the club's calendar from `from` until before `to`, at most 366 days.
    /// Events and programs are in it as well, told by [`Meeting::source_kind`]. Leave those out where
    /// [`events`](Self::events) or [`programs`](Self::programs) are shown too, or each appears twice.
    async fn calendar(&self, reader: Reader, from: Date, to: Date) -> Result<Vec<Meeting>>;

    /// Changes an event that is still as in `seen`; `ErrorKind::Conflict` if not.
    async fn change_event(
        &self,
        by: Approved<'_>,
        id: &str,
        seen: &Revision,
        change: &EventChange,
    ) -> Result<Event>;

    /// As [`change_event`](Self::change_event).
    async fn change_project(
        &self,
        by: Approved<'_>,
        id: &str,
        seen: &Revision,
        change: &ProjectChange,
    ) -> Result<Project>;

    /// The meeting notes with this ID, if this officer started them.
    async fn meeting_note(&self, officer: UserId, id: &str) -> Result<NoteAnswer>;

    /// Makes a draft for the officer. All calls for meeting notes fail with `ErrorKind::NotBuilt` if
    /// this dashboard has none yet. After any other failure the same key is safe to send again.
    async fn new_meeting_note(&self, by: Filing<'_>, new: &NewMeetingNote) -> Result<NoteAnswer>;

    async fn set_note_state(
        &self,
        by: Filing<'_>,
        id: &str,
        state: &NoteState,
    ) -> Result<NoteAnswer>;

    /// Another result needs another key.
    async fn file_meeting_result(
        &self,
        by: Filing<'_>,
        id: &str,
        result: &MeetingResult,
    ) -> Result<NoteAnswer>;

    async fn create_meeting(&self, by: Approved<'_>, meeting: &NewMeeting) -> Result<Meeting>;

    /// As [`change_event`](Self::change_event). A guest's answer changes the revision too, so
    /// conflicts are common just after invitations: show the meeting again and ask again.
    async fn change_meeting(
        &self,
        by: Approved<'_>,
        id: &str,
        seen: &Revision,
        change: &MeetingChange,
    ) -> Result<Meeting>;

    async fn delete_meeting(&self, by: Approved<'_>, id: &str, seen: &Revision) -> Result<()>;

    /// Where the officer's own meeting invitations go.
    async fn calendar_email(&self, officer: UserId) -> Result<CalendarEmail>;

    /// Sends the officer's own invitations to this address from now on, or with `None` to the one of
    /// their account. `ErrorKind::Conflict` if it is another officer's.
    async fn set_calendar_email(
        &self,
        by: Approved<'_>,
        address: Option<&Sensitive>,
    ) -> Result<CalendarEmail>;

    /// What a purchase request can choose from.
    async fn request_options(&self, officer: UserId) -> Result<RequestOptions>;

    /// The officer's own, newest first, at most 50.
    async fn purchases(&self, officer: UserId) -> Result<Vec<Purchase>>;

    /// `None` also for another officer's.
    async fn purchase(&self, officer: UserId, id: &str) -> Result<Option<Purchase>>;

    /// A draft, or submitted at once if it says so.
    async fn create_purchase(&self, by: Approved<'_>, request: &NewPurchase) -> Result<Purchase>;

    async fn submit_purchase(&self, by: Approved<'_>, id: &str) -> Result<Purchase>;

    async fn attach_receipt(&self, by: Approved<'_>, id: &str, receipt: &Receipt) -> Result<()>;

    /// The officer's own, latest first, at most 50.
    async fn designs(&self, officer: UserId) -> Result<Vec<Design>>;

    /// `None` also for another officer's.
    async fn design(&self, officer: UserId, id: &str) -> Result<Option<Design>>;

    async fn create_design(&self, by: Approved<'_>, request: &NewDesign) -> Result<Design>;
}

/// Who a read is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Reader {
    /// Someone asked: the dashboard checks that they are an active officer.
    Officer(UserId),
    /// Dobby's own jobs, which show only what every officer may see.
    Dobby,
}

/// Who confirmed a change, and the key that makes a repeat harmless: the dashboard answers a
/// repeated key with the record it already made. Only `ApprovedCall::for_dashboard` makes one, so
/// that nothing changes the dashboard without an approval (tested).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Approved<'a> {
    officer: UserId,
    key: Cow<'a, str>,
}

impl<'a> Approved<'a> {
    /// The key is 8 to 128 letters, digits or `. _ : -`.
    pub const fn new(officer: UserId, key: &'a str) -> Self {
        Self { officer, key: Cow::Borrowed(key) }
    }

    pub const fn officer(&self) -> UserId {
        self.officer
    }

    pub fn key(&self) -> &str {
        &self.key
    }

    pub fn into_key(self) -> Cow<'a, str> {
        self.key
    }

    /// For one of several changes under one approval. A name stands for one change only: with
    /// another content, the dashboard refuses its key.
    pub fn step(&self, name: &str) -> Approved<'static> {
        Approved { officer: self.officer, key: Cow::Owned(format!("{}:{name}", self.key)) }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct EventQuery {
    pub when: EventTime,
    /// In the name.
    pub search: Option<Sensitive>,
    pub from: Option<Date>,
    pub to: Option<Date>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum EventTime {
    #[default]
    Upcoming,
    Past,
    All,
}

impl EventTime {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Upcoming => "upcoming",
            Self::Past => "past",
            Self::All => "all",
        }
    }
}

#[cfg(test)]
mod tests;
