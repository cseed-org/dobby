use crate::{DbContext, Setting, Store, connection, file_error, migrations, to_ms};
use dobby_core::{Error, ErrorKind, Result};
use jiff::Timestamp;
use rusqlite::{Connection, params};
use std::path::{Path, PathBuf};

const BACKING_UP: &str = "backing up the database";

/// What a backup holds. A new table goes here or in [`LEFT_OUT`]: does it hold what people wrote?
const COPIED: &[&str] = &[
    "action_approvals",
    "audit_log",
    "claim_sources",
    "claims",
    "connector_health",
    "decision_sources",
    "decisions",
    "deleted_messages",
    "digests",
    "dm_conversations",
    "dm_threads",
    "executions",
    "jobs",
    "meetings",
    "memory_channels",
    "message_changes",
    "pending_actions",
    "settings",
    "task_offers",
    "task_people",
    "task_sources",
    "tasks",
    "topics",
];

/// Everyone signs in to Dobby's page again after a restore. Search indexes are left out too; triggers rebuild the one of summaries.
#[cfg_attr(not(test), expect(dead_code))]
const LEFT_OUT: &[&str] = &["messages", "sessions", "used_sign_in_codes"];

/// In `settings` of a backup, until Dobby starts on it for the first time.
pub(crate) const RESTORED: &str = "restored_from_backup";

/// When Dobby last started on a restored backup. What it sent between the backup and then is not in the
/// database, so whatever sends something by itself must ask.
pub const RESTORED_AT: Setting<Timestamp> = Setting::new("restored_at");

impl Store {
    /// Copies the database to a new file while Dobby runs, without the messages people wrote and
    /// their search index. After a restore, Dobby reads recent messages from Discord again and
    /// checks its summaries against `deleted_messages`. No approval card works after a restore.
    pub async fn backup(&self, to: &Path) -> Result<()> {
        if to.exists() {
            return Err(Error::new(ErrorKind::Conflict, BACKING_UP)
                .told("That file already exists. Choose another name."));
        }
        // Written beside the target and renamed, so a file with the final name is always whole.
        let mut unfinished = to.as_os_str().to_owned();
        unfinished.push(".part");
        let (to, unfinished) = (to.to_owned(), PathBuf::from(unfinished));
        self.0.readers[0]
            .run(BACKING_UP, move |db| {
                let from = db.path().ok_or(Error::internal(BACKING_UP))?;
                let _ = std::fs::remove_file(&unfinished);
                let written = write(from, &unfinished, &to);
                if written.is_err() {
                    // It has summaries in it, and nothing else would remove it.
                    let _ = std::fs::remove_file(&unfinished);
                }
                written
            })
            .await
    }

    /// For startup, before any job runs. In a restored backup, what was due may have been done after
    /// the backup was made: work that must not happen twice is skipped, the rest runs. Returns how
    /// many were skipped.
    pub async fn finish_restore(&self, now: Timestamp) -> Result<usize> {
        self.write("starting on a restored backup", move |db| {
            if db.execute("DELETE FROM settings WHERE key = ?1", [RESTORED])? == 0 {
                return Ok(0);
            }
            db.execute(
                "INSERT OR REPLACE INTO settings (key, value, updated_at)
                 VALUES (?1, json_quote(?2), ?3)",
                params![RESTORED_AT.key, now.to_string(), to_ms(now)],
            )?;
            db.execute(
                "UPDATE jobs SET state = 'skipped', finished_at = ?1
                 WHERE state = 'pending' AND run_at <= ?1 AND max_attempts = 1",
                [to_ms(now)],
            )
        })
        .await
    }
}

fn write(from: &str, unfinished: &Path, to: &Path) -> Result<()> {
    let io = |error: std::io::Error| file_error(BACKING_UP, error);
    connection::create_private(unfinished)?;
    let mut target = Connection::open(unfinished).context(BACKING_UP)?;
    migrations::apply(&mut target)?;
    fill(&mut target, from).context(BACKING_UP)?;
    drop(target);
    let file = std::fs::File::options().write(true).open(unfinished).map_err(io)?;
    file.sync_all().map_err(io)?;
    std::fs::rename(unfinished, to).map_err(io)
}

/// Copies table by table, so messages are never written next to the backup, not even briefly.
fn fill(target: &mut Connection, from: &str) -> rusqlite::Result<()> {
    // Checked for the whole file at the end instead of row by row.
    target.pragma_update(None, "foreign_keys", false)?;
    target.execute("ATTACH DATABASE ?1 AS live", [from])?;
    // One transaction, so every table is from the same moment.
    let copy = target.transaction()?;
    for table in COPIED {
        // Both files have the same migrations, so the columns match.
        copy.execute(&format!("INSERT INTO main.\"{table}\" SELECT * FROM live.\"{table}\""), [])?;
    }
    copy.execute_batch(
        // Nobody is told about these after a restore: it may be months later.
        "UPDATE main.pending_actions SET nonce = NULL, ended_at = coalesce(ended_at, expires_at),
             told_at = coalesce(told_at, expires_at), state = CASE state
             WHEN 'pending' THEN 'expired' WHEN 'executing' THEN 'unknown' ELSE state END;",
    )?;
    copy.execute(
        "INSERT OR REPLACE INTO main.settings (key, value, updated_at) VALUES (?1, 'true', 0)",
        [RESTORED],
    )?;
    if copy.prepare("PRAGMA main.foreign_key_check")?.exists([])? {
        return Err(rusqlite::Error::InvalidQuery);
    }
    copy.commit()?;
    target.execute("DETACH DATABASE live", [])?;
    let check: String = target.pragma_query_value(None, "quick_check", |row| row.get(0))?;
    if check == "ok" { Ok(()) } else { Err(rusqlite::Error::InvalidQuery) }
}

#[cfg(test)]
mod tests {
    use super::{COPIED, LEFT_OUT, RESTORED_AT};
    use crate::{
        JobNames, LeaseOwner, NewJob, Setting, Store,
        testing::{at, store},
    };
    use dobby_core::{
        ErrorKind,
        access::AccessLevel,
        action::{ActionState, ApprovalRule, NewAction, Parameters},
        ids::UserId,
    };
    use jiff::SignedDuration;
    use serde_json::{Value, json};

    #[tokio::test]
    async fn every_table_is_copied_or_left_out_on_purpose() {
        let (store, _folder) = store();
        let tables: Vec<String> = store
            .read("listing tables", |db| {
                db.prepare(
                    "SELECT name FROM sqlite_schema WHERE type = 'table'
                         AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\'
                         AND name NOT LIKE '%\\_fts%' ESCAPE '\\' ORDER BY name",
                )?
                .query_map([], |row| row.get(0))?
                .collect()
            })
            .await
            .unwrap();
        let mut listed = [COPIED, LEFT_OUT].concat();
        listed.sort_unstable();
        assert_eq!(tables, listed, "add the table to COPIED or LEFT_OUT in backup.rs");
    }

    #[tokio::test]
    async fn a_restore_repeats_no_approval_and_no_single_job() {
        let (store, folder) = store();
        let action = || NewAction {
            requester: UserId::new(1),
            tool: "post".into(),
            target: "instagram".into(),
            parameters: Parameters::new(&json!({})),
            approval: ApprovalRule::Requester,
            expires_at: at(1000),
        };
        let level = AccessLevel::Officer;
        let waiting = store.actions().propose(action(), at(1)).await.unwrap();
        let running = store.actions().propose(action(), at(1)).await.unwrap();
        let nonce = running.nonce.clone();
        store.actions().approve(running.id, nonce, UserId::new(1), level, at(2)).await.unwrap();
        for (key, due, max_attempts) in [("once", 10, 1), ("often", 10, 3), ("later", 90, 1)] {
            let job = NewJob {
                name: "example",
                key: key.into(),
                occurrence: at(due),
                run_at: at(due),
                payload: Value::from(key),
                max_attempts,
            };
            store.jobs().add(job).await.unwrap();
        }
        let copy = folder.path().join("copy.sqlite3");
        store.backup(&copy).await.unwrap();

        let restored = Store::open(&copy).unwrap();
        for (card, state) in [(&waiting, ActionState::Expired), (&running, ActionState::Unknown)] {
            assert_eq!(restored.actions().get(card.id).await.unwrap().unwrap().state, state);
            let nonce = card.nonce.clone();
            let press = restored.actions().approve(card.id, nonce, UserId::new(1), level, at(3));
            assert_eq!(press.await.unwrap_err().kind(), ErrorKind::NotFound);
        }
        assert_eq!(restored.finish_restore(at(50)).await.unwrap(), 1);
        assert_eq!(restored.settings().get(&RESTORED_AT).await.unwrap(), Some(at(50)));
        assert_eq!(store.settings().get(&RESTORED_AT).await.unwrap(), None);
        assert_eq!(restored.finish_restore(at(95)).await.unwrap(), 0, "only the first time");
        assert_eq!(store.finish_restore(at(50)).await.unwrap(), 0, "not in the live database");
        let owner = LeaseOwner::new().unwrap();
        let mut ran = Vec::new();
        let lease = SignedDuration::from_mins(1);
        while let Some(job) =
            restored.jobs().claim(&owner, at(100), lease, JobNames::AllBut(vec![])).await.unwrap()
        {
            ran.push(job.payload);
        }
        assert_eq!(ran, ["often", "later"]);
    }

    #[tokio::test]
    async fn a_failed_backup_leaves_nothing_behind() {
        let (store, folder) = store();
        store
            .write("breaking the test database", |db| {
                db.execute_batch(
                    "PRAGMA defer_foreign_keys = ON; DROP TABLE claim_sources;
                     CREATE TABLE claim_sources (wrong TEXT) STRICT;
                     INSERT INTO claim_sources VALUES ('x');",
                )
            })
            .await
            .unwrap();
        assert!(store.backup(&folder.path().join("copy.sqlite3")).await.is_err());
        let left = std::fs::read_dir(folder.path()).unwrap();
        let left = left.filter(|entry| {
            entry.as_ref().unwrap().file_name().to_string_lossy().starts_with("copy")
        });
        assert_eq!(left.count(), 0);
    }

    #[tokio::test]
    async fn a_backup_restores_everything_but_messages() {
        const NAME: Setting<String> = Setting::new("name");
        let (store, folder) = store();
        store.settings().set(&NAME, &"Dobby".to_owned(), None, at(1)).await.unwrap();
        store
            .write("filling the test database", |db| {
                db.execute_batch(
                    "INSERT INTO messages (id, channel_id, author_id, author_name, content,
                         content_hash, sent_at, expires_at)
                     VALUES (1, 2, 3, 'Synthetic', 'zanzibar', x'00', 0, 1);
                     INSERT INTO topics (id, channel_id, title, summary, first_message_at,
                         last_message_at, created_at) VALUES (1, 2, 'Mixer', 'Moved.', 0, 1, 2);
                     INSERT INTO claims VALUES (1, 1, 'The mixer moved.');
                     INSERT INTO claim_sources VALUES (1, 1, x'00');
                     INSERT INTO deleted_messages VALUES (9, 2, 5);",
                )
            })
            .await
            .unwrap();

        let copy = folder.path().join("copy.sqlite3");
        store.backup(&copy).await.unwrap();
        assert!(store.backup(&copy).await.is_err(), "it never replaces a file");
        let names: Vec<_> = std::fs::read_dir(folder.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.starts_with("copy"))
            .collect();
        assert_eq!(names, ["copy.sqlite3"]);
        let bytes = std::fs::read(&copy).unwrap();
        for word in ["zanzibar", "Synthetic"] {
            assert!(!bytes.windows(word.len()).any(|part| part == word.as_bytes()), "{word}");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&copy).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        let restored = Store::open(&copy).unwrap();
        assert_eq!(restored.settings().get(&NAME).await.unwrap().unwrap(), "Dobby");
        let counts: [i64; 5] = restored
            .read("counting", |db| {
                let count = |sql: &str| db.query_row(sql, [], |row| row.get(0));
                Ok([
                    count("SELECT count(*) FROM messages")?,
                    count("SELECT count(*) FROM messages_fts WHERE messages_fts MATCH 'zanzibar'")?,
                    count("SELECT count(*) FROM claim_sources")?,
                    count("SELECT count(*) FROM deleted_messages")?,
                    count("SELECT count(*) FROM topics_fts WHERE topics_fts MATCH 'mixer'")?,
                ])
            })
            .await
            .unwrap();
        assert_eq!(counts, [0, 0, 1, 1, 1]);
    }
}
