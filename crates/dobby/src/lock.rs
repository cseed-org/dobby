//! Keeps two Dobbys from working on one data folder. Unlike an address, a lock on a file is also seen
//! from another container that shares the folder.

use dobby_core::{Error, ErrorKind, Result};
use std::{
    fs::{File, TryLockError},
    path::Path,
};

const LOCKING: &str = "locking the data folder";

/// Held until it is dropped, or the process ends in any way.
#[derive(Debug)]
pub struct DataLock(#[allow(dead_code)] File);

impl DataLock {
    /// `ErrorKind::Conflict` when another process has it.
    pub fn take(data_dir: &Path) -> Result<Self> {
        let failed = |error: std::io::Error| {
            Error::internal("locking the data folder: check that it exists and who owns it")
                .caused_by(error)
        };
        let mut options = File::options();
        let file = options.create(true).append(true).open(data_dir.join("dobby.lock"));
        let file = file.map_err(failed)?;
        match file.try_lock() {
            Ok(()) => Ok(Self(file)),
            Err(TryLockError::WouldBlock) => Err(Error::new(ErrorKind::Conflict, LOCKING)
                .told("Dobby is running on this data folder. Stop it first: docker compose stop")),
            Err(TryLockError::Error(error)) => Err(failed(error)),
        }
    }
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
