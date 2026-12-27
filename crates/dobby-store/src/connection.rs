//! Opening the file, and the threads that own a connection each.

use crate::DbContext;
use dobby_core::{Error, Result};
use rusqlite::Connection;
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    path::Path,
    sync::mpsc,
    thread,
    time::Duration,
};
use tokio::sync::oneshot;

const OPENING: &str = "opening the database";

pub(crate) fn open_writer(path: &Path) -> Result<Connection> {
    create_private(path)?;
    let db = open(path)?;
    // FULL: a Raspberry Pi can lose power at any moment. secure_delete: a deleted message leaves
    // no copy in free pages.
    db.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = FULL;
         PRAGMA secure_delete = ON;",
    )
    .context(OPENING)?;
    Ok(db)
}

pub(crate) fn open_reader(path: &Path) -> Result<Connection> {
    let db = open(path)?;
    db.execute_batch("PRAGMA query_only = ON;").context(OPENING)?;
    Ok(db)
}

fn open(path: &Path) -> Result<Connection> {
    let db = Connection::open(path).context(OPENING)?;
    db.busy_timeout(Duration::from_secs(5)).context(OPENING)?;
    db.execute_batch(
        // recursive_triggers: without it, INSERT OR REPLACE leaves the old words in the search index.
        "PRAGMA foreign_keys = ON;
         PRAGMA recursive_triggers = ON;
         PRAGMA temp_store = MEMORY;
         PRAGMA trusted_schema = OFF;",
    )
    .context(OPENING)?;
    Ok(db)
}

/// Makes the file readable by its owner only, before anything is in it.
pub(crate) fn create_private(path: &Path) -> Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path).map(drop).map_err(|error| {
        Error::internal("creating the database file: check the data folder's owner")
            .caused_by(error)
    })
}

type Task = Box<dyn FnOnce(&mut Connection) + Send>;

/// A thread that owns one connection and runs tasks on it in order.
pub(crate) struct Worker {
    tasks: Option<mpsc::Sender<Task>>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Worker {
    pub(crate) fn start(name: &str, mut db: Connection) -> Result<Self> {
        let (tasks, queue) = mpsc::channel::<Task>();
        let thread = thread::Builder::new()
            .name(name.to_owned())
            .spawn(move || {
                for task in queue {
                    // A bug in one task must not stop the others. Its transaction rolled back
                    // while unwinding.
                    let _ = catch_unwind(AssertUnwindSafe(|| task(&mut db)));
                }
            })
            .map_err(|error| Error::internal("starting a database thread").caused_by(error))?;
        Ok(Self { tasks: Some(tasks), thread: Some(thread) })
    }

    pub(crate) async fn run<T: Send + 'static>(
        &self,
        context: &'static str,
        work: impl FnOnce(&mut Connection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let (answer, result) = oneshot::channel();
        let task: Task = Box::new(move |db| {
            let _ = answer.send(work(db));
        });
        let sent = self.tasks.as_ref().is_some_and(|tasks| tasks.send(task).is_ok());
        if !sent {
            return Err(Error::internal(context));
        }
        result.await.map_err(|_| Error::internal(context))?
    }
}

impl Drop for Worker {
    /// Finishes what is queued, then closes the connection.
    fn drop(&mut self) {
        self.tasks.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
