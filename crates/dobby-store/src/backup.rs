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
    "deleted_channels",
    "deleted_messages",
    "digests",
    "dm_conversations",
    "dm_threads",
    "dobby_mentions",
    "executions",
    "jobs",
    "meeting_requests",
    "meetings",
    "memory_channels",
    "message_changes",
    "notices",
    "pending_actions",
    "replaced_sources",
    "settings",
    "summary_requests",
    "task_offers",
    "task_people",
    "task_sources",
    "tasks",
    "topic_messages",
    "topics",
    "unchecked_messages",
];

/// Everyone signs in to Dobby's page again after a restore. Search indexes are left out too; triggers rebuild the one of summaries.
#[cfg_attr(not(test), expect(dead_code))]
const LEFT_OUT: &[&str] = &[
    "messages",
    "open_requests",
    "recording_gaps",
    "recording_text",
    "recordings",
    "sessions",
    "unsent_notes",
    "used_sign_in_codes",
];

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
    /// the backup was made: work that must not happen twice is skipped, the rest runs. Summaries and
    /// decisions stay hidden until their messages were compared with Discord. Returns how many jobs
    /// were skipped.
    pub async fn finish_restore(&self, now: Timestamp) -> Result<usize> {
        self.write("starting on a restored backup", move |db| {
            if db.execute("DELETE FROM settings WHERE key = ?1", [RESTORED])? == 0 {
                return Ok(0);
            }
            db.execute(
                "INSERT OR IGNORE INTO unchecked_messages
                 SELECT s.message_id, t.channel_id FROM topic_messages AS s
                     JOIN topics AS t ON t.id = s.topic_id
                 UNION SELECT s.message_id, d.channel_id FROM decision_sources AS s
                     JOIN decisions AS d ON d.id = s.decision_id WHERE d.channel_id IS NOT NULL
                 UNION SELECT s.message_id, t.channel_id FROM task_sources AS s
                     JOIN tasks AS t ON t.id = s.task_id WHERE t.channel_id IS NOT NULL",
                [],
            )?;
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
mod tests;
