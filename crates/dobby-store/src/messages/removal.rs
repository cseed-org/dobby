//! Taking messages out, with everything that was made from them.

use super::Fingerprint;
use crate::{to_db, to_ms};
use dobby_core::ids::{ChannelId, MessageId};
use jiff::Timestamp;
use rusqlite::{Connection, params};

/// For a topic that lost part of its sources. Its old title can come from the part that is gone.
const REDUCED_TITLE: &str = "Earlier conversation";

pub(super) fn delete(
    db: &Connection,
    channel: ChannelId,
    message: MessageId,
    now: Timestamp,
) -> rusqlite::Result<()> {
    let id = to_db(message.get());
    // Also when Dobby does not have it: a page with it may be on its way.
    db.prepare_cached("INSERT OR IGNORE INTO deleted_messages VALUES (?1, ?2, ?3)")?
        .execute(params![id, to_db(channel.get()), to_ms(now)])?;
    db.prepare_cached("DELETE FROM messages WHERE id = ?1")?.execute([id])?;
    db.prepare_cached("DELETE FROM unchecked_messages WHERE message_id = ?1")?.execute([id])?;
    take_apart(db, message, None)
}

/// Removes what was made from this message, unless it was made from exactly what `now_says`.
///
/// If all other messages of a topic are still here, the whole topic goes, and they are summarized
/// again. After 90 days that is impossible: then only what cites this message goes.
pub(super) fn take_apart(
    db: &Connection,
    message: MessageId,
    now_says: Option<&Fingerprint>,
) -> rusqlite::Result<()> {
    let id = to_db(message.get());
    let hash = now_says.map(|fingerprint| &fingerprint.0);
    let topics: Vec<i64> = db
        .prepare_cached(
            "SELECT topic_id FROM topic_messages WHERE message_id = ?1 AND content_hash IS NOT ?2
             UNION SELECT c.topic_id FROM claim_sources AS s JOIN claims AS c ON c.id = s.claim_id
                 WHERE s.message_id = ?1 AND s.content_hash IS NOT ?2",
        )?
        .query_map(params![id, hash], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    db.prepare_cached(
        "DELETE FROM decisions WHERE id IN (
             SELECT decision_id FROM decision_sources
             WHERE message_id = ?1 AND content_hash IS NOT ?2
         )",
    )?
    .execute(params![id, hash])?;
    for topic in topics {
        let can_build_again = !db
            .prepare_cached(
                "SELECT 1 FROM topic_messages AS s WHERE s.topic_id = ?1 AND s.message_id <> ?2
                     AND NOT EXISTS (SELECT 1 FROM messages AS m WHERE m.id = s.message_id)",
            )?
            .exists([topic, id])?;
        if !can_build_again {
            reduce(db, topic, id)?;
        }
        db.prepare_cached("DELETE FROM topics WHERE id = ?1")?.execute([topic])?;
    }
    Ok(())
}

/// Moves what does not cite the message to a new topic: topics are immutable.
fn reduce(db: &Connection, topic: i64, message: i64) -> rusqlite::Result<()> {
    db.prepare_cached(
        "DELETE FROM claims WHERE topic_id = ?1
             AND id IN (SELECT claim_id FROM claim_sources WHERE message_id = ?2)",
    )?
    .execute([topic, message])?;
    let claims: Vec<String> = db
        .prepare_cached("SELECT text FROM claims WHERE topic_id = ?1 ORDER BY id")?
        .query_map([topic], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let new = if claims.is_empty() {
        None
    } else {
        db.prepare_cached(
            "INSERT INTO topics (channel_id, parent_id, title, summary, first_message_at,
                 last_message_at, created_at, hidden_at)
             SELECT channel_id, parent_id, ?2, ?3, first_message_at, last_message_at, created_at,
                 hidden_at FROM topics WHERE id = ?1",
        )?
        .execute(params![topic, REDUCED_TITLE, claims.join(" ")])?;
        Some(db.last_insert_rowid())
    };
    db.prepare_cached("UPDATE decisions SET topic_id = ?2 WHERE topic_id = ?1")?
        .execute(params![topic, new])?;
    let Some(new) = new else { return Ok(()) };
    db.prepare_cached("UPDATE claims SET topic_id = ?2 WHERE topic_id = ?1")?
        .execute([topic, new])?;
    db.prepare_cached(
        "UPDATE topic_messages SET topic_id = ?2 WHERE topic_id = ?1 AND message_id <> ?3",
    )?
    .execute([topic, new, message])?;
    Ok(())
}

/// Removes all that came from a channel and its threads. Returns whether it was remembered.
pub(super) fn forget_channel(
    db: &Connection,
    channel: ChannelId,
    with_meetings: bool,
    now: Timestamp,
) -> rusqlite::Result<bool> {
    let id = to_db(channel.get());
    // While the messages are still here to find them by. The tasks stay: they are their owners'.
    db.execute(
        "DELETE FROM task_sources
         WHERE task_id IN (SELECT id FROM tasks WHERE channel_id = ?1)
             OR message_id IN (SELECT id FROM messages WHERE channel_id = ?1 OR parent_id = ?1)",
        [id],
    )?;
    db.execute(
        "DELETE FROM unchecked_messages WHERE channel_id = ?1
             OR channel_id IN (SELECT channel_id FROM topics WHERE parent_id = ?1)
             OR channel_id IN (SELECT channel_id FROM decisions WHERE parent_id = ?1)",
        [id],
    )?;
    db.execute("DELETE FROM messages WHERE channel_id = ?1 OR parent_id = ?1", [id])?;
    // What a decision here replaced elsewhere is out of date, and must not look current again.
    db.execute(
        "UPDATE decisions SET hidden_at = ?3 WHERE hidden_at IS NULL AND superseded_by IN (
             SELECT id FROM decisions WHERE (channel_id = ?1 OR parent_id = ?1)
                 AND (?2 OR meeting_id IS NULL)
         )",
        params![id, with_meetings, to_ms(now)],
    )?;
    db.execute(
        "DELETE FROM decisions WHERE (channel_id = ?1 OR parent_id = ?1)
             AND (?2 OR meeting_id IS NULL)",
        params![id, with_meetings],
    )?;
    db.execute("DELETE FROM topics WHERE channel_id = ?1 OR parent_id = ?1", [id])?;
    // Last, because removing a decision adds to it.
    db.execute("DELETE FROM replaced_sources WHERE channel_id = ?1 OR parent_id = ?1", [id])?;
    Ok(db.execute("DELETE FROM memory_channels WHERE channel_id = ?1", [id])? == 1)
}
