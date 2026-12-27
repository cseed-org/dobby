use super::{Shared, fake};
use async_trait::async_trait;
use dobby_core::{
    Error, ErrorKind, Result,
    ids::UserId,
    ports::dashboard::{
        Dashboard, Event, EventDetails, FieldChange, NewEvent, NewNote, NewRequest, NoteTarget,
        Officer, Project, Request,
    },
};
use jiff::{civil::Date, tz::TimeZone};
use serde_json::Value;
use std::collections::BTreeMap;

/// Refuses anyone who is not one of its officers, as the real one does.
#[derive(Default)]
pub struct FakeDashboard(Shared<DashboardState>);
fake!(FakeDashboard, DashboardState);

#[derive(Default)]
pub struct DashboardState {
    pub officers: Vec<Officer>,
    pub events: Vec<EventDetails>,
    pub projects: Vec<Project>,
    pub notes: Vec<NewNote>,
    /// The values that `change_field` compares with. One that is not here is `null`.
    pub fields: BTreeMap<(NoteTarget, String), Value>,
    /// The keys of events made through the port, and their IDs.
    pub event_keys: BTreeMap<String, String>,
    /// Who asked, the request's key, and the request.
    pub requests: Vec<(UserId, String, Request)>,
}

impl DashboardState {
    fn check(&self, officer: UserId) -> Result<()> {
        if self.officers.iter().any(|known| known.discord == Some(officer)) {
            Ok(())
        } else {
            Err(Error::new(ErrorKind::NotAllowed, "asking the dashboard"))
        }
    }
}

#[async_trait]
impl Dashboard for FakeDashboard {
    async fn officers(&self) -> Result<Vec<Officer>> {
        self.0.call(|state| Ok(state.officers.clone()))
    }

    async fn events(&self, officer: UserId, from: Date, to: Date) -> Result<Vec<Event>> {
        self.0.call(|state| {
            state.check(officer)?;
            let day = |at: jiff::Timestamp| at.to_zoned_datetime(TimeZone::UTC).date();
            let in_range = |event: &&Event| {
                let Some(start) = event.starts_at else { return false };
                day(start) <= to && day(event.ends_at.unwrap_or(start)) >= from
            };
            let events = state.events.iter().map(|details| &details.event);
            Ok(events.filter(in_range).cloned().collect())
        })
    }

    async fn event(&self, officer: UserId, id: &str) -> Result<Option<EventDetails>> {
        self.0.call(|state| {
            state.check(officer)?;
            Ok(state.events.iter().find(|details| details.event.id == id).cloned())
        })
    }

    async fn create_event(&self, officer: UserId, new: &NewEvent) -> Result<Event> {
        self.0.call(|state| {
            state.check(officer)?;
            let next = format!("event-{}", state.event_keys.len() + 1);
            let id = state.event_keys.entry(new.key.clone()).or_insert(next).clone();
            if let Some(known) = state.events.iter().find(|known| known.event.id == id) {
                return Ok(known.event.clone());
            }
            let event = Event {
                path: format!("/events/{id}"),
                id,
                title: new.title.clone(),
                starts_at: Some(new.starts_at),
                ends_at: new.ends_at,
                venue: new.venue.clone(),
            };
            let details =
                EventDetails { event: event.clone(), hosts: vec![], rsvps: None, requests: vec![] };
            state.events.push(details);
            Ok(event)
        })
    }

    async fn projects(&self, officer: UserId) -> Result<Vec<Project>> {
        self.0.call(|state| {
            state.check(officer)?;
            Ok(state.projects.clone())
        })
    }

    async fn add_note(&self, officer: UserId, note: &NewNote) -> Result<()> {
        self.0.call(|state| {
            state.check(officer)?;
            if !state.notes.iter().any(|known| known.key == note.key) {
                state.notes.push(note.clone());
            }
            Ok(())
        })
    }

    async fn change_field(&self, officer: UserId, change: &FieldChange) -> Result<()> {
        self.0.call(|state| {
            state.check(officer)?;
            let place = (change.target.clone(), change.field.clone());
            let value = state.fields.entry(place).or_default();
            if *value != change.old.0 {
                return Err(Error::new(ErrorKind::Conflict, "changing a field"));
            }
            value.clone_from(&change.new.0);
            Ok(())
        })
    }

    async fn submit_request(&self, officer: UserId, new: &NewRequest) -> Result<Request> {
        self.0.call(|state| {
            state.check(officer)?;
            let known =
                state.requests.iter().find(|(who, key, _)| *who == officer && *key == new.key);
            if let Some((_, _, request)) = known {
                return Ok(request.clone());
            }
            let id = format!("request-{}", state.requests.len() + 1);
            let request = Request {
                path: format!("/requests/{id}"),
                id,
                kind: new.kind,
                title: new.fields.0["title"].as_str().unwrap_or_default().into(),
                status: "submitted".into(),
                due: None,
            };
            state.requests.push((officer, new.key.clone(), request.clone()));
            Ok(request)
        })
    }

    async fn requests(&self, officer: UserId) -> Result<Vec<Request>> {
        self.0.call(|state| {
            state.check(officer)?;
            let own = state.requests.iter().filter(|(who, _, _)| *who == officer);
            Ok(own.map(|(_, _, request)| request.clone()).collect())
        })
    }
}
