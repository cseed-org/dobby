//! What the dashboard answers.

use crate::{Error, ErrorKind, Result, Sensitive, ids::UserId};
use jiff::{Timestamp, civil::Date, tz::TimeZone};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error as _};

/// Names one state of a record. Send back the one that the person saw.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Revision(String);

impl Revision {
    pub fn new(updated_at: impl Into<String>) -> Self {
        Self(updated_at.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A time, or a whole day.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Moment {
    At(Timestamp),
    On(Date),
}

impl Moment {
    pub fn date(self, zone: &TimeZone) -> Date {
        match self {
            Self::At(time) => time.to_zoned_datetime(zone.clone()).date(),
            Self::On(date) => date,
        }
    }

    pub fn parse(text: &str) -> Result<Self> {
        let invalid = |_| Error::new(ErrorKind::InvalidInput, "reading a time");
        // A date alone has ten characters. Anything longer has to say its offset.
        if text.len() == 10 {
            text.parse().map(Self::On).map_err(invalid)
        } else {
            text.parse().map(Self::At).map_err(invalid)
        }
    }
}

impl Serialize for Moment {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::At(time) => serializer.collect_str(time),
            Self::On(date) => serializer.collect_str(date),
        }
    }
}

impl<'de> Deserialize<'de> for Moment {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text).map_err(|_| D::Error::custom("not a time or a date"))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Changes {
    pub items: Vec<Changed>,
    pub cursor: String,
    /// Ask again at once.
    pub more: bool,
    /// The cursor was missing or is unknown: read everything again.
    pub reset: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Changed {
    #[serde(rename = "type")]
    pub kind: ChangeKind,
    pub id: String,
    /// The dashboard's ID of whose request it is.
    pub officer_id: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Event,
    Program,
    Project,
    Meeting,
    Officer,
    Team,
    PurchaseRequest,
    DesignRequest,
    /// Added to the dashboard after this was written.
    #[serde(other)]
    Other,
}

/// Something with a name.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Ref {
    pub id: String,
    pub name: Sensitive,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Officer {
    /// The dashboard's ID.
    pub id: String,
    /// `None` when they are no longer active.
    pub discord_id: Option<UserId>,
    pub name: Sensitive,
    pub teams: Vec<Ref>,
    pub active: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventStatus {
    Draft,
    Published,
    Completed,
    Cancelled,
    #[serde(other)]
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Event {
    pub id: String,
    pub name: Sensitive,
    pub status: EventStatus,
    pub starts_at: Option<Timestamp>,
    pub ends_at: Option<Timestamp>,
    /// Days it may be on, while there is no time yet.
    pub tentative_from: Option<Date>,
    pub tentative_to: Option<Date>,
    pub location: Option<Sensitive>,
    pub capacity: Option<u32>,
    pub luma_url: Option<String>,
    pub lead: Option<Ref>,
    pub hosts: Vec<Ref>,
    pub host_teams: Vec<Ref>,
    pub design: DesignNeeds,
    pub purchases: PurchaseNeeds,
    pub rsvps: Rsvps,
    pub updated_at: Revision,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DesignState {
    NeedsDesign,
    Requested,
    NotNeeded,
    Done,
    #[serde(other)]
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignNeeds {
    pub indicator: DesignState,
    /// Requests that aren't delivered yet.
    pub open: u32,
    /// The first of those that is due.
    pub due_date: Option<Date>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PurchaseNeeds {
    /// For a decision.
    pub waiting: u32,
    /// Not bought or paid yet.
    pub approved: u32,
    pub done: u32,
    /// The first date of those not done.
    pub needed_by: Option<Date>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Rsvps {
    pub registered: u32,
    pub checked_in: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Program {
    pub id: String,
    pub name: Sensitive,
    pub track: String,
    /// 0 to 6, as the dashboard counts them.
    pub weekday: u8,
    /// Local, such as `18:00`.
    pub start_time: String,
    pub duration_min: u32,
    pub location: Sensitive,
    pub starts_on: Date,
    pub ends_on: Date,
    pub exceptions: Vec<ProgramException>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProgramException {
    pub on_date: Date,
    /// `skip` or `move`.
    pub kind: String,
    pub new_starts_at: Option<Timestamp>,
    pub new_ends_at: Option<Timestamp>,
    pub new_location: Option<Sensitive>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    pub id: String,
    pub name: Sensitive,
    pub description: Sensitive,
    pub track: String,
    pub stage: String,
    pub cohort: String,
    pub updated_at: Revision,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MeetingKind {
    Meeting,
    Deadline,
    #[serde(other)]
    Other,
}

/// Who is invited to a meeting.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Guests {
    /// Those invited by name. Whoever left the club is still in it.
    pub officers: Vec<Ref>,
    pub teams: Vec<Ref>,
    /// Every active officer.
    pub everyone: bool,
    /// How many are invited by an email address, which the dashboard doesn't give.
    pub emails: u32,
}

/// Where an officer's own meeting invitations go.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CalendarEmail {
    /// The one they sign in with.
    pub account_email: Option<Sensitive>,
    /// The one they chose instead.
    pub calendar_email: Option<Sensitive>,
    /// The one of the two that is used.
    pub effective_email: Option<Sensitive>,
}

/// The dashboard leaves out the description.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Meeting {
    pub id: String,
    /// `internal`, `external`, `programs` or `events`.
    pub calendar_key: String,
    pub title: Sensitive,
    pub starts_at: Option<Moment>,
    pub ends_at: Option<Moment>,
    pub all_day: bool,
    pub tentative_from: Option<Date>,
    pub tentative_to: Option<Date>,
    pub location: Sensitive,
    pub kind: MeetingKind,
    pub done: bool,
    /// `manual`, or `event` or `program` with its ID in `source_id`.
    pub source_kind: String,
    pub source_id: Option<String>,
    /// Google emails the guests about changes.
    pub send_invites: bool,
    /// `None` if this dashboard doesn't say.
    pub guests: Option<Guests>,
    /// Whether Dobby may change it: a single meeting made in the dashboard.
    pub editable: bool,
    pub updated_at: Revision,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestOptions {
    pub expense_accounts: Vec<Ref>,
    /// One can be named after a donor.
    pub funds: Vec<Ref>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PurchaseStatus {
    Draft,
    Submitted,
    Approved,
    Denied,
    Fulfilling,
    Fulfilled,
    Reimbursed,
    Closed,
    Cancelled,
    #[serde(other)]
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Purchase {
    pub id: String,
    /// What people call it.
    pub number: String,
    pub title: Sensitive,
    pub vendor: Sensitive,
    pub status: PurchaseStatus,
    pub total_cents: i64,
    pub event_id: Option<String>,
    pub needed_by: Option<Date>,
    /// What the approver wrote.
    pub comment: Option<Sensitive>,
    pub attachments: u32,
    pub updated_at: Revision,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DesignStage {
    New,
    Accepted,
    InProgress,
    InReview,
    Delivered,
    #[serde(other)]
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Design {
    pub id: String,
    pub title: Sensitive,
    pub stage: DesignStage,
    pub due_date: Option<Date>,
    pub event_id: Option<String>,
    pub assignee: Option<Ref>,
    pub updated_at: Revision,
}
