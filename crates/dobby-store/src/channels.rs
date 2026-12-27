//! Which channels Dobby remembers. An admin turns each one on, on Dobby's page.

use crate::{Reindex, Store, audit, from_db, from_ms, to_db, to_ms};
use dobby_core::{
    Result,
    ids::{ChannelId, UserId},
};
use jiff::Timestamp;
use rusqlite::{Connection, params};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy)]
pub struct Channels<'a>(pub(crate) &'a Store);

impl Channels<'_> {
    /// Each with the time it was turned on, which tells whether it was off in between.
    pub async fn remembered(self) -> Result<BTreeMap<ChannelId, Timestamp>> {
        self.0
            .read("reading the remembered channels", |db| {
                db.prepare_cached("SELECT channel_id, enabled_at FROM memory_channels")?
                    .query_map([], |row| {
                        Ok((ChannelId::new(from_db(row.get(0)?)), from_ms(row.get(1)?)?))
                    })?
                    .collect()
            })
            .await
    }

    /// Starts to remember these channels. One that is remembered already stays as it is. Pass channels
    /// that Discord just listed: if one was taken for deleted before, that was wrong.
    pub async fn remember(
        self,
        channels: BTreeSet<ChannelId>,
        by: UserId,
        now: Timestamp,
    ) -> Result<()> {
        self.0
            .write("turning memory on", move |db| {
                for channel in channels {
                    let added = db.execute(
                        "INSERT OR IGNORE INTO memory_channels (channel_id, enabled_by, enabled_at)
                         VALUES (?1, ?2, ?3)",
                        params![to_db(channel.get()), to_db(by.get()), to_ms(now)],
                    )?;
                    db.execute(
                        "DELETE FROM deleted_channels WHERE channel_id = ?1",
                        [to_db(channel.get())],
                    )?;
                    if added > 0 {
                        let subject = format!("channel:{channel}");
                        audit::insert(db, now, Some(by), "memory.on", &subject, "done")?;
                    }
                }
                Ok(())
            })
            .await
    }

    /// Stops remembering these channels and removes what is kept from them and their threads: the
    /// messages, the summaries and decisions made from them, and which of them a task came from. Tasks
    /// stay: they are their owners', and so do a meeting's decisions. `by` is who turned them off, or
    /// `None` for Dobby itself. After an error, call it again: the channels can be off already.
    ///
    /// Work that is running meanwhile can still hold a channel's text. Whatever stores something made
    /// from messages must check, in the transaction that stores it, that the channel is remembered since
    /// the same moment as when the work began: see [`remembered`](Self::remembered).
    pub async fn forget(
        self,
        channels: BTreeSet<ChannelId>,
        by: impl Into<Option<UserId>>,
        now: Timestamp,
    ) -> Result<()> {
        let by = by.into();
        self.0
            .purge("turning memory off", Reindex::Now, move |db| {
                for channel in channels {
                    if remove(db, channel, false, now)? {
                        let subject = format!("channel:{channel}");
                        audit::insert(db, now, by, "memory.off", &subject, "done")?;
                    }
                }
                Ok(())
            })
            .await
    }
}

/// Removes all that came from a channel and its threads, also for a channel that is off: something may
/// have been stored since. Returns whether it was on. A meeting's decisions are the meeting's, and only
/// go with a channel that is gone from Discord.
pub(crate) fn remove(
    db: &Connection,
    channel: ChannelId,
    with_meetings: bool,
    now: Timestamp,
) -> rusqlite::Result<bool> {
    let id = to_db(channel.get());
    let was_on = db.execute("DELETE FROM memory_channels WHERE channel_id = ?1", [id])? > 0;
    // While the messages, topics and decisions are still here to find these by.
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
    // Another channel's decision that one of these replaced is not current again.
    db.execute(
        "UPDATE decisions SET hidden_at = ?2
         WHERE hidden_at IS NULL AND superseded_by IN (
             SELECT id FROM decisions WHERE (channel_id = ?1 OR parent_id = ?1)
                 AND (?3 OR meeting_id IS NULL)
         )",
        params![id, to_ms(now), with_meetings],
    )?;
    db.execute(
        "DELETE FROM decisions WHERE (channel_id = ?1 OR parent_id = ?1)
             AND (?2 OR meeting_id IS NULL)",
        params![id, with_meetings],
    )?;
    for table in ["messages", "topics"] {
        db.execute(&format!("DELETE FROM {table} WHERE channel_id = ?1 OR parent_id = ?1"), [id])?;
    }
    // Last, because removing a decision adds to it.
    db.execute("DELETE FROM replaced_sources WHERE channel_id = ?1 OR parent_id = ?1", [id])?;
    Ok(was_on)
}

#[cfg(test)]
mod tests;
