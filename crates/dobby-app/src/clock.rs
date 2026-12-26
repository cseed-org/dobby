use dobby_core::{Error, Result, clock::Clock};
use jiff::Timestamp;
use std::{
    path::PathBuf,
    sync::{Mutex, PoisonError},
};

pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        Timestamp::now()
    }
}

/// Reads the time from a file each time it is asked, so a test can move the time of the running
/// program. Replace the file by renaming: a file that cannot be read keeps the last time.
pub struct FileClock {
    file: PathBuf,
    last: Mutex<Timestamp>,
}

impl FileClock {
    pub fn open(file: PathBuf) -> Result<Self> {
        let unreadable = || Error::internal("reading the simulated clock");
        let last = Self::read(&file).ok_or_else(unreadable)?;
        Ok(Self { file, last: Mutex::new(last) })
    }

    fn read(file: &std::path::Path) -> Option<Timestamp> {
        std::fs::read_to_string(file).ok()?.trim().parse().ok()
    }
}

impl Clock for FileClock {
    fn now(&self) -> Timestamp {
        let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(now) = Self::read(&self.file) {
            *last = now;
        }
        *last
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_clock_follows_its_file_and_survives_a_gap() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("clock");
        assert!(FileClock::open(file.clone()).is_err());
        std::fs::write(&file, "2026-01-01T00:00:00Z\n").unwrap();
        let clock = FileClock::open(file.clone()).unwrap();
        std::fs::write(&file, "2027-01-01T00:00:00Z").unwrap();
        let later = "2027-01-01T00:00:00Z".parse().unwrap();
        assert_eq!(clock.now(), later);
        std::fs::remove_file(&file).unwrap();
        assert_eq!(clock.now(), later);
    }
}
