//! Taking messages out, with everything that was made from them.

use super::Fingerprint;
use crate::{to_db, to_ms};
use dobby_core::ids::{ChannelId, MessageId};
use jiff::{SignedDuration, Timestamp};
use rusqlite::{Connection, params};

/// For a topic that lost part of its sources. Its old title can come from the part that is gone.
const REDUCED_TITLE: &str = "Earlier conversation";

/// A summary whose messages go sooner than this is not built again. Usually that takes an hour, or a day
/// after another change, but the day's limit can make it wait for some days more. Without its messages, what
/// others said and decided would then be lost with it.
const TOO_LATE_TO_REBUILD: SignedDuration = SignedDuration::from_hours(7 * 24);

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
    take_apart(db, message, None, now)
}

/// Removes what was made from this message, unless it was made from exactly what `now_says`.
///
/// If all other messages of a topic stay for a while, the whole topic goes, and they are summarized
/// again, which is noted on them. After 90 days that is impossible, and shortly before too uncertain: then
/// only what cites this message goes.
pub(super) fn take_apart(
    db: &Connection,
    message: MessageId,
    now_says: Option<&Fingerprint>,
    now: Timestamp,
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
        // A note of what was read, for decisions that stay: they would be found once more without it.
        let is_note = db
            .prepare_cached("SELECT 1 FROM topics WHERE id = ?1 AND hidden_at IS NOT NULL")?
            .exists([topic])?
            && has_decisions(db, topic)?;
        let can_build_again = !is_note
            && !db
                .prepare_cached(
                    "SELECT 1 FROM topic_messages AS s WHERE s.topic_id = ?1 AND s.message_id <> ?2
                     AND NOT EXISTS (SELECT 1 FROM messages AS m
                         WHERE m.id = s.message_id AND m.expires_at > ?3)",
                )?
                .exists([topic, id, to_ms(now + TOO_LATE_TO_REBUILD)])?;
        db.prepare_cached(
            "UPDATE messages SET rebuilt_at = 0 WHERE rebuilt_at IS NULL
                 AND id IN (SELECT message_id FROM topic_messages WHERE topic_id = ?1)",
        )?
        .execute([topic])?;
        if !can_build_again {
            reduce(db, topic, id)?;
        }
        db.prepare_cached("DELETE FROM topics WHERE id = ?1")?.execute([topic])?;
    }
    Ok(())
}

/// Whether a decision rests on a message of this topic. One that stayed is no longer tied to the topic.
fn has_decisions(db: &Connection, topic: i64) -> rusqlite::Result<bool> {
    db.prepare_cached(
        "SELECT 1 FROM decision_sources AS d JOIN topic_messages AS s ON s.message_id = d.message_id
         WHERE s.topic_id = ?1",
    )?
    .exists([topic])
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
    let new = if claims.is_empty() && !has_decisions(db, topic)? {
        None
    } else {
        // Without claims it is hidden, and only says that its messages were read: otherwise the decisions
        // that stay would be found once more.
        db.prepare_cached(
            "INSERT INTO topics (channel_id, parent_id, title, summary, first_message_at,
                 last_message_at, created_at, hidden_at)
             SELECT channel_id, parent_id, ?2, ?3, first_message_at, last_message_at, created_at,
                 iif(?3 = '', created_at, hidden_at) FROM topics WHERE id = ?1",
        )?
        .execute(params![topic, REDUCED_TITLE, claims.join(" ")])?;
        Some(db.last_insert_rowid())
    };
    // A hidden topic is removed after 90 days, and decisions stay.
    db.prepare_cached("UPDATE decisions SET topic_id = ?2 WHERE topic_id = ?1")?
        .execute(params![topic, new.filter(|_| !claims.is_empty())])?;
    let Some(new) = new else { return Ok(()) };
    db.prepare_cached("UPDATE claims SET topic_id = ?2 WHERE topic_id = ?1")?
        .execute([topic, new])?;
    db.prepare_cached(
        "UPDATE topic_messages SET topic_id = ?2 WHERE topic_id = ?1 AND message_id <> ?3",
    )?
    .execute([topic, new, message])?;
    Ok(())
}
