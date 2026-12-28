use crate::config::Config;
use async_trait::async_trait;
use dobby_core::{
    Error, Result,
    ids::UserId,
    ports::meeting_notes::{MeetingNotes, NotedMeeting, NotesProgress},
};
use std::sync::Arc;

pub fn connect(_: &Config) -> Result<Arc<dyn MeetingNotes>> {
    Ok(Arc::new(NotBuilt))
}

/// The dashboard has no routes for it yet.
struct NotBuilt;

#[async_trait]
impl MeetingNotes for NotBuilt {
    async fn meeting(&self, _: UserId, _: &str) -> Result<Option<NotedMeeting>> {
        Err(Error::not_built("reading a meeting's notes"))
    }

    async fn set_progress(&self, _: UserId, _: &str, _: NotesProgress, _: &str) -> Result<()> {
        Err(Error::not_built("telling how far a meeting's notes are"))
    }
}
