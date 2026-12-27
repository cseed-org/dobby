//! What Dobby remembers for the dashboard's features: what it already told people, and the requests
//! that people are filling in.

use crate::{Reindex, Store, from_db, from_ms, to_db, to_ms};
use dobby_core::{
    Result, Sensitive,
    ids::{ChannelId, MessageId, UserId},
};
use jiff::Timestamp;
use rusqlite::{OptionalExtension, Row, params};

/// Marks a kind whose first list was noted with [`Notices::begin`]. No ID is empty.
const BEGUN: &str = "";

/// Each notice is a kind, such as `late`, the ID of what it is about, and the value last told.
#[derive(Clone, Copy)]
pub struct Notices<'a>(pub(crate) &'a Store);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub id: String,
    pub value: String,
    pub person: Option<UserId>,
}

impl Notices<'_> {
    /// Notes the value and returns whether it is new. Of several callers, one gets true: only that
    /// one tells people.
    pub async fn claim(
        self,
        kind: &'static str,
        id: &str,
        value: &str,
        person: Option<UserId>,
        now: Timestamp,
    ) -> Result<bool> {
        let (id, value) = (id.to_owned(), value.to_owned());
        self.0
            .write("noting what was told", move |db| {
                let changed = db.execute(
                    "INSERT INTO notices (kind, id, value, person_id, changed_at)
                     VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT (kind, id) DO UPDATE SET value = excluded.value,
                         person_id = excluded.person_id, changed_at = excluded.changed_at
                     WHERE value <> excluded.value",
                    params![kind, id, value, person.map(|id| to_db(id.get())), to_ms(now)],
                )?;
                Ok(changed > 0)
            })
            .await
    }

    /// For when telling people certainly failed.
    pub async fn release(self, kind: &'static str, id: &str) -> Result<()> {
        let id = id.to_owned();
        self.0
            .write("noting what was not told", move |db| {
                db.execute("DELETE FROM notices WHERE kind = ?1 AND id = ?2", [kind, &id]).map(drop)
            })
            .await
    }

    /// The first time for a kind, notes everything that is there already, so that nobody hears about
    /// it, and returns true. Later it does nothing.
    pub async fn begin(
        self,
        kind: &'static str,
        known: Vec<String>,
        now: Timestamp,
    ) -> Result<bool> {
        self.0
            .write("noting what is there already", move |db| {
                let mut add = db.prepare(
                    "INSERT OR IGNORE INTO notices (kind, id, value, changed_at)
                     VALUES (?1, ?2, '', ?3)",
                )?;
                if add.execute(params![kind, BEGUN, to_ms(now)])? == 0 {
                    return Ok(false);
                }
                for id in known {
                    add.execute(params![kind, id, to_ms(now)])?;
                }
                Ok(true)
            })
            .await
    }

    pub async fn get(self, kind: &'static str, id: &str) -> Result<Option<Notice>> {
        let id = id.to_owned();
        self.0
            .read("reading what was told", move |db| {
                db.query_row(
                    "SELECT id, value, person_id FROM notices WHERE kind = ?1 AND id = ?2",
                    [kind, &id],
                    notice,
                )
                .optional()
            })
            .await
    }

    pub async fn all(self, kind: &'static str) -> Result<Vec<Notice>> {
        self.0
            .read("reading what was told", move |db| {
                db.prepare(
                    "SELECT id, value, person_id FROM notices WHERE kind = ?1 AND id <> ?2
                     ORDER BY changed_at, id",
                )?
                .query_map([kind, BEGUN], notice)?
                .collect()
            })
            .await
    }
}

fn notice(row: &Row<'_>) -> rusqlite::Result<Notice> {
    let person: Option<i64> = row.get(2)?;
    let person = person.map(|id| UserId::new(from_db(id)));
    Ok(Notice { id: row.get(0)?, value: row.get(1)?, person })
}

#[derive(Clone, Copy)]
pub struct OpenRequests<'a>(pub(crate) &'a Store);

/// `Debug` hides the content.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenRequest {
    pub person: UserId,
    pub channel: ChannelId,
    pub last_message: MessageId,
    pub updated_at: Timestamp,
    /// JSON.
    pub content: Sensitive,
    /// Another one for each change, also when a later request replaces this one.
    version: i64,
}

impl OpenRequests<'_> {
    /// Replaces the one this person had. `after` is the message with the first question.
    pub async fn start(
        self,
        person: UserId,
        channel: ChannelId,
        after: MessageId,
        content: String,
        now: Timestamp,
    ) -> Result<()> {
        self.0
            .write("starting a request", move |db| {
                db.execute(
                    "INSERT INTO open_requests
                         (person_id, channel_id, last_message_id, version, content, updated_at)
                     VALUES (?1, ?2, ?3, ?5, ?4, ?5)
                     ON CONFLICT (person_id) DO UPDATE SET channel_id = excluded.channel_id,
                         last_message_id = excluded.last_message_id, content = excluded.content,
                         updated_at = excluded.updated_at,
                         version = max(version + 1, excluded.version)",
                    params![
                        to_db(person.get()),
                        to_db(channel.get()),
                        to_db(after.get()),
                        content,
                        to_ms(now)
                    ],
                )
                .map(drop)
            })
            .await
    }

    pub async fn get(self, person: UserId) -> Result<Option<OpenRequest>> {
        self.0
            .read("reading a request", move |db| {
                db.query_row(
                    "SELECT channel_id, last_message_id, updated_at, content, version
                     FROM open_requests WHERE person_id = ?1",
                    [to_db(person.get())],
                    |row| {
                        Ok(OpenRequest {
                            person,
                            channel: ChannelId::new(from_db(row.get(0)?)),
                            last_message: MessageId::new(from_db(row.get(1)?)),
                            updated_at: from_ms(row.get(2)?)?,
                            content: row.get::<_, String>(3)?.into(),
                            version: row.get(4)?,
                        })
                    },
                )
                .optional()
            })
            .await
    }

    /// Saves the next step, if the request is still as it was read. False means that another message
    /// was faster: read it again.
    pub async fn advance(
        self,
        from: &OpenRequest,
        last_message: MessageId,
        content: String,
        now: Timestamp,
    ) -> Result<bool> {
        let (person, version) = (to_db(from.person.get()), from.version);
        self.0
            .write("saving a request's step", move |db| {
                let changed = db.execute(
                    "UPDATE open_requests SET last_message_id = ?3, content = ?4, updated_at = ?5,
                         version = version + 1
                     WHERE person_id = ?1 AND version = ?2",
                    params![person, version, to_db(last_message.get()), content, to_ms(now)],
                )?;
                Ok(changed > 0)
            })
            .await
    }

    /// Removes it, if it is still as it was read. Of several callers, one gets true.
    pub async fn close(self, request: &OpenRequest) -> Result<bool> {
        let (person, version) = (to_db(request.person.get()), request.version);
        self.0
            .write("closing a request", move |db| {
                let closed = db.execute(
                    "DELETE FROM open_requests WHERE person_id = ?1 AND version = ?2",
                    [person, version],
                )?;
                Ok(closed > 0)
            })
            .await
    }

    /// Removes those that nobody touched since then, and every copy of closed ones.
    pub async fn forget(self, before: Timestamp) -> Result<usize> {
        self.0
            .purge("forgetting old requests", Reindex::Soon, move |db| {
                db.execute("DELETE FROM open_requests WHERE updated_at < ?1", [to_ms(before)])
            })
            .await
    }
}

#[cfg(test)]
mod tests;
