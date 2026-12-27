//! The state of meetings and their notes. Never audio or a transcript.

use crate::{Store, to_db, to_ms};
use dobby_core::{
    Result, Sensitive,
    ids::{ChannelId, MeetingId, UserId},
};
use jiff::Timestamp;
use rusqlite::params;

#[derive(Clone, Copy)]
pub struct Meetings<'a>(pub(crate) &'a Store);

impl Meetings<'_> {
    /// Adds an open meeting. `channel` is `None` for one that is recorded in person.
    pub async fn open(
        self,
        organizer: UserId,
        channel: Option<ChannelId>,
        title: Sensitive,
        now: Timestamp,
    ) -> Result<MeetingId> {
        self.0
            .write("opening a meeting", move |db| {
                db.execute(
                    "INSERT INTO meetings (organizer_id, channel_id, title, state, started_at)
                     VALUES (?1, ?2, ?3, 'open', ?4)",
                    params![
                        to_db(organizer.get()),
                        channel.map(|id| to_db(id.get())),
                        title.expose(),
                        to_ms(now)
                    ],
                )?;
                Ok(MeetingId::new(db.last_insert_rowid()))
            })
            .await
    }
}
