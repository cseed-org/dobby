use super::{Shared, fake};
use async_trait::async_trait;
use dobby_core::{
    Error, ErrorKind, Result,
    ids::UserId,
    ports::dashboard::{
        Dashboard, Event, EventDetails, FieldChange, NewNote, NewRequest, Officer, Request,
    },
};
use jiff::{civil::Date, tz::TimeZone};

/// Refuses anyone who is not one of its officers, as the real one does.
#[derive(Default)]
pub struct FakeDashboard(Shared<DashboardState>);
fake!(FakeDashboard, DashboardState);

#[derive(Default)]
pub struct DashboardState {
    pub officers: Vec<Officer>,
    pub events: Vec<EventDetails>,
    pub notes: Vec<NewNote>,
    pub changes: Vec<FieldChange>,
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
            state.changes.push(change.clone());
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
                title: new.fields["title"].as_str().unwrap_or_default().into(),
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
