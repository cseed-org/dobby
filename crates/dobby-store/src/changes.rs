//! Edits and deletions in Discord that are being handled. While one is listed here, the `readable_`
//! views leave out the message and everything made from it. It holds IDs only.

use crate::{Store, from_db, to_db, to_ms};
use dobby_core::{
    Result,
    ids::{ChannelId, MessageId},
    ports::discord::MessageRef,
};
use jiff::{SignedDuration, Timestamp};
use rusqlite::params;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MessageChange {
    Edited(MessageRef),
    Deleted(MessageRef),
    ChannelDeleted(ChannelId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PendingChange {
    id: i64,
    pub change: MessageChange,
}

#[derive(Clone, Copy)]
pub struct Changes<'a>(pub(crate) &'a Store);

impl Changes<'_> {
    /// Hides what the changes touch. Unless [`done`](Self::done) follows, they are due for another
    /// try in a minute.
    pub async fn begin(
        self,
        changes: Vec<MessageChange>,
        now: Timestamp,
    ) -> Result<Vec<PendingChange>> {
        let retry_at = to_ms(now + SignedDuration::from_mins(1));
        self.0
            .write("hiding a changed message", move |db| {
                let mut insert = db.prepare_cached(
                    "INSERT INTO message_changes (kind, channel_id, message_id, retry_at)
                     VALUES (?1, ?2, ?3, ?4)",
                )?;
                changes
                    .into_iter()
                    .map(|change| {
                        let (kind, channel, message) = match change {
                            MessageChange::Edited(at) => ("edited", at.channel, Some(at.message)),
                            MessageChange::Deleted(at) => ("deleted", at.channel, Some(at.message)),
                            MessageChange::ChannelDeleted(id) => ("channel_deleted", id, None),
                        };
                        let message = message.map(|id| to_db(id.get()));
                        let id = insert.insert(params![
                            kind,
                            to_db(channel.get()),
                            message,
                            retry_at
                        ])?;
                        Ok(PendingChange { id, change })
                    })
                    .collect()
            })
            .await
    }

    /// Every feature handled them.
    pub async fn done(self, changes: &[PendingChange]) -> Result<()> {
        let ids: Vec<i64> = changes.iter().map(|change| change.id).collect();
        self.0
            .write("finishing a changed message", move |db| {
                let mut delete = db.prepare_cached("DELETE FROM message_changes WHERE id = ?1")?;
                ids.iter().try_for_each(|id| delete.execute([id]).map(drop))
            })
            .await
    }

    /// The oldest change to try again, if any. The next try is 1, 4, 9… minutes later, then hourly;
    /// it never gives up, so the content stays hidden.
    pub async fn retry(self, now: Timestamp) -> Result<Option<PendingChange>> {
        let next = move |attempts: i64| {
            let minutes = attempts.saturating_add(1).saturating_pow(2).min(60);
            to_ms(now + SignedDuration::from_mins(minutes))
        };
        self.0
            .write("retrying a changed message", move |db| {
                let mut find = db.prepare_cached(
                    "SELECT id, kind, channel_id, message_id, attempts FROM message_changes
                     WHERE retry_at <= ?1 ORDER BY retry_at, id LIMIT 1",
                )?;
                let mut rows = find.query([to_ms(now)])?;
                let Some(row) = rows.next()? else { return Ok(None) };
                let (id, kind): (i64, String) = (row.get(0)?, row.get(1)?);
                let channel = ChannelId::new(from_db(row.get(2)?));
                let message = row.get::<_, Option<i64>>(3)?;
                let at =
                    message.map(|id| MessageRef { channel, message: MessageId::new(from_db(id)) });
                let attempts: i64 = row.get(4)?;
                let change = match (kind.as_str(), at) {
                    ("edited", Some(at)) => MessageChange::Edited(at),
                    ("deleted", Some(at)) => MessageChange::Deleted(at),
                    _ => MessageChange::ChannelDeleted(channel),
                };
                db.prepare_cached(
                    "UPDATE message_changes SET attempts = attempts + 1, retry_at = ?2
                     WHERE id = ?1",
                )?
                .execute([id, next(attempts)])?;
                Ok(Some(PendingChange { id, change }))
            })
            .await
    }
}

#[cfg(test)]
mod tests;
