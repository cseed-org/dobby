use crate::config::Config;
use async_trait::async_trait;
use dobby_core::{
    Error, Result,
    ids::UserId,
    ports::dashboard::{
        Dashboard, Event, EventDetails, FieldChange, NewEvent, NewNote, NewRequest, Officer,
        Project, Request,
    },
};
use jiff::civil::Date;
use std::sync::Arc;

pub fn connect(_: &Config) -> Result<Arc<dyn Dashboard>> {
    Ok(Arc::new(NotBuilt))
}

struct NotBuilt;

const DASHBOARD: Error = Error::not_built("the dashboard connection");

#[async_trait]
impl Dashboard for NotBuilt {
    async fn officers(&self) -> Result<Vec<Officer>> {
        Err(DASHBOARD)
    }
    async fn events(&self, _: UserId, _: Date, _: Date) -> Result<Vec<Event>> {
        Err(DASHBOARD)
    }
    async fn event(&self, _: UserId, _: &str) -> Result<Option<EventDetails>> {
        Err(DASHBOARD)
    }
    async fn create_event(&self, _: UserId, _: &NewEvent) -> Result<Event> {
        Err(DASHBOARD)
    }
    async fn projects(&self, _: UserId) -> Result<Vec<Project>> {
        Err(DASHBOARD)
    }
    async fn add_note(&self, _: UserId, _: &NewNote) -> Result<()> {
        Err(DASHBOARD)
    }
    async fn change_field(&self, _: UserId, _: &FieldChange) -> Result<()> {
        Err(DASHBOARD)
    }
    async fn submit_request(&self, _: UserId, _: &NewRequest) -> Result<Request> {
        Err(DASHBOARD)
    }
    async fn requests(&self, _: UserId) -> Result<Vec<Request>> {
        Err(DASHBOARD)
    }
}
