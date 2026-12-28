//! Dobby's SQLite database: its migrations and all of its SQL.
//!
//! One thread writes, in `BEGIN IMMEDIATE` transactions; two read. Callers use the typed methods of
//! each area, such as [`Store::jobs`]. A new area is a module here with its own handle.

mod actions;
mod audit;
mod backup;
mod changes;
mod channels;
mod connection;
mod connector_health;
mod dashboard;
mod decisions;
mod digests;
mod dms;
mod health;
mod jobs;
pub mod meetings;
mod messages;
mod migrations;
pub mod recordings;
mod restore;
mod search;
mod settings;
mod sign_in;
mod summary_requests;
pub mod tasks;
#[cfg(test)]
mod testing;
mod topics;

pub use actions::{ActionRecord, Actions, Approval, ClaimedAction, Nonce, ProposedAction};
pub use audit::{Audit, AuditEntry, AuditFilter, AuditPage};
pub use backup::RESTORED_AT;
pub use changes::{Changes, MessageChange, PendingChange};
pub use channels::Channels;
pub use connector_health::{ConnectorHealth, HealthHour};
pub use dashboard::{Notice, Notices, OpenRequest, OpenRequests};
pub use decisions::{Decision, DecisionStatus, Decisions};
pub use digests::{DigestEnd, Digests, LastDigest};
pub use dms::{DmBacklog, DmConversation, DmThread, Dms, SeenDm, WaitingDm};
pub use jobs::{ClaimedJob, JobNames, JobOutcome, Jobs, LeaseOwner, NewJob};
pub use messages::{
    Expired, Fingerprint, KnownMessage, MESSAGES_KEPT, Messages, Quiet, StoredMessage, Unsummarized,
};
pub use restore::{Checked, Restore};
pub use search::SearchWords;
pub use settings::{Setting, SettingChange, Settings};
pub use sign_in::{NewSession, Session, SignIn, TokenHash};
pub use summary_requests::{RequestCount, SummaryRequests};
pub use topics::{Claim, NewClaim, NewDecision, NewTopic, Topic, Topics};

use connection::Worker;
use dobby_core::{Error, Result, ids::MessageId, visibility::VisibleChannels};
use jiff::Timestamp;
use rusqlite::{Connection, Transaction, TransactionBehavior};
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

/// A handle on the open database. Clones share its threads; they end with the last one.
#[derive(Clone)]
pub struct Store(Arc<Threads>);

struct Threads {
    writer: Worker,
    readers: [Worker; 2],
    next_reader: AtomicUsize,
    /// Words of something deleted may still be in a search index.
    has_leftovers: AtomicBool,
    health: health::Health,
    #[cfg(feature = "testing")]
    failures: std::sync::atomic::AtomicU32,
}

/// When [`Store::purge`] makes the search indexes again, which reads everything that is kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reindex {
    /// For large and rare deletions: a forgotten channel.
    Now,
    /// With the next [`Store::sweep`]. For what comes often: edits, single deletions, which can be many
    /// at a time, and what is 90 days old.
    Soon,
}

impl Store {
    /// Opens the file, creating it if needed, and brings its schema up to date. Blocks briefly:
    /// call it at startup.
    pub fn open(path: &Path) -> Result<Self> {
        let mut writer = connection::open_writer(path)?;
        migrations::apply(&mut writer)?;
        // A crash in the middle of `purge` can leave removed words in the log.
        if !empty_log(&writer).context("opening the database")? {
            // Something still reads the file, such as `dobby backup`. The first sweep tries again.
            tracing::warn!("deleted words may stay in the database's log for some minutes");
        }
        let readers = [connection::open_reader(path)?, connection::open_reader(path)?];
        let [first, second] = readers;
        Ok(Self(Arc::new(Threads {
            writer: Worker::start("store-writer", writer)?,
            readers: [
                Worker::start("store-reader-1", first)?,
                Worker::start("store-reader-2", second)?,
            ],
            next_reader: 0.into(),
            has_leftovers: true.into(),
            health: health::Health::default(),
            #[cfg(feature = "testing")]
            failures: 0.into(),
        })))
    }

    pub fn settings(&self) -> Settings<'_> {
        Settings(self)
    }

    pub fn sign_in(&self) -> SignIn<'_> {
        SignIn(self)
    }

    pub fn jobs(&self) -> Jobs<'_> {
        Jobs(self)
    }

    pub fn actions(&self) -> Actions<'_> {
        Actions(self)
    }

    pub fn channels(&self) -> Channels<'_> {
        Channels(self)
    }

    pub fn changes(&self) -> Changes<'_> {
        Changes(self)
    }

    pub fn messages(&self) -> Messages<'_> {
        Messages(self)
    }

    pub fn summary_requests(&self) -> SummaryRequests<'_> {
        SummaryRequests(self)
    }

    pub fn topics(&self) -> Topics<'_> {
        Topics(self)
    }

    pub fn decisions(&self) -> Decisions<'_> {
        Decisions(self)
    }

    pub fn notices(&self) -> Notices<'_> {
        Notices(self)
    }

    pub fn open_requests(&self) -> OpenRequests<'_> {
        OpenRequests(self)
    }

    pub fn tasks(&self) -> tasks::Tasks<'_> {
        tasks::Tasks(self)
    }

    pub fn digests(&self) -> Digests<'_> {
        Digests(self)
    }

    pub fn meetings(&self) -> meetings::Meetings<'_> {
        meetings::Meetings(self)
    }

    pub fn recordings(&self) -> recordings::Recordings<'_> {
        recordings::Recordings(self)
    }

    pub fn audit(&self) -> Audit<'_> {
        Audit(self)
    }

    pub fn connector_health(&self) -> ConnectorHealth<'_> {
        ConnectorHealth(self)
    }

    pub fn dms(&self) -> Dms<'_> {
        Dms(self)
    }

    /// Fails when the database no longer answers. For the readiness check.
    pub async fn ping(&self) -> Result<()> {
        self.write("checking the database", |_| Ok(())).await?;
        self.read("checking the database", |db| db.query_row("SELECT 1", [], |_| Ok(()))).await
    }

    /// False from when the file could not be read or written, for example on a full disk, until that
    /// works again. It only looks at what was done anyway.
    pub fn works(&self) -> bool {
        self.0.health.works()
    }

    /// Makes the next writes fail, as on a full disk.
    #[cfg(feature = "testing")]
    pub fn fail_writes(&self, times: u32) {
        self.0.failures.store(times, std::sync::atomic::Ordering::SeqCst);
    }

    /// A task that came from these messages of a channel or thread.
    #[cfg(feature = "testing")]
    pub async fn add_task_from(
        &self,
        channel: dobby_core::ids::ChannelId,
        messages: Vec<MessageId>,
    ) -> Result<()> {
        self.write("adding a test's task", move |db| {
            db.execute(
                "INSERT INTO tasks (title, created_by, owner_id, state, channel_id, created_at,
                     updated_at) VALUES ('chairs', 1, 1, 'accepted', ?1, 0, 0)",
                [to_db(channel.get())],
            )?;
            let task = db.last_insert_rowid();
            let mut add = db.prepare("INSERT INTO task_sources VALUES (?1, ?2, x'00')")?;
            messages.iter().try_for_each(|id| add.execute([task, to_db(id.get())]).map(drop))
        })
        .await
    }

    /// Leaves words such as `quokka1` of deleted messages in the search index, as a crash right after
    /// a deletion does. The other half of the messages, with `marigold`, stays.
    #[cfg(feature = "testing")]
    pub async fn leave_deleted_words(&self) -> Result<()> {
        self.talk().await?;
        self.sweep().await?;
        self.write("deleting messages", |db| {
            db.execute("DELETE FROM messages WHERE id % 2 = 1", []).map(drop)
        })
        .await
    }

    /// A summary that rests on these messages of a channel.
    #[cfg(feature = "testing")]
    pub async fn add_summary_from(
        &self,
        channel: dobby_core::ids::ChannelId,
        messages: Vec<(MessageId, Fingerprint)>,
    ) -> Result<()> {
        self.write("adding a test's summary", move |db| {
            db.execute(
                "INSERT INTO topics (channel_id, title, summary, first_message_at, last_message_at,
                     created_at) VALUES (?1, 'chairs', 'chairs', 0, 0, 0)",
                [to_db(channel.get())],
            )?;
            let topic = db.last_insert_rowid();
            let mut add = db.prepare("INSERT INTO topic_messages VALUES (?1, ?2, ?3)")?;
            messages.into_iter().try_for_each(|(id, version)| {
                add.execute(rusqlite::params![topic, to_db(id.get()), version.into_bytes()])
                    .map(drop)
            })
        })
        .await
    }

    /// 4,000 messages of two channels. The odd ones have a word each that no other message has.
    #[cfg(any(test, feature = "testing"))]
    async fn talk(&self) -> Result<()> {
        let filled = self.write("filling the test database", |db| {
            let mut insert = db.prepare(
                "INSERT INTO messages (id, channel_id, author_id, author_name, content,
                     content_hash, sent_at, expires_at)
                 VALUES (?1, 7 + ?1 % 2, 3, 'Sam', ?2, x'00', 0, 1)",
            )?;
            (1..=4000_i64).try_for_each(|id| {
                let word = if id % 2 == 1 { "quokka" } else { "marigold" };
                let content = format!("{word}{} said thing{id}", id * 7919 % 100_000);
                insert.execute(rusqlite::params![id, content]).map(drop)
            })
        });
        filled.await
    }

    #[cfg(feature = "testing")]
    fn fails(&self) -> bool {
        use std::sync::atomic::Ordering::SeqCst;
        self.0.failures.try_update(SeqCst, SeqCst, |left| left.checked_sub(1)).is_ok()
    }

    /// Runs `work` in one transaction, committed if it succeeds. It finishes even when the caller
    /// stops waiting.
    pub(crate) async fn transact<T: Send + 'static>(
        &self,
        context: &'static str,
        work: impl FnOnce(&Transaction<'_>) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        #[cfg(feature = "testing")]
        if self.fails() {
            return Err(Error::internal(context));
        }
        let written = self
            .0
            .writer
            .run(context, move |db| {
                let transaction = db
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .context(context)?;
                let before = transaction.total_changes();
                let value = work(&transaction)?;
                let has_changed = transaction.total_changes() != before;
                transaction.commit().context(context)?;
                Ok((value, has_changed))
            })
            .await;
        self.0.health.note_write(&written);
        written.map(|(value, _)| value)
    }

    /// Like [`transact`](Self::transact), for work whose only errors are the database's.
    pub(crate) async fn write<T: Send + 'static>(
        &self,
        context: &'static str,
        work: impl FnOnce(&Transaction<'_>) -> rusqlite::Result<T> + Send + 'static,
    ) -> Result<T> {
        self.transact(context, move |db| work(db).context(context)).await
    }

    /// Like [`write`](Self::write), for work that removes what people wrote. Afterwards no copy of it
    /// is left in the files, neither in free pages nor in the write-ahead log. Only single words can
    /// stay inside a search index, until it is made again: see [`Reindex`].
    pub(crate) async fn purge<T: Send + 'static>(
        &self,
        context: &'static str,
        reindex: Reindex,
        work: impl FnOnce(&Transaction<'_>) -> rusqlite::Result<T> + Send + 'static,
    ) -> Result<T> {
        // Before, in case nobody waits for the end of this. And after, because a sweep that began in
        // between took the first one down and made the indexes again too early.
        self.0.has_leftovers.store(true, Ordering::SeqCst);
        let value = self.write(context, work).await?;
        self.0.has_leftovers.store(true, Ordering::SeqCst);
        match reindex {
            Reindex::Now => self.sweep().await?,
            Reindex::Soon => self.empty_log(context).await?,
        }
        Ok(value)
    }

    /// Makes the search indexes again if something was deleted since the last time, and once after
    /// each start, because a crash can come between the two. `dobby run` calls it every ten minutes.
    ///
    /// FTS5's `secure-delete` removes a deleted message's entries, but whole words can stay as
    /// separators between the index's pages. `optimize` leaves them too when the index is already in
    /// one piece; only `rebuild` removes them.
    pub async fn sweep(&self) -> Result<()> {
        const SWEEPING: &str = "removing deleted words from the search";
        if !self.0.has_leftovers.swap(false, Ordering::SeqCst) {
            return Ok(());
        }
        let swept = self.write(SWEEPING, |db| {
            let indexes: Vec<String> = db
                .prepare(
                    "SELECT name FROM sqlite_schema
                     WHERE type = 'table' AND sql LIKE 'CREATE VIRTUAL TABLE%USING fts5%'",
                )?
                .query_map([], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            indexes.iter().try_for_each(|index| {
                db.execute(&format!("INSERT INTO {index} ({index}) VALUES ('rebuild')"), [])
                    .map(drop)
            })
        });
        let swept = match swept.await {
            Ok(()) => self.empty_log(SWEEPING).await,
            Err(error) => Err(error),
        };
        if swept.is_err() {
            self.0.has_leftovers.store(true, Ordering::SeqCst);
        }
        swept
    }

    /// Fails when someone reads for so long that the write-ahead log can't be emptied.
    async fn empty_log(&self, context: &'static str) -> Result<()> {
        let is_empty = self.0.writer.run(context, move |db| empty_log(db).context(context)).await?;
        if is_empty { Ok(()) } else { Err(Error::internal(context)) }
    }

    pub(crate) async fn read<T: Send + 'static>(
        &self,
        context: &'static str,
        work: impl FnOnce(&Connection) -> rusqlite::Result<T> + Send + 'static,
    ) -> Result<T> {
        let turn = self.0.next_reader.fetch_add(1, Ordering::Relaxed);
        let read = self.0.readers[turn % self.0.readers.len()]
            .run(context, move |db| work(db).context(context))
            .await;
        self.0.health.note_read(&read);
        read
    }
}

/// Moves the write-ahead log into the database and empties it. Returns whether nobody was reading.
fn empty_log(db: &Connection) -> rusqlite::Result<bool> {
    db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get::<_, i64>(0))
        .map(|busy| busy == 0)
}

/// Turns a database error into Dobby's own.
const DISK_FULL: &str = "The disk is full. Free some space, then try again.";

pub(crate) fn is_full(error: &rusqlite::Error) -> bool {
    error.sqlite_error_code() == Some(rusqlite::ErrorCode::DiskFull)
}

/// What a file's failure means. A full disk is something a person can fix, so it is named.
pub fn file_error(context: &'static str, error: std::io::Error) -> Error {
    let known = Error::internal(context);
    let is_full = error.kind() == std::io::ErrorKind::StorageFull;
    (if is_full { known.told(DISK_FULL) } else { known }).caused_by(error)
}

pub(crate) trait DbContext<T> {
    fn context(self, context: &'static str) -> Result<T>;
}

impl<T> DbContext<T> for rusqlite::Result<T> {
    /// Keeps SQLite's result code and drops its text, which can quote values.
    fn context(self, context: &'static str) -> Result<T> {
        self.map_err(|error| {
            let code = error.sqlite_error().map(|error| i64::from(error.extended_code));
            let mut known = Error::internal(context);
            if is_full(&error) {
                known = known.told(DISK_FULL);
            }
            let known = known.caused_by(error);
            match code {
                Some(code) => known.code(code),
                None => known,
            }
        })
    }
}

/// A time as stored.
pub(crate) fn to_ms(time: Timestamp) -> i64 {
    time.as_millisecond()
}

pub(crate) fn from_ms(ms: i64) -> rusqlite::Result<Timestamp> {
    Timestamp::from_millisecond(ms).map_err(|_| rusqlite::Error::IntegralValueOutOfRange(0, ms))
}

/// A Discord ID as stored: SQLite's integers are signed.
pub(crate) const fn to_db(id: u64) -> i64 {
    id.cast_signed()
}

pub(crate) const fn from_db(id: i64) -> u64 {
    id.cast_unsigned()
}

/// The channels as a parameter, for `json_each`.
fn visible_json(channels: &VisibleChannels) -> String {
    let ids: Vec<i64> = channels.iter().map(|id| to_db(id.get())).collect();
    serde_json::json!(ids).to_string()
}

fn ids_json(messages: &[MessageId]) -> String {
    let ids: Vec<i64> = messages.iter().map(|id| to_db(id.get())).collect();
    serde_json::json!(ids).to_string()
}

/// 128 random bits.
fn random_hex() -> Result<String> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes)
        .map_err(|error| Error::internal("asking the system for randomness").caused_by(error))?;
    Ok(format!("{:032x}", u128::from_ne_bytes(bytes)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::store;

    fn holds_quokka(folder: &tempfile::TempDir) -> bool {
        std::fs::read_dir(folder.path()).unwrap().any(|entry| {
            let bytes = std::fs::read(entry.unwrap().path()).unwrap();
            bytes.windows(6).any(|part| part == b"quokka")
        })
    }

    #[tokio::test]
    async fn no_word_stays_in_the_index_when_other_messages_do() {
        let remove = |db: &Transaction<'_>| db.execute("DELETE FROM messages WHERE id % 2 = 1", []);
        for reindex in [Reindex::Now, Reindex::Soon] {
            let (store, folder) = store();
            store.talk().await.unwrap();
            // In one piece, where `optimize` would do nothing.
            store.sweep().await.unwrap();
            assert!(holds_quokka(&folder));
            store.purge("purging", reindex, remove).await.unwrap();
            store.sweep().await.unwrap();
            assert!(!holds_quokka(&folder), "{reindex:?}");
            let found = store.read("searching", |db| {
                let sql = "SELECT count(*) FROM messages_fts WHERE messages_fts MATCH 'said'";
                db.query_row(sql, [], |row| row.get::<_, i64>(0))
            });
            assert_eq!(found.await.unwrap(), 2000, "the others are still found");
        }
    }

    #[tokio::test]
    async fn a_sweep_while_a_deletion_waits_does_not_count_for_it() {
        let (store, folder) = store();
        store.talk().await.unwrap();
        store.sweep().await.unwrap();
        // What a sweep does that comes after the flag was set, and before the deletion ran.
        let other = store.clone();
        let remove = move |db: &Transaction<'_>| {
            other.0.has_leftovers.store(false, Ordering::SeqCst);
            db.execute("DELETE FROM messages WHERE id % 2 = 1", [])
        };
        store.purge("purging", Reindex::Now, remove).await.unwrap();
        assert!(!holds_quokka(&folder));
    }

    #[tokio::test]
    async fn a_start_sweeps_what_a_crash_left_behind() {
        let (store, folder) = store();
        store.talk().await.unwrap();
        store.sweep().await.unwrap();
        // The deletion was stored, and nothing after it happened.
        let remove =
            store.write("purging", |db| db.execute("DELETE FROM messages WHERE id % 2 = 1", []));
        remove.await.unwrap();
        drop(store);
        assert!(holds_quokka(&folder), "or this test shows nothing");
        let store = Store::open(&folder.path().join("dobby.sqlite3")).unwrap();
        store.sweep().await.unwrap();
        assert!(!holds_quokka(&folder));
    }

    #[tokio::test]
    async fn purged_words_are_in_no_file() {
        let (store, folder) = store();
        let fill = "INSERT INTO messages (id, channel_id, author_id, author_name, content,
                 content_hash, sent_at, expires_at)
             WITH RECURSIVE n (i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 1500)
             SELECT i, 2, 3, 'Sam', 'zanzibar ' || i || hex(randomblob(40)), x'00', 0, 1 FROM n";
        let filled = store.write("filling the test database", move |db| db.execute(fill, []));
        assert_eq!(filled.await.unwrap(), 1500);
        let found = || {
            std::fs::read_dir(folder.path()).unwrap().any(|entry| {
                let bytes = std::fs::read(entry.unwrap().path()).unwrap();
                bytes.windows(8).any(|part| part == b"zanzibar")
            })
        };
        assert!(found());
        store
            .purge("purging", Reindex::Now, |db| db.execute("DELETE FROM messages", []))
            .await
            .unwrap();
        assert!(!found());
    }

    #[tokio::test]
    async fn words_a_crash_left_in_the_log_are_gone_after_the_next_start() {
        let (store, folder) = store();
        let add = "INSERT INTO messages (id, channel_id, author_id, author_name, content,
                 content_hash, sent_at, expires_at)
             VALUES (1, 2, 3, 'Sam', 'zanzibar', x'00', 0, 1)";
        store.write("filling the test database", |db| db.execute(add, [])).await.unwrap();
        // The deletion is stored, and the log is not emptied.
        store.write("deleting", |db| db.execute("DELETE FROM messages", [])).await.unwrap();
        // As a crash leaves the files.
        let crashed = tempfile::tempdir().unwrap();
        for name in ["dobby.sqlite3", "dobby.sqlite3-wal"] {
            std::fs::copy(folder.path().join(name), crashed.path().join(name)).unwrap();
        }
        let found = || {
            std::fs::read_dir(crashed.path()).unwrap().any(|entry| {
                let bytes = std::fs::read(entry.unwrap().path()).unwrap();
                bytes.windows(8).any(|part| part == b"zanzibar")
            })
        };
        assert!(found());
        let _open = crate::Store::open(&crashed.path().join("dobby.sqlite3")).unwrap();
        assert!(!found());
    }

    #[tokio::test]
    async fn it_opens_while_a_backup_reads() {
        let (store, folder) = store();
        let path = folder.path().join("dobby.sqlite3");
        let reader = rusqlite::Connection::open(&path).unwrap();
        reader.execute_batch("BEGIN; SELECT count(*) FROM messages;").unwrap();
        let add = "INSERT INTO deleted_channels VALUES (1, 0)";
        store.write("filling the log", |db| db.execute(add, [])).await.unwrap();
        drop(store);
        let store = crate::Store::open(&path).unwrap();
        assert!(store.sweep().await.is_err(), "it still reads");
        drop(reader);
        store.sweep().await.unwrap();
        assert_eq!(std::fs::metadata(folder.path().join("dobby.sqlite3-wal")).unwrap().len(), 0);
    }

    #[tokio::test]
    async fn replacing_a_message_takes_its_old_words_out_of_the_search() {
        let (store, _folder) = store();
        for (words, found) in [("mixer", [1, 0]), ("picnic", [0, 1])] {
            let counts = store.write("replacing a message", move |db| {
                db.execute(
                    "INSERT OR REPLACE INTO messages (id, channel_id, author_id, author_name,
                         content, content_hash, sent_at, expires_at)
                     VALUES (1, 2, 3, 'Sam', ?1, x'00', 0, 1)",
                    [words],
                )?;
                let count = |word: &str| {
                    let sql = "SELECT count(*) FROM messages_fts WHERE messages_fts MATCH ?1";
                    db.query_row(sql, [word], |row| row.get::<_, i64>(0))
                };
                Ok([count("mixer")?, count("picnic")?])
            });
            assert_eq!(counts.await.unwrap(), found);
        }
    }
}
