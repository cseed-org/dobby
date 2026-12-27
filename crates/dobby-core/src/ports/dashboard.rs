use crate::{Hidden, Result, Sensitive, access::AccessLevel, ids::UserId};
use async_trait::async_trait;
use jiff::{Timestamp, civil::Date};
use serde_json::Value;

/// The officer dashboard. Every call but [`officers`](Dashboard::officers) names the officer it is
/// for; the dashboard applies the lower of Dobby's and that officer's permission.
#[async_trait]
pub trait Dashboard: Send + Sync {
    async fn officers(&self) -> Result<Vec<Officer>>;

    /// Events that touch the days from `from` to `to`, both included.
    async fn events(&self, officer: UserId, from: Date, to: Date) -> Result<Vec<Event>>;

    async fn event(&self, officer: UserId, id: &str) -> Result<Option<EventDetails>>;

    /// A repeated `key` returns the first event.
    async fn create_event(&self, officer: UserId, event: &NewEvent) -> Result<Event>;

    async fn projects(&self, officer: UserId) -> Result<Vec<Project>>;

    /// Adds an entry to an event's or project's notes. A repeated `key` changes nothing.
    async fn add_note(&self, officer: UserId, note: &NewNote) -> Result<()>;

    /// Changes one field, if it still has the old value; `ErrorKind::Conflict` if not.
    async fn change_field(&self, officer: UserId, change: &FieldChange) -> Result<()>;

    /// A repeated `key` returns the first request.
    async fn submit_request(&self, officer: UserId, request: &NewRequest) -> Result<Request>;

    async fn requests(&self, officer: UserId) -> Result<Vec<Request>>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Officer {
    /// The dashboard's ID.
    pub id: String,
    /// `None` until their Discord account is linked.
    pub discord: Option<UserId>,
    pub name: Sensitive,
    pub level: AccessLevel,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    pub id: String,
    pub title: Sensitive,
    pub starts_at: Option<Timestamp>,
    pub ends_at: Option<Timestamp>,
    pub venue: Option<Sensitive>,
    /// Path of the event's page on the dashboard.
    pub path: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventDetails {
    pub event: Event,
    /// Dashboard IDs of the hosts.
    pub hosts: Vec<String>,
    pub rsvps: Option<u32>,
    pub requests: Vec<Request>,
}

/// `key` comes from the approved action, see `ApprovedCall::key`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewEvent {
    pub key: String,
    pub title: Sensitive,
    pub starts_at: Timestamp,
    pub ends_at: Option<Timestamp>,
    pub venue: Option<Sensitive>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Project {
    pub id: String,
    pub name: Sensitive,
}

/// Events and projects by their dashboard ID.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum NoteTarget {
    Event(String),
    Project(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewNote {
    pub key: String,
    pub target: NoteTarget,
    pub markdown: Sensitive,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FieldChange {
    pub target: NoteTarget,
    pub field: String,
    pub old: Hidden<Value>,
    pub new: Hidden<Value>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestKind {
    Purchase,
    Design,
}

/// Lane D sets the fields of each kind with the dashboard's contract.
#[derive(Clone, Debug, PartialEq)]
pub struct NewRequest {
    pub key: String,
    pub kind: RequestKind,
    pub event: Option<String>,
    pub fields: Hidden<Value>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub id: String,
    pub kind: RequestKind,
    pub title: Sensitive,
    /// The dashboard's own word for the state.
    pub status: String,
    pub due: Option<Date>,
    pub path: String,
}
