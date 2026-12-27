//! The state of meetings and their notes. Never audio, a transcript or what people wrote. Finished notes only
//! until the dashboard has them.

use crate::{NewJob, Reindex, Store, from_db, from_ms, jobs, messages, to_db, to_ms};
use dobby_core::{
    Error, Result, Sensitive,
    ids::{ChannelId, MeetingId, MessageId, UserId},
    ports::{
        dashboard::{MeetingResult, NoteTarget},
        discord::ChannelPlace,
    },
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

/// How Dobby asks the dashboard for the meeting's draft. It stays the same, so that a repeat makes no second
/// one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DraftRequest {
    pub key: String,
    /// Not every officer can read where the meeting was.
    pub restricted: bool,
}

/// Finished notes that the dashboard doesn't have yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnsentNotes {
    /// The same each time they are sent.
    pub key: String,
    /// Which messages they were made from, as they were then.
    pub made_from: Vec<u8>,
    pub result: MeetingResult,
}

/// A draft that gets no notes, which the dashboard doesn't know yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AbandonedDraft {
    pub meeting: MeetingId,
    pub organizer: UserId,
    pub draft: String,
    pub ended_at: Timestamp,
    /// The channel is gone, or else Dobby gave up.
    pub was_deleted: bool,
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
    pub request: Option<DraftRequest>,
    /// The dashboard's ID of the draft, once it is there.
    pub draft: Option<String>,
}

const COLUMNS: &str = "id, organizer_id, channel_id, parent_id, title, target, started_at, \
                       coalesce(ends_at, started_at), first_message_id, ended_at, last_message_id, \
                       draft_key, draft_restricted, draft_id";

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

    /// Notes how the draft of an ended meeting is asked for.
    pub async fn draft_requested(self, id: MeetingId, request: DraftRequest) -> Result<()> {
        self.0
            .write("noting how a meeting's draft is asked for", move |db| {
                db.execute(
                    "UPDATE meetings SET draft_key = ?2, draft_restricted = ?3
                     WHERE id = ?1 AND state = 'writing'",
                    params![id.get(), request.key, request.restricted],
                )
                .map(drop)
            })
            .await
    }

    /// Notes the draft's ID on the dashboard.
    pub async fn draft_made(self, id: MeetingId, draft: String) -> Result<()> {
        self.0
            .write("noting a meeting's draft", move |db| {
                db.execute(
                    "UPDATE meetings SET draft_id = ?2 WHERE id = ?1 AND state = 'writing'",
                    params![id.get(), draft],
                )
                .map(drop)
            })
            .await
    }

    /// The notes were filed, or nobody wants them any more. False if that was noted before.
    pub async fn finish(self, id: MeetingId, has_notes: bool) -> Result<bool> {
        self.0
            .write("noting how a meeting's notes ended", move |db| {
                let state = if has_notes { "filed" } else { "failed" };
                let noted = db.execute(
                    "UPDATE meetings SET state = ?2, draft_key = NULL, draft_restricted = NULL,
                         draft_id = NULL
                     WHERE id = ?1 AND state = 'writing'",
                    params![id.get(), state],
                )?;
                Ok(noted > 0)
            })
            .await
    }

    /// There will be no notes. The draft's ID stays until the dashboard knows, see [`abandoned`](Self::abandoned).
    /// False if that was noted before.
    pub async fn give_up(self, id: MeetingId) -> Result<bool> {
        self.0
            .write("giving up on a meeting's notes", move |db| {
                let noted = db.execute(
                    "UPDATE meetings SET state = 'failed', draft_key = NULL, draft_restricted = NULL
                     WHERE id = ?1 AND state = 'writing'",
                    [id.get()],
                )?;
                Ok(noted > 0)
            })
            .await
    }

    /// The drafts of which the dashboard still has to hear that they get no notes.
    pub async fn abandoned(self) -> Result<Vec<AbandonedDraft>> {
        self.0
            .read("looking for drafts without notes", |db| {
                db.prepare_cached(
                    "SELECT id, organizer_id, draft_id, coalesce(ended_at, started_at), state = 'cancelled'
                     FROM meetings WHERE state IN ('failed', 'cancelled') AND draft_id IS NOT NULL
                     ORDER BY id",
                )?
                .query_map([], |row| {
                    Ok(AbandonedDraft {
                        meeting: MeetingId::new(row.get(0)?),
                        organizer: UserId::new(from_db(row.get(1)?)),
                        draft: row.get(2)?,
                        ended_at: from_ms(row.get(3)?)?,
                        was_deleted: row.get(4)?,
                    })
                })?
                .collect()
            })
            .await
    }

    /// Dobby has nothing more to do for an abandoned draft.
    pub async fn forget_draft(self, id: MeetingId) -> Result<()> {
        self.0
            .write("forgetting a meeting's draft", move |db| {
                db.execute(
                    "UPDATE meetings SET draft_id = NULL
                     WHERE id = ?1 AND state IN ('failed', 'cancelled')",
                    [id.get()],
                )
                .map(drop)
            })
            .await
    }

    /// Notes that the organizer hears that the dashboard is in the way. False if they did before.
    pub async fn hears_of_wait(self, id: MeetingId) -> Result<bool> {
        self.0
            .write("noting that a meeting's notes wait", move |db| {
                let noted = db.execute(
                    "UPDATE meetings SET heard_of_wait = 1 WHERE id = ?1 AND heard_of_wait = 0",
                    [id.get()],
                )?;
                Ok(noted > 0)
            })
            .await
    }

    /// Whose meetings lost their channel before they had a draft, until that was [`heard`](Self::heard).
    pub async fn must_hear(self) -> Result<Vec<(MeetingId, UserId)>> {
        self.0
            .read("looking for who has to hear of a deleted channel", |db| {
                db.prepare_cached(
                    "SELECT id, organizer_id FROM meetings WHERE must_hear ORDER BY id",
                )?
                .query_map([], |row| {
                    Ok((MeetingId::new(row.get(0)?), UserId::new(from_db(row.get(1)?))))
                })?
                .collect()
            })
            .await
    }

    pub async fn heard(self, id: MeetingId) -> Result<()> {
        self.0
            .write("noting who heard of a deleted channel", move |db| {
                db.execute("UPDATE meetings SET must_hear = 0 WHERE id = ?1", [id.get()]).map(drop)
            })
            .await
    }

    /// Keeps finished notes until they are sent, at most until `expires_at`. They replace earlier ones.
    pub async fn keep_notes(
        self,
        draft: &str,
        notes: UnsentNotes,
        expires_at: Timestamp,
    ) -> Result<()> {
        const KEEPING: &str = "keeping notes for the dashboard";
        let draft = draft.to_owned();
        let result = serde_json::to_string(&notes.result)
            .map_err(|error| Error::internal(KEEPING).caused_by(error))?;
        self.0
            .write(KEEPING, move |db| {
                db.execute(
                    "INSERT OR REPLACE INTO unsent_notes (draft_id, key, made_from, result, expires_at)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![draft, notes.key, notes.made_from, result, to_ms(expires_at)],
                )
                .map(drop)
            })
            .await
    }

    /// The finished notes for this draft, if they haven't expired.
    pub async fn unsent_notes(self, draft: &str, now: Timestamp) -> Result<Option<UnsentNotes>> {
        let draft = draft.to_owned();
        self.0
            .read("looking for unsent notes", move |db| {
                db.prepare_cached(
                    "SELECT key, made_from, result FROM unsent_notes
                     WHERE draft_id = ?1 AND expires_at > ?2",
                )?
                .query_row(params![draft, to_ms(now)], |row| {
                    let result: String = row.get(2)?;
                    let result = serde_json::from_str(&result).map_err(|error| {
                        let kind = rusqlite::types::Type::Text;
                        rusqlite::Error::FromSqlConversionFailure(2, kind, error.into())
                    })?;
                    Ok(UnsentNotes { key: row.get(0)?, made_from: row.get(1)?, result })
                })
                .optional()
            })
            .await
    }

    /// Deletes the finished notes for this draft, from the file too.
    pub async fn delete_notes(self, draft: &str) -> Result<()> {
        let draft = draft.to_owned();
        self.0
            .purge("deleting notes", Reindex::Soon, move |db| {
                db.execute("DELETE FROM unsent_notes WHERE draft_id = ?1", [draft]).map(drop)
            })
            .await
    }

    /// Deletes all that expired, whatever became of their meeting.
    pub async fn delete_expired_notes(self, now: Timestamp) -> Result<()> {
        const DELETING: &str = "deleting expired notes";
        let expired = self.0.read(DELETING, move |db| {
            db.prepare_cached("SELECT 1 FROM unsent_notes WHERE expires_at <= ?1")?
                .exists([to_ms(now)])
        });
        if !expired.await? {
            return Ok(());
        }
        self.0
            .purge(DELETING, Reindex::Soon, move |db| {
                db.execute("DELETE FROM unsent_notes WHERE expires_at <= ?1", [to_ms(now)])
                    .map(drop)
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

    /// Cancels what can't be read any more, also in the channel's threads, and deletes its finished notes.
    /// Their drafts are [`abandoned`](Self::abandoned) then, and without one the organizer has to
    /// [hear](Self::must_hear) of it.
    pub async fn channel_deleted(self, channel: ChannelId, now: Timestamp) -> Result<()> {
        self.0
            .purge("cancelling a deleted channel's meetings", Reindex::Soon, move |db| {
                db.execute(
                    "DELETE FROM unsent_notes WHERE draft_id IN (
                         SELECT draft_id FROM meetings
                         WHERE ?1 IN (channel_id, parent_id) AND state = 'writing')",
                    [to_db(channel.get())],
                )?;
                db.execute(
                    "UPDATE meetings SET state = 'cancelled', ended_at = coalesce(ended_at, ?2),
                         draft_key = NULL, draft_restricted = NULL,
                         must_hear = (state = 'writing' AND draft_id IS NULL)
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
        request: match (row.get(11)?, row.get(12)?) {
            (Some(key), Some(restricted)) => Some(DraftRequest { key, restricted }),
            _ => None,
        },
        draft: row.get(13)?,
    })
}

#[cfg(test)]
mod tests;
