//! Looking at a database file without changing it, and putting a backup in the place of the live one.

use crate::{DbContext, Store, backup::RESTORED, connection, migrations};
use dobby_core::{Error, ErrorKind, Result};
use rusqlite::{Connection, OpenFlags};
use std::{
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

    /// Puts a backup in the place of the database at `path`, or changes nothing. Nobody may have that
    /// database open. What was there is gone afterwards: back it up first.
    pub fn restore(backup: &mut dyn Read, path: &Path) -> Result<()> {
        let mut new = path.as_os_str().to_owned();
        new.push(".restoring");
        let new = PathBuf::from(new);
        let restored = replace(backup, &new, path);
        if restored.is_err() {
            let _ = std::fs::remove_file(&new);
        }
        restored
    }
}

fn replace(backup: &mut dyn Read, new: &Path, path: &Path) -> Result<()> {
    let failed = |error: std::io::Error| Error::internal(RESTORING).caused_by(error);
    let remove = |file: &Path| match std::fs::remove_file(file) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(failed(error)),
        _ => Ok(()),
    };
    remove(new)?;
    connection::create_private(new)?;
    let mut file = std::fs::File::options().write(true).open(new).map_err(failed)?;
    std::io::copy(backup, &mut file).and_then(|_| file.sync_all()).map_err(failed)?;
    drop(file);
    // A copy of the live database would bring back messages that people deleted since, and approval
    // cards that were used.
    let refused = Error::new(ErrorKind::InvalidInput, RESTORING)
        .told("That isn't a whole backup made by dobby backup, or it is from a newer Dobby.");
    if !Store::check(new).is_ok_and(|checked| checked.is_backup) {
        return Err(refused);
    }
    // They belong to the old database, and SQLite would read them into the new one.
    for end in ["-wal", "-shm"] {
        let mut leftover = path.as_os_str().to_owned();
        leftover.push(end);
        remove(Path::new(&leftover))?;
    }
    std::fs::rename(new, path).map_err(failed)?;
    #[cfg(unix)]
    if let Some(folder) = path.parent() {
        std::fs::File::open(folder).and_then(|folder| folder.sync_all()).map_err(failed)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Setting,
        testing::{at, store},
    };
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

        Store::restore(&mut File::open(&backup).unwrap(), &path).unwrap();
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
            let error = Store::restore(&mut &bytes[..], &path).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::InvalidInput);
        }
        assert!(!folder.path().join("dobby.sqlite3.restoring").exists());
        let store = Store::open(&path).unwrap();
        assert_eq!(store.settings().get(&NAME).await.unwrap().unwrap(), "kept");
    }
}
