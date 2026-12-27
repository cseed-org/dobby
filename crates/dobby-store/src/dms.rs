//! Which Discord thread belongs to which Instagram conversation, and how far it was passed on.

use crate::{Store, from_db, from_ms, to_db, to_ms};
use dobby_core::{Result, ids::ChannelId};
use jiff::{SignedDuration, Timestamp};
use rusqlite::{OptionalExtension, Row, params};

/// Conversations nobody wrote in for this long are forgotten.
const KEEP: SignedDuration = SignedDuration::from_hours(24 * 90);
/// Longer than an approved action may take. Then whoever was sending has stopped.
const ANSWERING: SignedDuration = SignedDuration::from_mins(3);
/// What [`DmBacklog`] looks back on.
const LATELY: SignedDuration = SignedDuration::from_hours(1);
/// How many that wait are read at once.
const WAITING: u32 = 100;
/// Failures in a row that cost nobody their place. After them it is the conversation that is the
/// problem, and it may not hold up the others.
const FORGIVEN: u32 = 2;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DmConversation {
    pub last_message: Option<String>,
    pub last_message_at: Timestamp,
    pub changed_at: Timestamp,
    pub open_thread: Option<ChannelId>,
}

/// A conversation that was not passed on yet, or not completely.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WaitingDm {
    pub conversation: String,
    pub changed_at: Timestamp,
    /// An open one.
    pub has_thread: bool,
}

/// The last hour of the relay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DmBacklog {
    /// New threads.
    pub opened: u32,
    /// Conversations without an open thread that wait for one. Not only of the last hour.
    pub waiting: u32,
    /// Something waits for a thread, and the channel was not told since it does.
    pub is_untold: bool,
    /// The channel was told that something waits.
    pub was_told: bool,
    /// The channel was told that there was more news than Dobby can list.
    pub was_told_of_missing: bool,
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

    /// Lets a conversation wait until it is passed on. One that waits already keeps its turn.
    pub async fn wait(
        self,
        conversation: &str,
        changed_at: Timestamp,
        now: Timestamp,
    ) -> Result<()> {
        let conversation = conversation.to_owned();
        self.0
            .write("letting an Instagram conversation wait", move |db| {
                db.execute(
                    "INSERT INTO dm_conversations (id, last_message_at, changed_at, waiting_since)
                     VALUES (?1, 0, ?2, ?3)
                     ON CONFLICT (id) DO UPDATE SET changed_at = excluded.changed_at,
                         waiting_since = coalesce(waiting_since, excluded.waiting_since)",
                    params![conversation, to_ms(changed_at), to_ms(now)],
                )?;
                Ok(())
            })
            .await
    }

    /// Notes that it could not be passed on. If that goes on, the others that wait go first.
    pub async fn wait_again(self, conversation: &str, now: Timestamp) -> Result<()> {
        let conversation = conversation.to_owned();
        self.0
            .write("letting an Instagram conversation wait again", move |db| {
                db.execute(
                    "UPDATE dm_conversations SET failures = failures + 1,
                         waiting_since = iif(failures >= ?3, ?2, waiting_since)
                     WHERE id = ?1 AND waiting_since IS NOT NULL",
                    params![conversation, to_ms(now), FORGIVEN],
                )?;
                Ok(())
            })
            .await
    }

    /// What waits: first what has an open thread, unless it keeps failing, then what has waited
    /// longest. What has none only if there is room for new ones.
    pub async fn waiting(self, has_room: bool) -> Result<Vec<WaitingDm>> {
        self.0
            .read("reading the Instagram conversations that wait", move |db| {
                db.prepare_cached(
                    "SELECT id, changed_at,
                            EXISTS (SELECT 1 FROM dm_threads
                                    WHERE conversation = c.id AND closed_at IS NULL) AS has_thread
                     FROM dm_conversations c
                     WHERE waiting_since IS NOT NULL AND (has_thread OR ?2)
                     ORDER BY has_thread AND failures <= ?3 DESC, waiting_since, changed_at, id
                     LIMIT ?1",
                )?
                .query_map(params![WAITING, has_room, FORGIVEN], |row| {
                    Ok(WaitingDm {
                        conversation: row.get(0)?,
                        changed_at: from_ms(row.get(1)?)?,
                        has_thread: row.get(2)?,
                    })
                })?
                .collect()
            })
            .await
    }

    pub async fn backlog(self, now: Timestamp) -> Result<DmBacklog> {
        self.0
            .read("counting new Instagram threads", move |db| {
                // Up to now, so that a clock that was set back does not stop the relay.
                db.prepare_cached(
                    "SELECT (SELECT count(*) FROM dm_threads WHERE opened_at > ?1 AND opened_at <= ?2),
                            count(*), coalesce(max(waiting_since > coalesce(told_at, -1)), 0),
                            EXISTS (SELECT 1 FROM dm_conversations
                                    WHERE told_at > ?1 AND told_at <= ?2),
                            EXISTS (SELECT 1 FROM dm_conversations
                                    WHERE told_of_missing_at > ?1 AND told_of_missing_at <= ?2)
                     FROM dm_conversations c
                     WHERE waiting_since IS NOT NULL AND NOT EXISTS
                         (SELECT 1 FROM dm_threads WHERE conversation = c.id AND closed_at IS NULL)",
                )?
                .query_row([to_ms(now - LATELY), to_ms(now)], |row| {
                    Ok(DmBacklog {
                        opened: row.get(0)?,
                        waiting: row.get(1)?,
                        is_untold: row.get(2)?,
                        was_told: row.get(3)?,
                        was_told_of_missing: row.get(4)?,
                    })
                })
            })
            .await
    }

    /// Notes that the channel knows of everything that waits now.
    pub async fn told(self, now: Timestamp) -> Result<()> {
        self.0
            .write("noting what was said about Instagram", move |db| {
                db.execute(
                    "UPDATE dm_conversations SET told_at = ?1 WHERE waiting_since IS NOT NULL",
                    [to_ms(now)],
                )?;
                Ok(())
            })
            .await
    }

    /// Notes that the channel knows that there was more news than Dobby can list.
    pub async fn told_of_missing(self, now: Timestamp) -> Result<()> {
        self.0
            .write("noting what was said about missing Instagram messages", move |db| {
                db.execute(
                    "UPDATE dm_conversations SET told_of_missing_at = ?1
                     WHERE waiting_since IS NOT NULL",
                    [to_ms(now)],
                )?;
                Ok(())
            })
            .await
    }

    /// Remembers that the conversation was read as it was at `changed_at`, so it waits no longer.
    pub async fn read_up_to(self, conversation: &str, changed_at: Timestamp) -> Result<()> {
        let conversation = conversation.to_owned();
        self.0
            .write("noting an Instagram conversation", move |db| {
                db.execute(
                    "INSERT INTO dm_conversations (id, last_message_at, changed_at)
                     VALUES (?1, 0, ?2)
                     ON CONFLICT (id) DO UPDATE SET changed_at = excluded.changed_at,
                         waiting_since = NULL, failures = 0",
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
                    "INSERT INTO dm_threads (thread, conversation, opened_at) VALUES (?1, ?2, ?3)",
                    params![to_db(thread.get()), conversation, to_ms(now)],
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
    async fn what_waits_keeps_its_turn_until_it_was_read() {
        let (store, _folder) = store();
        let dms = store.dms();
        let ids = async || -> Vec<String> {
            dms.waiting(true).await.unwrap().into_iter().map(|dm| dm.conversation).collect()
        };
        dms.wait("c1", at(1), at(10)).await.unwrap();
        dms.wait("c2", at(2), at(11)).await.unwrap();
        dms.wait("c1", at(20), at(20)).await.unwrap();
        assert_eq!(ids().await, ["c1", "c2"], "writing again costs nobody their turn");
        for _ in 0..2 {
            dms.wait_again("c1", at(21)).await.unwrap();
        }
        assert_eq!(ids().await, ["c1", "c2"], "a failure or two costs nobody their turn");
        dms.wait_again("c1", at(21)).await.unwrap();
        assert_eq!(ids().await, ["c2", "c1"]);
        // It got its thread, but not all of its messages yet.
        dms.open_thread("c1", THREAD, at(22)).await.unwrap();
        assert_eq!(ids().await, ["c2", "c1"], "one that keeps failing holds up nobody");
        let with_thread = dms.waiting(false).await.unwrap();
        assert_eq!(with_thread.len(), 1);
        assert!(with_thread[0].has_thread && with_thread[0].conversation == "c1");
        dms.read_up_to("c1", at(20)).await.unwrap();
        dms.wait("c1", at(20), at(22)).await.unwrap();
        assert_eq!(ids().await, ["c1", "c2"], "it goes on, and its failures are forgotten");
        dms.close_thread(THREAD, None, at(22)).await.unwrap();
        assert_eq!(ids().await, ["c2", "c1"], "without an open thread it waits like a new one");
        dms.read_up_to("c1", at(20)).await.unwrap();
        dms.wait_again("c1", at(23)).await.unwrap();
        assert_eq!(ids().await, ["c2"]);
        let known = dms.conversation("c1").await.unwrap().unwrap();
        assert_eq!((known.open_thread, known.changed_at), (None, at(20)));
    }

    #[tokio::test]
    async fn the_backlog_counts_new_threads_and_knows_what_was_told() {
        const HOUR: i64 = 60 * 60;
        let (store, _folder) = store();
        let dms = store.dms();
        let backlog = async |seconds| {
            let DmBacklog { opened, waiting, is_untold, was_told, .. } =
                dms.backlog(at(seconds)).await.unwrap();
            (opened, waiting, is_untold, was_told)
        };
        assert_eq!(backlog(0).await, (0, 0, false, false));
        dms.open_thread("c1", THREAD, at(1)).await.unwrap();
        dms.open_thread("c1", ChannelId::new(71), at(2)).await.unwrap();
        dms.wait("c1", at(3), at(3)).await.unwrap();
        assert_eq!(backlog(3).await, (2, 0, false, false), "one with a thread waits for none");
        dms.wait("c2", at(3), at(3)).await.unwrap();
        assert_eq!(backlog(3).await, (2, 1, true, false));
        dms.told(at(4)).await.unwrap();
        assert_eq!(backlog(5).await, (2, 1, false, true));
        dms.wait("c3", at(6), at(6)).await.unwrap();
        assert_eq!(backlog(6).await, (2, 2, true, true));
        assert_eq!(backlog(4 + HOUR).await, (0, 2, true, false));
        assert_eq!(backlog(0).await, (0, 2, true, false), "the clock was set back");

        let of_missing =
            async |seconds| dms.backlog(at(seconds)).await.unwrap().was_told_of_missing;
        assert!(!of_missing(6).await, "the two have an hour each");
        dms.told_of_missing(at(7)).await.unwrap();
        assert!(of_missing(8).await && !of_missing(7 + HOUR).await);
        assert_eq!(backlog(8).await, (2, 2, true, true));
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
