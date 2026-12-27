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
mod tests {
    use super::*;
    use crate::testing::{at, store};

    async fn readable(store: &Store) -> [i64; 3] {
        store
            .read("counting", |db| {
                let count = |view: &str| {
                    db.query_row(&format!("SELECT count(*) FROM {view}"), [], |row| row.get(0))
                };
                Ok([
                    count("readable_messages")?,
                    count("readable_topics")?,
                    count("readable_decisions")?,
                ])
            })
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn a_change_hides_all_that_came_from_the_message_until_it_is_done() {
        let (store, _folder) = store();
        store
            .write("filling the test database", |db| {
                db.execute_batch(
                    "INSERT INTO messages (id, channel_id, parent_id, author_id, author_name,
                         content, content_hash, sent_at, expires_at)
                     VALUES (1, 2, 20, 3, 'Sam', 'a', x'00', 0, 1),
                         (5, 6, NULL, 3, 'Sam', 'b', x'00', 0, 1);
                     INSERT INTO topics (id, channel_id, parent_id, title, summary, first_message_at,
                         last_message_at, created_at) VALUES (1, 2, 20, 'a', 'a', 0, 1, 2);
                     INSERT INTO claims VALUES (1, 1, 'a');
                     INSERT INTO claim_sources VALUES (1, 1, x'00');
                     INSERT INTO decisions (id, channel_id, parent_id, subject, value, status, decided_at)
                     VALUES (1, 2, 20, 'a', 'a', 'decided', 1);
                     INSERT INTO decision_sources VALUES (1, 1, x'00');",
                )
            })
            .await
            .unwrap();
        assert_eq!(readable(&store).await, [2, 1, 1]);
        let place = MessageRef { channel: ChannelId::new(2), message: MessageId::new(1) };
        for change in [
            MessageChange::Edited(place),
            MessageChange::Deleted(place),
            MessageChange::ChannelDeleted(ChannelId::new(2)),
        ] {
            let pending = store.changes().begin(vec![change], at(0)).await.unwrap();
            assert_eq!(readable(&store).await, [1, 0, 0], "{change:?}");
            store.changes().done(&pending).await.unwrap();
            assert_eq!(readable(&store).await, [2, 1, 1]);
        }
        // The channel of a thread.
        let parent = MessageChange::ChannelDeleted(ChannelId::new(20));
        store.changes().begin(vec![parent], at(0)).await.unwrap();
        assert_eq!(readable(&store).await, [1, 0, 0]);
    }

    #[tokio::test]
    async fn an_unfinished_change_comes_back_later_and_later() {
        let (store, _folder) = store();
        let place = MessageRef { channel: ChannelId::new(2), message: MessageId::new(u64::MAX) };
        let change = MessageChange::Deleted(place);
        let begun = store.changes().begin(vec![change], at(0)).await.unwrap();
        let retry = async |seconds| store.changes().retry(at(seconds)).await.unwrap();
        assert_eq!(retry(59).await, None);
        assert_eq!(retry(60).await, Some(begun[0]));
        assert_eq!(retry(119).await, None);
        assert_eq!(retry(120).await, Some(begun[0]));
        assert_eq!(retry(359).await, None);
        assert_eq!(retry(360).await, Some(begun[0]));
        store.changes().done(&begun).await.unwrap();
        assert_eq!(retry(1_000_000).await, None);
    }
}
