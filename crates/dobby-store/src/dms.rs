//! Which Discord thread belongs to which Instagram conversation, and how far it was passed on.

use crate::{Store, from_db, from_ms, to_db, to_ms};
use dobby_core::{Result, ids::ChannelId};
use jiff::{SignedDuration, Timestamp};
use rusqlite::{OptionalExtension, Row, params};

/// Conversations nobody wrote in for this long are forgotten.
const KEEP: SignedDuration = SignedDuration::from_hours(24 * 90);
/// Longer than an approved action may take. Then whoever was sending has stopped.
const ANSWERING: SignedDuration = SignedDuration::from_mins(3);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DmConversation {
    pub last_message: Option<String>,
    pub last_message_at: Timestamp,
    pub changed_at: Timestamp,
    pub open_thread: Option<ChannelId>,
}

/// A message that was handled.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SeenDm {
    pub conversation: String,
    pub message: String,
    pub at: Timestamp,
    /// Who wrote it, unless it was the club.
    pub from: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DmThread {
    pub is_open: bool,
    /// `None` once the conversation is forgotten.
    pub conversation: Option<String>,
    pub participant: Option<String>,
    pub last_message: Option<String>,
    pub last_inbound_at: Option<Timestamp>,
}

#[derive(Clone, Copy)]
pub struct Dms<'a>(pub(crate) &'a Store);

impl Dms<'_> {
    pub async fn conversation(self, id: &str) -> Result<Option<DmConversation>> {
        let id = id.to_owned();
        self.0
            .read("reading an Instagram conversation", move |db| {
                db.query_row(
                    "SELECT last_message, last_message_at, changed_at,
                            (SELECT thread FROM dm_threads
                             WHERE conversation = dm_conversations.id AND closed_at IS NULL)
                     FROM dm_conversations WHERE id = ?1",
                    [id],
                    |row| {
                        Ok(DmConversation {
                            last_message: row.get(0)?,
                            last_message_at: from_ms(row.get(1)?)?,
                            changed_at: from_ms(row.get(2)?)?,
                            open_thread: row
                                .get::<_, Option<i64>>(3)?
                                .map(|id| ChannelId::new(from_db(id))),
                        })
                    },
                )
                .optional()
            })
            .await
    }

    /// Remembers that everything up to this message was handled.
    pub async fn seen(self, dm: SeenDm) -> Result<()> {
        self.0
            .write("noting an Instagram message", move |db| {
                let (at, inbound) = (to_ms(dm.at), dm.from.as_ref().map(|_| to_ms(dm.at)));
                db.execute(
                    "INSERT INTO dm_conversations
                         (id, participant, last_message, last_message_at, last_inbound_at, changed_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, 0)
                     ON CONFLICT (id) DO UPDATE SET
                         participant = coalesce(excluded.participant, participant),
                         last_message = excluded.last_message,
                         last_message_at = excluded.last_message_at,
                         last_inbound_at = coalesce(excluded.last_inbound_at, last_inbound_at)",
                    params![dm.conversation, dm.from, dm.message, at, inbound],
                )?;
                Ok(())
            })
            .await
    }

    /// Remembers that the conversation was read as it was at `changed_at`.
    pub async fn read_up_to(self, conversation: &str, changed_at: Timestamp) -> Result<()> {
        let conversation = conversation.to_owned();
        self.0
            .write("noting an Instagram conversation", move |db| {
                db.execute(
                    "INSERT INTO dm_conversations (id, last_message_at, changed_at)
                     VALUES (?1, 0, ?2)
                     ON CONFLICT (id) DO UPDATE SET changed_at = excluded.changed_at",
                    params![conversation, to_ms(changed_at)],
                )?;
                Ok(())
            })
            .await
    }

    /// Notes a new thread, in place of the conversation's open one if that is gone.
    pub async fn open_thread(
        self,
        conversation: &str,
        thread: ChannelId,
        now: Timestamp,
    ) -> Result<()> {
        let conversation = conversation.to_owned();
        self.0
            .write("noting an Instagram thread", move |db| {
                db.execute(
                    "INSERT INTO dm_conversations (id, last_message_at, changed_at)
                     VALUES (?1, 0, 0) ON CONFLICT DO NOTHING",
                    [&conversation],
                )?;
                db.execute(
                    "UPDATE dm_threads SET closed_at = ?2
                     WHERE conversation = ?1 AND closed_at IS NULL",
                    params![conversation, to_ms(now)],
                )?;
                db.execute(
                    "INSERT INTO dm_threads (thread, conversation) VALUES (?1, ?2)",
                    params![to_db(thread.get()), conversation],
                )?;
                Ok(())
            })
            .await
    }

    pub async fn thread(self, thread: ChannelId) -> Result<Option<DmThread>> {
        self.0
            .read("reading an Instagram thread", move |db| {
                db.prepare_cached(
                    "SELECT closed_at IS NULL, c.id, participant, last_message, last_inbound_at
                     FROM dm_threads t LEFT JOIN dm_conversations c ON c.id = t.conversation
                     WHERE thread = ?1",
                )?
                .query_row([to_db(thread.get())], dm_thread)
                .optional()
            })
            .await
    }

    /// Closes the thread. Returns whether it was open. With `last_message`, only if the other
    /// person or the club wrote nothing after that.
    pub async fn close_thread(
        self,
        thread: ChannelId,
        last_message: Option<String>,
        now: Timestamp,
    ) -> Result<bool> {
        self.0
            .write("closing an Instagram thread", move |db| {
                let closed = db.execute(
                    "UPDATE dm_threads SET closed_at = ?2, answering_at = NULL
                     WHERE thread = ?1 AND closed_at IS NULL AND (?3 IS NULL OR EXISTS (
                         SELECT 1 FROM dm_conversations c
                         WHERE c.id = conversation AND c.last_message = ?3))",
                    params![to_db(thread.get()), to_ms(now), last_message],
                )?;
                Ok(closed == 1)
            })
            .await
    }

    /// Reserves the open thread for one answer. False if it is closed or someone else is sending.
    pub async fn begin_answer(self, thread: ChannelId, now: Timestamp) -> Result<bool> {
        self.0
            .write("starting an Instagram answer", move |db| {
                let begun = db.execute(
                    "UPDATE dm_threads SET answering_at = ?2
                     WHERE thread = ?1 AND closed_at IS NULL
                         AND (answering_at IS NULL OR answering_at < ?3)",
                    params![to_db(thread.get()), to_ms(now), to_ms(now - ANSWERING)],
                )?;
                Ok(begun == 1)
            })
            .await
    }

    /// Lets others answer again.
    pub async fn end_answer(self, thread: ChannelId) -> Result<()> {
        self.0
            .write("ending an Instagram answer", move |db| {
                db.execute(
                    "UPDATE dm_threads SET answering_at = NULL WHERE thread = ?1",
                    [to_db(thread.get())],
                )?;
                Ok(())
            })
            .await
    }

    /// Forgets old conversations. Their messages are not passed on again: see
    /// [`oldest_known`](Self::oldest_known).
    pub async fn tidy(self, now: Timestamp) -> Result<()> {
        self.0
            .write("forgetting old Instagram conversations", move |db| {
                db.execute(
                    "UPDATE dm_threads SET closed_at = ?2 WHERE closed_at IS NULL AND conversation IN
                         (SELECT id FROM dm_conversations
                          WHERE max(last_message_at, changed_at) < ?1)",
                    params![to_ms(now - KEEP), to_ms(now)],
                )?;
                db.execute(
                    "DELETE FROM dm_conversations WHERE max(last_message_at, changed_at) < ?1",
                    [to_ms(now - KEEP)],
                )?;
                Ok(())
            })
            .await
    }

    /// A conversation that is not known and older than this may be a forgotten one.
    pub fn oldest_known(self, now: Timestamp) -> Timestamp {
        now - KEEP
    }
}

fn dm_thread(row: &Row<'_>) -> rusqlite::Result<DmThread> {
    Ok(DmThread {
        is_open: row.get(0)?,
        conversation: row.get(1)?,
        participant: row.get(2)?,
        last_message: row.get(3)?,
        last_inbound_at: row.get::<_, Option<i64>>(4)?.map(from_ms).transpose()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{at, store};

    const THREAD: ChannelId = ChannelId::new(70);

    fn dm(message: &str, seconds: i64, from: Option<&str>) -> SeenDm {
        SeenDm {
            conversation: "c1".into(),
            message: message.into(),
            at: at(seconds),
            from: from.map(str::to_owned),
        }
    }

    #[tokio::test]
    async fn our_own_message_moves_the_place_but_not_who_wrote_last() {
        let (store, _folder) = store();
        let dms = store.dms();
        assert_eq!(dms.conversation("c1").await.unwrap(), None);
        dms.open_thread("c1", THREAD, at(1)).await.unwrap();
        dms.seen(dm("m1", 10, Some("p1"))).await.unwrap();
        dms.seen(dm("m2", 20, None)).await.unwrap();
        dms.read_up_to("c1", at(21)).await.unwrap();
        let known = dms.conversation("c1").await.unwrap().unwrap();
        assert_eq!((known.last_message.as_deref(), known.last_message_at), (Some("m2"), at(20)));
        assert_eq!((known.changed_at, known.open_thread), (at(21), Some(THREAD)));
        let thread = dms.thread(THREAD).await.unwrap().unwrap();
        assert_eq!(thread.participant.as_deref(), Some("p1"));
        assert_eq!(thread.last_inbound_at, Some(at(10)));
        assert_eq!(dms.thread(ChannelId::new(71)).await.unwrap(), None);
    }

    #[tokio::test]
    async fn one_answer_at_a_time_and_a_newer_message_keeps_the_thread_open() {
        let (store, _folder) = store();
        let dms = store.dms();
        dms.open_thread("c1", THREAD, at(1)).await.unwrap();
        dms.seen(dm("m1", 10, Some("p1"))).await.unwrap();
        assert!(dms.begin_answer(THREAD, at(20)).await.unwrap());
        assert!(!dms.begin_answer(THREAD, at(21)).await.unwrap());
        // Dobby stopped while sending.
        assert!(dms.begin_answer(THREAD, at(20 + 181)).await.unwrap());
        dms.end_answer(THREAD).await.unwrap();
        assert!(dms.begin_answer(THREAD, at(202)).await.unwrap());

        dms.seen(dm("m2", 203, Some("p1"))).await.unwrap();
        assert!(!dms.close_thread(THREAD, Some("m1".into()), at(204)).await.unwrap());
        assert!(dms.close_thread(THREAD, Some("m2".into()), at(204)).await.unwrap());
        assert!(!dms.close_thread(THREAD, None, at(205)).await.unwrap(), "it is closed");
        assert!(!dms.begin_answer(THREAD, at(500)).await.unwrap());
        assert!(!dms.thread(THREAD).await.unwrap().unwrap().is_open);
        assert_eq!(dms.conversation("c1").await.unwrap().unwrap().open_thread, None);
    }

    #[tokio::test]
    async fn an_old_conversation_is_forgotten_and_its_thread_is_not() {
        let (store, _folder) = store();
        let dms = store.dms();
        dms.open_thread("c1", THREAD, at(1)).await.unwrap();
        dms.seen(dm("m1", 10, Some("p1"))).await.unwrap();
        dms.open_thread("c1", ChannelId::new(71), at(11)).await.unwrap();
        assert!(!dms.thread(THREAD).await.unwrap().unwrap().is_open, "only one is open");
        let day = 24 * 60 * 60;
        dms.tidy(at(80 * day)).await.unwrap();
        assert!(dms.conversation("c1").await.unwrap().is_some());
        dms.tidy(at(91 * day)).await.unwrap();
        assert_eq!(dms.conversation("c1").await.unwrap(), None);
        let thread = dms.thread(ChannelId::new(71)).await.unwrap().unwrap();
        assert_eq!((thread.is_open, thread.conversation, thread.participant), (false, None, None));
    }
}
