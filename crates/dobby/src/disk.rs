//! How much space is left for Dobby's data: for `doctor`, the log and Dobby's page.

use std::{path::Path, time::Duration};
use tokio::sync::watch;

const MEGABYTE: u64 = 1024 * 1024;
const LOOK_EVERY: Duration = Duration::from_secs(60 * 60);

/// In megabytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Space {
    /// The system doesn't tell.
    Unknown,
    /// Dobby may lose data.
    AlmostNone(u64),
    Low(u64),
    Enough(u64),
}

impl Space {
    pub fn in_folder(folder: &Path) -> Self {
        Self::of(free(folder))
    }

    fn of(bytes: Option<u64>) -> Self {
        match bytes.map(|bytes| bytes / MEGABYTE) {
            None => Self::Unknown,
            Some(left @ ..100) => Self::AlmostNone(left),
            Some(left @ ..1024) => Self::Low(left),
            Some(left) => Self::Enough(left),
        }
    }

    /// What `doctor` and Dobby's page say when space is short.
    pub fn shortage(self) -> Option<String> {
        match self {
            Self::AlmostNone(left) => Some(format!("only {left} MB left, so Dobby may lose data")),
            Self::Low(left) => Some(format!("only {left} MB left")),
            Self::Unknown | Self::Enough(_) => None,
        }
    }

    fn log(self) {
        match self {
            Self::AlmostNone(megabytes) => {
                tracing::error!(megabytes, "almost no disk space is left, so Dobby may lose data");
            }
            Self::Low(megabytes) => tracing::warn!(megabytes, "little disk space is left"),
            Self::Unknown | Self::Enough(_) => {}
        }
    }
}

/// Logs each hour that space is low, until Dobby stops.
pub async fn watch(look: impl Fn() -> Space, mut stopping: watch::Receiver<bool>) {
    while !*stopping.borrow() {
        look().log();
        if let Ok(Err(_)) = tokio::time::timeout(LOOK_EVERY, stopping.changed()).await {
            return;
        }
    }
}

/// In bytes. `None` when the system doesn't tell.
#[cfg(unix)]
pub fn free(folder: &Path) -> Option<u64> {
    let disk = rustix::fs::statvfs(folder).ok()?;
    Some(disk.f_bavail.saturating_mul(disk.f_frsize))
}

#[cfg(not(unix))]
pub fn free(_: &Path) -> Option<u64> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::logging::tests::Log;
    use std::sync::atomic::{AtomicU64, Ordering};

    #[test]
    fn a_disk_that_fills_up_is_named_before_it_is_full() {
        let megabytes = |count: u64| Space::of(Some(count * MEGABYTE));
        assert_eq!(megabytes(99), Space::AlmostNone(99));
        assert_eq!(megabytes(100), Space::Low(100));
        assert_eq!(megabytes(1023), Space::Low(1023));
        assert_eq!(megabytes(1024), Space::Enough(1024));
        assert_eq!(Space::of(None), Space::Unknown);
        #[cfg(unix)]
        assert!(free(Path::new("/")).is_some() && free(Path::new("/no/such/folder")).is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn the_log_says_so_while_dobby_runs() {
        let log = Log::default();
        let writer = log.clone();
        let output = tracing_subscriber::fmt().with_writer(move || writer.clone()).finish();
        let _logging = tracing::subscriber::set_default(output);
        // Less each hour: 2000 MB, 1000 MB, 0 MB.
        let left = AtomicU64::new(3000);
        let look = || Space::of(Some((left.fetch_sub(1000, Ordering::Relaxed) - 1000) * MEGABYTE));
        let (stop, stopping) = watch::channel(false);
        let after_a_while = async {
            tokio::time::sleep(LOOK_EVERY / 2).await;
            assert_eq!(log.text(), "", "enough is no news");
            tokio::time::sleep(LOOK_EVERY).await;
            assert!(log.text().contains("WARN") && log.text().contains("1000"), "{}", log.text());
            tokio::time::sleep(LOOK_EVERY).await;
            assert!(log.text().contains("ERROR"), "{}", log.text());
            stop.send_replace(true);
        };
        tokio::join!(watch(look, stopping), after_a_while);
        assert_eq!(left.load(Ordering::Relaxed), 0, "it ends with Dobby");
    }
}
