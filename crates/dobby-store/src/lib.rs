//! Dobby's SQLite database: its migrations and all of its SQL.
//!
//! One thread writes, in `BEGIN IMMEDIATE` transactions; two read. Callers use the typed methods of
//! each area, such as [`Store::jobs`]. A new area is a module here with its own handle.

mod actions;
mod audit;
mod backup;
mod connection;
mod jobs;
mod migrations;
mod settings;
#[cfg(test)]
mod testing;

pub use actions::{ActionRecord, Actions, Approval, ClaimedAction, Nonce, ProposedAction};
pub use audit::{Audit, AuditEntry};
pub use jobs::{ClaimedJob, JobOutcome, Jobs, LeaseOwner, NewJob};
pub use settings::{Setting, Settings};

use connection::Worker;
use dobby_core::{Error, Result};
use jiff::Timestamp;
use rusqlite::{Connection, Transaction, TransactionBehavior};
use std::{path::Path, sync::Arc};

/// A handle on the open database. Clones share its threads; they end with the last one.
#[derive(Clone)]
pub struct Store(Arc<Threads>);

struct Threads {
    writer: Worker,
    readers: [Worker; 2],
    next_reader: std::sync::atomic::AtomicUsize,
}

impl Store {
    /// Opens the file, creating it if needed, and brings its schema up to date. Blocks briefly:
    /// call it at startup.
    pub fn open(path: &Path) -> Result<Self> {
        let mut writer = connection::open_writer(path)?;
        migrations::apply(&mut writer)?;
        let readers = [connection::open_reader(path)?, connection::open_reader(path)?];
        let [first, second] = readers;
        Ok(Self(Arc::new(Threads {
            writer: Worker::start("store-writer", writer)?,
            readers: [
                Worker::start("store-reader-1", first)?,
                Worker::start("store-reader-2", second)?,
            ],
            next_reader: 0.into(),
        })))
    }

    pub fn settings(&self) -> Settings<'_> {
        Settings(self)
    }

    pub fn jobs(&self) -> Jobs<'_> {
        Jobs(self)
    }

    pub fn actions(&self) -> Actions<'_> {
        Actions(self)
    }

    pub fn audit(&self) -> Audit<'_> {
        Audit(self)
    }

    /// Fails when the database no longer answers. For the readiness check.
    pub async fn ping(&self) -> Result<()> {
        self.write("checking the database", |_| Ok(())).await?;
        self.read("checking the database", |db| db.query_row("SELECT 1", [], |_| Ok(()))).await
    }

    /// Runs `work` in one transaction, committed if it succeeds. It finishes even when the caller
    /// stops waiting.
    pub(crate) async fn transact<T: Send + 'static>(
        &self,
        context: &'static str,
        work: impl FnOnce(&Transaction<'_>) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        self.0
            .writer
            .run(context, move |db| {
                let transaction = db
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .context(context)?;
                let value = work(&transaction)?;
                transaction.commit().context(context)?;
                Ok(value)
            })
            .await
    }

    /// Like [`transact`](Self::transact), for work whose only errors are the database's.
    pub(crate) async fn write<T: Send + 'static>(
        &self,
        context: &'static str,
        work: impl FnOnce(&Transaction<'_>) -> rusqlite::Result<T> + Send + 'static,
    ) -> Result<T> {
        self.transact(context, move |db| work(db).context(context)).await
    }

    pub(crate) async fn read<T: Send + 'static>(
        &self,
        context: &'static str,
        work: impl FnOnce(&Connection) -> rusqlite::Result<T> + Send + 'static,
    ) -> Result<T> {
        let turn = self.0.next_reader.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.0.readers[turn % self.0.readers.len()]
            .run(context, move |db| work(db).context(context))
            .await
    }
}

/// Turns a database error into Dobby's own.
pub(crate) trait DbContext<T> {
    fn context(self, context: &'static str) -> Result<T>;
}

impl<T> DbContext<T> for rusqlite::Result<T> {
    /// Keeps SQLite's result code and drops its text, which can quote values.
    fn context(self, context: &'static str) -> Result<T> {
        self.map_err(|error| {
            let code = error.sqlite_error().map(|error| i64::from(error.extended_code));
            let known = Error::internal(context).caused_by(error);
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

/// 128 random bits.
fn random_hex() -> Result<String> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes)
        .map_err(|error| Error::internal("asking the system for randomness").caused_by(error))?;
    Ok(format!("{:032x}", u128::from_ne_bytes(bytes)))
}
