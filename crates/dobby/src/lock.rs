//! Keeps two Dobbys from working on one data folder. Unlike an address, a lock on a file is also seen
//! from another container that shares the folder.

use crate::config::Config;
use dobby_core::{Error, ErrorKind, Result};
use std::{
    fs::{File, TryLockError},
    io::Write,
    path::Path,
};

const LOCKING: &str = "locking the data folder";
const FILE: &str = "dobby.lock";

/// Held until it is dropped, or the process ends in any way.
#[derive(Debug)]
pub struct DataLock(File);

impl DataLock {
    /// `ErrorKind::Conflict` when another process has it.
    pub fn take(data_dir: &Path) -> Result<Self> {
        let failed = |error: std::io::Error| {
            Error::internal("locking the data folder: check that it exists and who owns it")
                .caused_by(error)
        };
        let mut options = File::options();
        let file = options.create(true).append(true).open(data_dir.join(FILE));
        let file = file.map_err(failed)?;
        match file.try_lock() {
            Ok(()) => Ok(Self(file)),
            Err(TryLockError::WouldBlock) => Err(Error::new(ErrorKind::Conflict, LOCKING)
                .told("Dobby is running on this data folder. Stop it first: docker compose stop")),
            Err(TryLockError::Error(error)) => Err(failed(error)),
        }
    }

    /// Leaves word of the settings that this process runs with, for [`settings_in_use`].
    pub fn note_settings(&self, config: &Config) -> Result<()> {
        let mut file = &self.0;
        let noted = file.set_len(0).and_then(|()| file.write_all(config.changed.as_bytes()));
        noted.map_err(|error| Error::internal("noting which settings are in use").caused_by(error))
    }
}

/// What a running Dobby works with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InUse {
    /// None runs.
    Nothing,
    These,
    /// They were changed since it started.
    Older,
}

pub fn settings_in_use(config: &Config) -> InUse {
    if !is_running(&config.data_dir) {
        return InUse::Nothing;
    }
    match std::fs::read_to_string(config.data_dir.join(FILE)) {
        Ok(noted) if !noted.is_empty() && noted != config.changed => InUse::Older,
        // Without a note, a command such as `restore` has the lock.
        _ => InUse::These,
    }
}

/// Held by whoever writes a backup, so that nobody takes the half of it for a leftover. Several can
/// have it at once.
pub fn writing_backup(data_dir: &Path) -> Result<File> {
    let failed = |error| Error::internal("locking the backups").caused_by(error);
    let file = backups(data_dir).map_err(failed)?;
    file.lock_shared().map_err(failed)?;
    Ok(file)
}

/// `None` while someone writes a backup. Nobody starts one until it is dropped.
pub fn no_backup_is_written(data_dir: &Path) -> Option<File> {
    backups(data_dir).ok().filter(|file| file.try_lock().is_ok())
}

fn backups(data_dir: &Path) -> std::io::Result<File> {
    File::options().create(true).append(true).open(data_dir.join("backup.lock"))
}

pub fn is_running(data_dir: &Path) -> bool {
    DataLock::take(data_dir).is_err_and(|error| error.kind() == ErrorKind::Conflict)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_has_the_folder_at_a_time() {
        let folder = tempfile::tempdir().unwrap();
        let lock = DataLock::take(folder.path()).unwrap();
        assert!(is_running(folder.path()));
        assert_eq!(DataLock::take(folder.path()).unwrap_err().kind(), ErrorKind::Conflict);
        drop(lock);
        assert!(!is_running(folder.path()));
        assert!(DataLock::take(&folder.path().join("nowhere")).is_err());
    }
}
