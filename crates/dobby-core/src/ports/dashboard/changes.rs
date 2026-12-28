//! What Dobby sends. These also are the parameters of approved actions, so they can be stored as
//! JSON. `Debug` hides them: people wrote what is in them.

use super::Moment;
use crate::Sensitive;
use jiff::{Timestamp, civil::Date};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;

/// One field of a change.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Field<T> {
    /// Leave it as it is.
    #[default]
    Keep,
    /// Make it empty.
    Clear,
    To(T),
}

impl<T> Field<T> {
    pub const fn is_keep(&self) -> bool {
        matches!(self, Self::Keep)
    }
}

impl<T: Serialize> Serialize for Field<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            // Left out by the structs below.
            Self::Keep | Self::Clear => serializer.serialize_none(),
            Self::To(value) => value.serialize(serializer),
        }
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Field<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Option::deserialize(deserializer)?.map_or(Self::Clear, Self::To))
    }
}

/// Publishing and cancelling stay in the dashboard.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct EventChange {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Field::is_keep")]
    pub starts_at: Field<Timestamp>,
    #[serde(skip_serializing_if = "Field::is_keep")]
    pub ends_at: Field<Timestamp>,
    #[serde(skip_serializing_if = "Field::is_keep")]
    pub tentative_from: Field<Date>,
    #[serde(skip_serializing_if = "Field::is_keep")]
    pub tentative_to: Field<Date>,
    #[serde(skip_serializing_if = "Field::is_keep")]
    pub location: Field<String>,
    #[serde(skip_serializing_if = "Field::is_keep")]
    pub capacity: Field<u32>,
    /// The lead's ID on the dashboard.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_user_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_team_ids: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_officer_ids: Option<Vec<String>>,
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectChange {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub track: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stage: Option<String>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "ref", rename_all = "snake_case")]
pub enum Invitee {
    /// An officer's ID on the dashboard.
    User(String),
    /// A team's.
    Subteam(String),
}

/// Has either both `starts_at` and `ends_at`, or both tentative days.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NewMeeting {
    /// `internal` or `external`.
    pub calendar_key: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub starts_at: Option<Moment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ends_at: Option<Moment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tentative_from: Option<Date>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tentative_to: Option<Date>,
    #[serde(default)]
    pub invitees: Vec<Invitee>,
    /// Google emails the guests, now and about later changes.
    pub send_invites: bool,
}

/// A change of guests names them by `id`, where a new meeting has `ref`.
mod by_id {
    use super::Invitee;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    #[derive(Serialize, Deserialize)]
    #[serde(tag = "kind", content = "id", rename_all = "snake_case")]
    enum Guest {
        User(String),
        Subteam(String),
    }

    pub fn serialize<S: Serializer>(all: &[Invitee], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(all.iter().map(|one| match one {
            Invitee::User(id) => Guest::User(id.clone()),
            Invitee::Subteam(id) => Guest::Subteam(id.clone()),
        }))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Vec<Invitee>, D::Error> {
        let all = Vec::<Guest>::deserialize(from)?;
        let invitee = |one| match one {
            Guest::User(id) => Invitee::User(id),
            Guest::Subteam(id) => Invitee::Subteam(id),
        };
        Ok(all.into_iter().map(invitee).collect())
    }
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct MeetingChange {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
    #[serde(skip_serializing_if = "Field::is_keep")]
    pub starts_at: Field<Moment>,
    #[serde(skip_serializing_if = "Field::is_keep")]
    pub ends_at: Field<Moment>,
    #[serde(skip_serializing_if = "Field::is_keep")]
    pub tentative_from: Field<Date>,
    #[serde(skip_serializing_if = "Field::is_keep")]
    pub tentative_to: Field<Date>,
    #[serde(with = "by_id", skip_serializing_if = "Vec::is_empty")]
    pub add_invitees: Vec<Invitee>,
    /// Only those invited by name. Someone who comes with their team can't be taken off alone.
    #[serde(with = "by_id", skip_serializing_if = "Vec::is_empty")]
    pub remove_invitees: Vec<Invitee>,
    /// The dashboard wants it whenever the meeting emails its guests: true tells all of them of this
    /// change, also those outside the club, and false stops all emails.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub send_invites: Option<bool>,
}

/// Events and projects by their dashboard ID.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoteTarget {
    Event(String),
    Project(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PurchaseType {
    /// The officer paid, or will.
    Reimbursement,
    /// The club pays.
    ClubPurchase,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NewPurchase {
    #[serde(rename = "type")]
    pub kind: PurchaseType,
    pub title: String,
    pub vendor: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_url: Option<String>,
    pub quantity: u32,
    pub unit_cost_cents: i64,
    pub tax_ship_cents: i64,
    pub expense_account_id: String,
    pub fund_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_id: Option<String>,
    pub justification: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needed_by: Option<Date>,
    /// Otherwise it stays a draft, so that receipts can be added first.
    pub submit: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DesignType {
    Poster,
    Social,
    Slides,
    Merch,
    Video,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Urgency {
    Normal,
    High,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NewDesign {
    pub title: String,
    #[serde(rename = "type")]
    pub kind: DesignType,
    pub brief: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub formats: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_date: Option<Date>,
    pub urgency: Urgency,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_id: Option<String>,
}

/// PDF, PNG, JPEG, HEIC or WebP, at most 10 MB.
#[derive(Clone, PartialEq, Eq)]
pub struct Receipt {
    pub name: Sensitive,
    pub content_type: &'static str,
    pub bytes: Vec<u8>,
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
hidden!(
    EventChange,
    ProjectChange,
    Invitee,
    NewMeeting,
    MeetingChange,
    NewPurchase,
    NewDesign,
    Receipt
);

impl<T> fmt::Debug for Field<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Keep => "Keep",
            Self::Clear => "Clear",
            Self::To(_) => "To([hidden])",
        })
    }
}
