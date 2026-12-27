//! Looking at a database file without changing it, and putting a backup in the place of the live one.

use crate::{DbContext, Setting, Store, backup::RESTORED, connection, file_error, migrations};
use dobby_core::{Error, ErrorKind, Result, ids::ChannelId};
use jiff::Timestamp;
use rusqlite::{Connection, ErrorCode, OpenFlags, OptionalExtension};
use serde::de::DeserializeOwned;
use std::{
    collections::BTreeSet,
    io::Read,
    path::{Path, PathBuf},
};

const CHECKING: &str = "checking a database";
const RESTORING: &str = "restoring a backup";
const UNFINISHED: &str = ".restoring";

/// A file that is whole, and not from a newer Dobby.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Checked {
    /// `dobby backup` made it, and no Dobby has run on it since.
    pub is_backup: bool,
}

impl Store {
    /// Reads the whole file, so call it where blocking is fine.
    pub fn check(path: &Path) -> Result<Checked> {
        let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .context(CHECKING)?;
        db.busy_timeout(std::time::Duration::from_secs(5)).context(CHECKING)?;
        let state: String =
            db.pragma_query_value(None, "quick_check", |row| row.get(0)).context(CHECKING)?;
        let version: i64 =
            db.pragma_query_value(None, "user_version", |row| row.get(0)).context(CHECKING)?;
        if state != "ok" || !(1..=migrations::newest()).contains(&version) {
            return Err(Error::internal(CHECKING));
        }
        let is_backup = db
            .prepare("SELECT 1 FROM settings WHERE key = ?1")
            .and_then(|mut find| find.exists([RESTORED]))
            .context(CHECKING)?;
        Ok(Checked { is_backup })
    }

    /// One setting in a database file, for when the program itself may be running on it.
    pub fn setting_in<T: DeserializeOwned>(path: &Path, setting: &Setting<T>) -> Result<Option<T>> {
        let context = "reading a setting";
        let db =
            Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).context(context)?;
        db.busy_timeout(std::time::Duration::from_secs(5)).context(context)?;
        let find = "SELECT value FROM settings WHERE key = ?1";
        let text: Option<String> =
            db.query_row(find, [setting.key], |row| row.get(0)).optional().context(context)?;
        text.map(|text| serde_json::from_str(&text))
            .transpose()
            .map_err(|error| Error::internal(context).caused_by(error))
    }

    /// Whether SQLite itself says that this file is broken. Any other trouble, such as a full disk, a
    /// lock or a newer schema, says nothing about the data.
    pub fn is_damaged(path: &Path) -> bool {
        let checked =
            Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).and_then(|db| {
                db.busy_timeout(std::time::Duration::from_secs(5))?;
                db.pragma_query_value(None, "quick_check", |row| row.get::<_, String>(0))
            });
        match checked {
            Ok(state) => state != "ok",
            Err(error) => matches!(
                error.sqlite_error_code(),
                Some(ErrorCode::NotADatabase | ErrorCode::DatabaseCorrupt)
            ),
        }
    }

    /// Whether an older Dobby made this database, so that opening it would change it.
    pub fn is_older(path: &Path) -> Result<bool> {
        let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .context(CHECKING)?;
        db.busy_timeout(std::time::Duration::from_secs(5)).context(CHECKING)?;
        let version: i64 =
            db.pragma_query_value(None, "user_version", |row| row.get(0)).context(CHECKING)?;
        Ok(version < migrations::newest())
    }

    /// Removes the copy that a restore leaves when it is stopped with Ctrl+C. Nobody else may be
    /// working on the data.
    pub fn remove_unfinished_restore(path: &Path) -> Result<()> {
        remove_with_logs(&beside(path, UNFINISHED))
    }

    /// Reads a backup that is to take the place of the database at `path`. Changes nothing yet.
    pub fn prepare_restore(backup: &mut dyn Read, path: &Path) -> Result<Restore> {
        let restore = Restore { new: beside(path, UNFINISHED), path: path.to_owned() };
        remove_with_logs(&restore.new)?;
        connection::create_private(&restore.new)?;
        let mut file = std::fs::File::options().write(true).open(&restore.new).map_err(failed)?;
        std::io::copy(backup, &mut file).and_then(|_| file.sync_all()).map_err(failed)?;
        drop(file);
        // A copy of the live database would bring back messages that people deleted since, and
        // approval cards that were used.
        if !Self::check(&restore.new).is_ok_and(|checked| checked.is_backup) {
            return Err(Error::new(ErrorKind::InvalidInput, RESTORING).told(
                "That isn't a whole backup made by dobby backup, or it is from a newer Dobby.",
            ));
        }
        Ok(restore)
    }
}

/// A backup that was read and checked. Dropped without [`finish`](Self::finish), it leaves nothing.
pub struct Restore {
    new: PathBuf,
    path: PathBuf,
}

impl Restore {
    /// The channels that Dobby would remember again.
    pub async fn remembered(&self) -> Result<BTreeSet<ChannelId>> {
        let store = Store::open(&self.new)?;
        Ok(store.channels().remembered().await?.into_keys().collect())
    }

    /// Puts it in the place of the database, without the channels in `forget` and what was made from
    /// them. Nobody may have the database open. What was there is gone: back it up first.
    pub async fn finish(self, forget: BTreeSet<ChannelId>, now: Timestamp) -> Result<()> {
        if !forget.is_empty() {
            let store = Store::open(&self.new)?;
            store.channels().forget(forget, None, now).await?;
        }
        // These belong to the old database, and SQLite would read them into the new one.
        for end in LOGS {
            remove(&beside(&self.path, end))?;
        }
        std::fs::rename(&self.new, &self.path).map_err(failed)?;
        #[cfg(unix)]
        if let Some(folder) = self.path.parent() {
            std::fs::File::open(folder).and_then(|folder| folder.sync_all()).map_err(failed)?;
        }
        Ok(())
    }
}

impl Drop for Restore {
    fn drop(&mut self) {
        let _ = remove_with_logs(&self.new);
    }
}

/// SQLite's own files beside a database.
const LOGS: [&str; 2] = ["-wal", "-shm"];

fn beside(path: &Path, end: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(end);
    name.into()
}

fn remove_with_logs(database: &Path) -> Result<()> {
    remove(database)?;
    LOGS.iter().try_for_each(|end| remove(&beside(database, end)))
}

fn remove(file: &Path) -> Result<()> {
    match std::fs::remove_file(file) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(failed(error)),
        _ => Ok(()),
    }
}

fn failed(error: std::io::Error) -> Error {
    file_error(RESTORING, error)
}

#[cfg(test)]
mod tests;
