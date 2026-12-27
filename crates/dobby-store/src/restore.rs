//! Looking at a database file without changing it, and putting a backup in the place of the live one.

use crate::{DbContext, Store, backup::RESTORED, connection, migrations};
use dobby_core::{Error, ErrorKind, Result, ids::ChannelId};
use jiff::Timestamp;
use rusqlite::{Connection, OpenFlags};
use std::{
    collections::BTreeSet,
    io::Read,
    path::{Path, PathBuf},
};

const CHECKING: &str = "checking a database";
const RESTORING: &str = "restoring a backup";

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

    /// Reads a backup that is to take the place of the database at `path`. Changes nothing yet.
    pub fn prepare_restore(backup: &mut dyn Read, path: &Path) -> Result<Restore> {
        let mut new = path.as_os_str().to_owned();
        new.push(".restoring");
        let restore = Restore { new: new.into(), path: path.to_owned() };
        restore.remove_leftovers()?;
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

    fn remove_leftovers(&self) -> Result<()> {
        remove(&self.new)?;
        LOGS.iter().try_for_each(|end| remove(&beside(&self.new, end)))
    }
}

impl Drop for Restore {
    fn drop(&mut self) {
        let _ = self.remove_leftovers();
    }
}

/// SQLite's own files beside a database.
const LOGS: [&str; 2] = ["-wal", "-shm"];

fn beside(path: &Path, end: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(end);
    name.into()
}

fn remove(file: &Path) -> Result<()> {
    match std::fs::remove_file(file) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(failed(error)),
        _ => Ok(()),
    }
}

fn failed(error: std::io::Error) -> Error {
    Error::internal(RESTORING).caused_by(error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Setting,
        testing::{at, store},
    };
    use dobby_core::ids::UserId;
    use std::fs::{self, File};

    const NAME: Setting<String> = Setting::new("name");

    async fn named(name: &str) -> (Store, tempfile::TempDir) {
        let (store, folder) = store();
        store.settings().set(&NAME, &name.to_owned(), None, at(1)).await.unwrap();
        (store, folder)
    }

    #[tokio::test]
    async fn a_backup_takes_the_place_of_the_database() {
        let (old, folder) = named("old").await;
        let backup = folder.path().join("backup.sqlite3");
        old.backup(&backup).await.unwrap();
        assert!(Store::check(&backup).unwrap().is_backup);
        let path = folder.path().join("dobby.sqlite3");
        old.settings().set(&NAME, &"newer".to_owned(), None, at(2)).await.unwrap();
        assert!(!Store::check(&path).unwrap().is_backup, "also while it is open");
        drop(old);
        // As a crash leaves it.
        fs::write(folder.path().join("dobby.sqlite3-wal"), "leftover").unwrap();

        let restore = Store::prepare_restore(&mut File::open(&backup).unwrap(), &path).unwrap();
        restore.finish(BTreeSet::new(), at(3)).await.unwrap();
        let restored = Store::open(&path).unwrap();
        assert_eq!(restored.settings().get(&NAME).await.unwrap().unwrap(), "old");
        assert!(backup.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
    }

    #[tokio::test]
    async fn anything_but_a_whole_backup_changes_nothing() {
        let (store, folder) = named("kept").await;
        let path = folder.path().join("dobby.sqlite3");
        let backup = folder.path().join("backup.sqlite3");
        store.backup(&backup).await.unwrap();
        drop(store);
        let whole = fs::read(&backup).unwrap();
        let newer = folder.path().join("newer.sqlite3");
        fs::write(&newer, &whole).unwrap();
        let db = Connection::open(&newer).unwrap();
        db.pragma_update(None, "user_version", migrations::newest() + 1).unwrap();
        drop(db);

        let live = fs::read(&path).unwrap();
        for bytes in [
            vec![],
            b"not a database".to_vec(),
            whole[..whole.len() / 2].to_vec(),
            live,
            fs::read(&newer).unwrap(),
        ] {
            let error = Store::prepare_restore(&mut &bytes[..], &path).err().unwrap();
            assert_eq!(error.kind(), ErrorKind::InvalidInput);
        }
        // Also when someone changes their mind.
        drop(Store::prepare_restore(&mut &whole[..], &path).unwrap());
        let left = std::fs::read_dir(folder.path()).unwrap();
        let left = left.filter(|entry| {
            entry.as_ref().unwrap().file_name().to_string_lossy().contains("restoring")
        });
        assert_eq!(left.count(), 0);
        let store = Store::open(&path).unwrap();
        assert_eq!(store.settings().get(&NAME).await.unwrap().unwrap(), "kept");
    }

    #[tokio::test]
    async fn a_channel_that_was_turned_off_since_comes_back_only_if_wanted() {
        for wanted in [true, false] {
            let (store, folder) = store();
            let (off, on) = (ChannelId::new(7), ChannelId::new(8));
            store.channels().remember([off, on].into(), UserId::new(1), at(1)).await.unwrap();
            let fill = store.write("filling the test database", |db| {
                db.execute_batch(
                    "INSERT INTO topics (id, channel_id, title, summary, first_message_at,
                         last_message_at, created_at)
                     VALUES (1, 7, 'a', 'zanzibar', 0, 1, 2), (2, 8, 'b', 'marigold', 0, 1, 2);",
                )
            });
            fill.await.unwrap();
            let backup = folder.path().join("backup.sqlite3");
            store.backup(&backup).await.unwrap();
            drop(store);
            let path = folder.path().join("dobby.sqlite3");
            let mut file = File::open(&backup).unwrap();
            let restore = Store::prepare_restore(&mut file, &path).unwrap();
            assert_eq!(restore.remembered().await.unwrap(), [off, on].into());
            let forget = if wanted { BTreeSet::new() } else { [off].into() };
            restore.finish(forget, at(2)).await.unwrap();

            let holds = |words: &[u8]| {
                let bytes = fs::read(&path).unwrap();
                bytes.windows(words.len()).any(|part| part == words)
            };
            assert!(holds(b"marigold"));
            assert_eq!(holds(b"zanzibar"), wanted);
            assert!(!folder.path().join("dobby.sqlite3-wal").exists());
            let store = Store::open(&path).unwrap();
            assert_eq!(store.channels().remembered().await.unwrap().contains_key(&off), wanted);
            store.finish_restore(at(3)).await.unwrap();
            assert!(!Store::check(&path).unwrap().is_backup, "it was still marked as a backup");
        }
    }
}
