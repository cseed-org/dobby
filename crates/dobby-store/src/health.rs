//! Whether the database's file can be read and written, as its last uses showed.

use dobby_core::{Error, Result};
use rusqlite::ErrorCode;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

#[derive(Default)]
pub(crate) struct Health {
    cannot_read: AtomicBool,
    cannot_write: AtomicBool,
}

impl Health {
    pub(crate) fn works(&self) -> bool {
        !self.cannot_read.load(Relaxed) && !self.cannot_write.load(Relaxed)
    }

    pub(crate) fn note_read<T>(&self, result: &Result<T>) {
        match result {
            Ok(_) => self.cannot_read.store(false, Relaxed),
            Err(error) if is_the_file(error) => self.cannot_read.store(true, Relaxed),
            Err(_) => {}
        }
    }

    /// With whether it changed anything. On a full disk, a write without a change still works.
    pub(crate) fn note_write<T>(&self, result: &Result<(T, bool)>) {
        match result {
            Ok((_, true)) => self.cannot_write.store(false, Relaxed),
            Err(error) if is_the_file(error) => self.cannot_write.store(true, Relaxed),
            _ => {}
        }
    }
}

/// Whether the disk or the file is the trouble, and not what was asked. A lock counts, because SQLite
/// has waited for it already.
fn is_the_file(error: &Error) -> bool {
    let cause = error.cause().and_then(|cause| cause.downcast_ref::<rusqlite::Error>());
    matches!(
        cause.and_then(rusqlite::Error::sqlite_error_code),
        Some(
            ErrorCode::DiskFull
                | ErrorCode::DatabaseBusy
                | ErrorCode::DatabaseLocked
                | ErrorCode::SystemIoFailure
                | ErrorCode::DatabaseCorrupt
                | ErrorCode::NotADatabase
                | ErrorCode::CannotOpen
                | ErrorCode::ReadOnly
        )
    )
}

#[cfg(test)]
mod tests {
    use crate::{
        Setting,
        testing::{at, store},
    };

    #[tokio::test]
    async fn a_full_disk_shows_until_something_is_saved_again() {
        const TEXT: Setting<String> = Setting::new("text");
        let (store, _folder) = store();
        let limit = async |pages: u32| {
            let set = format!("PRAGMA max_page_count = {pages}");
            store.write("limiting the file", move |db| db.query_row(&set, [], |_| Ok(()))).await
        };
        let save =
            async |bytes: usize| store.settings().set(&TEXT, &"x".repeat(bytes), None, at(5)).await;
        assert!(store.works());
        // No more pages than there are.
        limit(1).await.unwrap();
        save(1_000_000).await.unwrap_err();
        assert!(!store.works());
        store.ping().await.unwrap();
        store.settings().get(&TEXT).await.unwrap();
        assert!(!store.works(), "reading, and writing nothing, still work on a full disk");
        limit(1_000_000).await.unwrap();
        save(1_000_000).await.unwrap();
        assert!(store.works());
    }

    #[tokio::test]
    async fn a_wrong_request_says_nothing_about_the_file() {
        let (store, _folder) = store();
        let wrong =
            store.read("asking for nothing", |db| db.query_row("SELECT 1 WHERE 0", [], |_| Ok(())));
        wrong.await.unwrap_err();
        store
            .write("a mistake", |db| db.execute("INSERT INTO nowhere VALUES (1)", []))
            .await
            .unwrap_err();
        assert!(store.works());
    }
}
