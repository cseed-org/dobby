//! The state of meetings and their notes. Never audio, a transcript or what people wrote.

use crate::{NewJob, Store, from_db, from_ms, jobs, messages, to_db, to_ms};
use dobby_core::{
    Result, Sensitive,
    ids::{ChannelId, MeetingId, MessageId, UserId},
    ports::{dashboard::NoteTarget, discord::ChannelPlace},
};
use jiff::{Timestamp, civil::Date};
use rusqlite::{Connection, OptionalExtension, Row, params};

#[derive(Clone, Copy)]
pub struct Meetings<'a>(pub(crate) &'a Store);

#[derive(Clone, Debug)]
pub struct NewMeeting {
    pub organizer: UserId,
    /// `None` for one that is recorded in person.
    pub place: Option<ChannelPlace>,
    /// The name of what it is about.
    pub title: Sensitive,
    pub target: Option<NoteTarget>,
    pub started_at: Timestamp,
    /// It ends by itself then.
    pub ends_at: Timestamp,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Meeting {
    pub id: MeetingId,
    pub organizer: UserId,
    pub place: Option<ChannelPlace>,
    pub title: Sensitive,
    pub target: Option<NoteTarget>,
    pub started_at: Timestamp,
    pub ends_at: Timestamp,
    /// Dobby's message that it begins. `None` if nobody was told: then nothing may be read.
    pub first_message: Option<MessageId>,
    /// `None` while it is open.
    pub ended_at: Option<Timestamp>,
    /// Dobby's message that it ended, if that could be said.
    pub last_message: Option<MessageId>,
}

const COLUMNS: &str = "id, organizer_id, channel_id, parent_id, title, target, started_at, \
                       coalesce(ends_at, started_at), first_message_id, ended_at, last_message_id";

impl Meetings<'_> {
    /// Adds an open meeting. `None` if one is open in that channel or thread.
    pub async fn open(self, new: NewMeeting) -> Result<Option<MeetingId>> {
        self.open_with(new, |_| None).await
    }

    /// The same, together with the job that ends it: so no crash leaves one that never ends.
    pub async fn open_with(
        self,
        new: NewMeeting,
        end: impl FnOnce(MeetingId) -> Option<NewJob> + Send + 'static,
    ) -> Result<Option<MeetingId>> {
        self.0
            .write("opening a meeting", move |db| {
                let target = new.target.as_ref().map(serde_json::to_string).transpose();
                let target =
                    target.map_err(|error| rusqlite::Error::ToSqlConversionFailure(error.into()))?;
                let added = db.execute(
                    "INSERT INTO meetings (organizer_id, channel_id, parent_id, title, target, state,
                         started_at, ends_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, 'open', ?6, ?7)
                     ON CONFLICT (channel_id) WHERE state = 'open' DO NOTHING",
                    params![
                        to_db(new.organizer.get()),
                        new.place.map(|place| to_db(place.id.get())),
                        new.place.and_then(|place| place.parent).map(|id| to_db(id.get())),
                        new.title.expose(),
                        target,
                        to_ms(new.started_at),
                        to_ms(new.ends_at),
                    ],
                )?;
                if added == 0 {
                    return Ok(None);
                }
                let id = MeetingId::new(db.last_insert_rowid());
                if let Some(job) = end(id) {
                    jobs::insert(db, &job)?;
                }
                Ok(Some(id))
            })
            .await
    }

    /// Notes Dobby's message that the meeting begins. False if it isn't open any more.
    pub async fn announced(self, id: MeetingId, message: MessageId) -> Result<bool> {
        self.0
            .write("noting that a meeting was announced", move |db| {
                let noted = db.execute(
                    "UPDATE meetings SET first_message_id = ?2 WHERE id = ?1 AND state = 'open'",
                    params![id.get(), to_db(message.get())],
                )?;
                Ok(noted > 0)
            })
            .await
    }

    /// Drops an open meeting: nothing of it is read.
    pub async fn cancel(self, id: MeetingId, now: Timestamp) -> Result<()> {
        self.0
            .write("cancelling a meeting", move |db| {
                db.execute(
                    "UPDATE meetings SET state = 'cancelled', ended_at = ?2
                     WHERE id = ?1 AND state = 'open'",
                    params![id.get(), to_ms(now)],
                )
                .map(drop)
            })
            .await
    }

    /// The one that is open in this channel or thread.
    pub async fn open_in(self, channel: ChannelId) -> Result<Option<Meeting>> {
        self.0
            .read("looking for an open meeting", move |db| {
                let of = "channel_id = ?1 AND state = 'open'";
                find(db, of, to_db(channel.get()))
            })
            .await
    }

    /// Ends an open meeting, once: `None` if it ended before. One that nobody was told of is cancelled.
    /// It never ends later than its time, however late this is called.
    pub async fn end(self, id: MeetingId, now: Timestamp) -> Result<Option<Meeting>> {
        self.0
            .write("ending a meeting", move |db| {
                let ended = db.execute(
                    "UPDATE meetings SET ended_at = min(?2, coalesce(ends_at, ?2)),
                         state = iif(first_message_id IS NULL, 'cancelled', 'writing')
                     WHERE id = ?1 AND state = 'open'",
                    params![id.get(), to_ms(now)],
                )?;
                if ended == 0 { Ok(None) } else { find(db, "id = ?1", id.get()) }
            })
            .await
    }

    /// Notes Dobby's message that the meeting ended.
    pub async fn end_announced(self, id: MeetingId, message: MessageId) -> Result<()> {
        self.0
            .write("noting that a meeting's end was announced", move |db| {
                db.execute(
                    "UPDATE meetings SET last_message_id = ?2 WHERE id = ?1 AND state = 'writing'",
                    params![id.get(), to_db(message.get())],
                )
                .map(drop)
            })
            .await
    }

    /// Those that ended and have no notes yet, the oldest first.
    pub async fn without_notes(self) -> Result<Vec<Meeting>> {
        self.0
            .read("looking for meetings without notes", |db| {
                let of = "state = 'writing' ORDER BY ended_at, id";
                db.prepare_cached(&format!("SELECT {COLUMNS} FROM meetings WHERE {of}"))?
                    .query_map([], meeting)?
                    .collect()
            })
            .await
    }

    /// The notes were shown, or there will be none. False if that was noted before.
    pub async fn finish(self, id: MeetingId, has_notes: bool) -> Result<bool> {
        self.0
            .write("noting how a meeting's notes ended", move |db| {
                let state = if has_notes { "filed" } else { "failed" };
                let noted = db.execute(
                    "UPDATE meetings SET state = ?2 WHERE id = ?1 AND state = 'writing'",
                    params![id.get(), state],
                )?;
                Ok(noted > 0)
            })
            .await
    }

    /// Counts one more request to the model on this day, and forgets the days before. False if there were
    /// `limit` already.
    pub async fn count_request(self, day: Date, limit: u32) -> Result<bool> {
        self.0
            .write("counting a request for meeting notes", move |db| {
                let day = day.to_string();
                db.prepare_cached("DELETE FROM meeting_requests WHERE day < ?1")?
                    .execute([&day])?;
                let counted = db
                    .prepare_cached(
                        "INSERT INTO meeting_requests SELECT ?1, 1 WHERE ?2 > 0
                         ON CONFLICT DO UPDATE SET requests = requests + 1 WHERE requests < ?2",
                    )?
                    .execute(params![day, limit])?;
                Ok(counted > 0)
            })
            .await
    }

    /// Cancels what can't be read any more, also in the channel's threads.
    pub async fn channel_deleted(self, channel: ChannelId, now: Timestamp) -> Result<()> {
        self.0
            .write("cancelling a deleted channel's meetings", move |db| {
                db.execute(
                    "UPDATE meetings SET state = 'cancelled', ended_at = coalesce(ended_at, ?2)
                     WHERE ?1 IN (channel_id, parent_id) AND state IN ('open', 'writing')",
                    params![to_db(channel.get()), to_ms(now)],
                )
                .map(drop)
            })
            .await
    }
}

fn find(db: &Connection, of: &str, value: i64) -> rusqlite::Result<Option<Meeting>> {
    db.prepare_cached(&format!("SELECT {COLUMNS} FROM meetings WHERE {of}"))?
        .query_row([value], meeting)
        .optional()
}

fn meeting(row: &Row<'_>) -> rusqlite::Result<Meeting> {
    let has_place = row.get::<_, Option<i64>>(2)?.is_some();
    let target: Option<String> = row.get(5)?;
    let target = target.map(|text| serde_json::from_str(&text)).transpose().map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(5, rusqlite::types::Type::Text, error.into())
    })?;
    Ok(Meeting {
        id: MeetingId::new(row.get(0)?),
        organizer: UserId::new(from_db(row.get(1)?)),
        place: if has_place { Some(messages::place(row, 2)?) } else { None },
        title: row.get::<_, String>(4)?.into(),
        target,
        started_at: from_ms(row.get(6)?)?,
        ends_at: from_ms(row.get(7)?)?,
        first_message: row.get::<_, Option<i64>>(8)?.map(|id| MessageId::new(from_db(id))),
        ended_at: row.get::<_, Option<i64>>(9)?.map(from_ms).transpose()?,
        last_message: row.get::<_, Option<i64>>(10)?.map(|id| MessageId::new(from_db(id))),
    })
}

#[cfg(test)]
mod tests;
