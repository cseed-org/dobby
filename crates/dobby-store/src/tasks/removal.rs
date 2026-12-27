//! Deleting tasks, and what follows when the messages they came from change. Always with
//! `Store::purge`, so that no copy of a title is left in the files.

use super::{DAY, KEEP_CLOSED, Tasks, no_such_task, record};
use crate::{Reindex, to_db, to_ms};
use dobby_core::{
    Result, Sensitive,
    ids::{ChannelId, MessageId, TaskId, UserId},
};
use jiff::Timestamp;
use rusqlite::{Connection, OptionalExtension, params};

impl Tasks<'_> {
    /// Deletes a task for good, and returns its title: its owner any time, whoever proposed it only
    /// while nobody has it.
    pub async fn remove(self, id: TaskId, person: UserId, now: Timestamp) -> Result<Sensitive> {
        let filter = "(owner_id = ?2 AND state IN ('accepted', 'done'))
             OR (created_by = ?2 AND state IN ('offered', 'declined', 'cancelled'))";
        self.delete(id, filter, person, person, now).await
    }

    /// As [`remove`](Self::remove), for a task of someone who can't do it any more. The caller checks
    /// that, and that `by` may.
    pub async fn remove_left(
        self,
        id: TaskId,
        owner: UserId,
        by: UserId,
        now: Timestamp,
    ) -> Result<Sensitive> {
        self.delete(id, "owner_id = ?2", owner, by, now).await
    }

    async fn delete(
        self,
        id: TaskId,
        filter: &'static str,
        person: UserId,
        by: UserId,
        now: Timestamp,
    ) -> Result<Sensitive> {
        const CONTEXT: &str = "removing a task";
        let title: Option<String> = self
            .0
            .purge(CONTEXT, Reindex::Soon, move |db| {
                let sql = format!("DELETE FROM tasks WHERE id = ?1 AND ({filter}) RETURNING title");
                let title = db
                    .query_row(&sql, params![id.get(), to_db(person.get())], |row| row.get(0))
                    .optional()?;
                if title.is_some() {
                    record(db, now, by, "task.remove", id)?;
                }
                Ok(title)
            })
            .await?;
        title.map(Sensitive::from).ok_or(no_such_task(CONTEXT))
    }

    /// Deletes tasks that were finished or declined 30 days ago, and what is left of the offers of
    /// deleted tasks once it no longer counts for the limit of a day.
    pub async fn tidy(self, now: Timestamp) -> Result<()> {
        const OLD: &str = "state IN ('done', 'declined', 'cancelled') AND updated_at <= ?1";
        const CONTEXT: &str = "deleting old tasks";
        let before = to_ms(now - KEEP_CLOSED);
        let find = move |db: &Connection| {
            db.prepare(&format!("SELECT 1 FROM tasks WHERE {OLD}"))?.exists([before])
        };
        if self.0.read(CONTEXT, find).await? {
            let delete = format!("DELETE FROM tasks WHERE {OLD}");
            self.0
                .purge(CONTEXT, Reindex::Soon, move |db| db.execute(&delete, [before]).map(drop))
                .await?;
        }
        self.0
            .write(CONTEXT, move |db| {
                db.execute(
                    "DELETE FROM task_offers WHERE task_id IS NULL AND created_at <= ?1",
                    [to_ms(now - DAY)],
                )
                .map(drop)
            })
            .await
    }

    /// These messages were edited or deleted. What nobody accepted goes with them. A task that someone
    /// accepted is theirs and stays, but only for them: it is in no digest from now on.
    pub async fn sources_changed(self, messages: Vec<MessageId>) -> Result<()> {
        let ids: Vec<i64> = messages.iter().map(|id| to_db(id.get())).collect();
        let ids = serde_json::Value::from(ids).to_string();
        let filter = "id IN (SELECT task_id FROM task_sources
                          WHERE message_id IN (SELECT value FROM json_each(?1)))";
        self.forget_places(filter, "1", ids).await
    }

    /// As [`sources_changed`](Self::sources_changed), for a deleted channel or thread.
    pub async fn channel_deleted(self, channel: ChannelId) -> Result<()> {
        self.forget_places(
            "?1 IN (channel_id, parent_id)",
            "id IN (SELECT task_id FROM task_sources)",
            to_db(channel.get()),
        )
        .await
    }

    async fn forget_places(
        self,
        touched: &'static str,
        derived: &'static str,
        value: impl rusqlite::ToSql + Send + 'static,
    ) -> Result<()> {
        const CONTEXT: &str = "following a changed message";
        let find = move |db: &Connection| -> rusqlite::Result<Vec<(i64, bool)>> {
            db.prepare(&format!("SELECT id, {derived} FROM tasks WHERE {touched}"))?
                .query_map([&value], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect()
        };
        let tasks = self.0.read(CONTEXT, find).await?;
        if tasks.is_empty() {
            return Ok(());
        }
        self.0
            .purge(CONTEXT, Reindex::Soon, move |db| {
                tasks.iter().try_for_each(|(id, is_derived)| forget_place(db, *id, *is_derived))
            })
            .await
    }
}

/// What nobody accepted goes if it is `derived` from messages. Anything else stays with its owner only.
fn forget_place(db: &Connection, id: i64, derived: bool) -> rusqlite::Result<()> {
    if derived {
        db.execute("DELETE FROM tasks WHERE id = ?1 AND state IN ('offered', 'declined')", [id])?;
    }
    db.execute("UPDATE tasks SET channel_id = NULL, parent_id = NULL WHERE id = ?1", [id])?;
    db.execute("DELETE FROM task_sources WHERE task_id = ?1", [id]).map(drop)
}

/// For a channel Dobby stops remembering: as if its messages and those of its threads were deleted.
/// What people typed there themselves doesn't come from its memory, and stays. Call it while the
/// messages are still there, inside `Store::purge`.
pub(crate) fn forget_channel(db: &Connection, channel: i64) -> rusqlite::Result<()> {
    let tasks: Vec<i64> = db
        .prepare(
            "SELECT DISTINCT t.id FROM tasks AS t JOIN task_sources AS s ON s.task_id = t.id
             WHERE t.channel_id = ?1 OR t.parent_id = ?1
                 OR s.message_id IN (SELECT id FROM messages WHERE channel_id = ?1 OR parent_id = ?1)",
        )?
        .query_map([channel], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    tasks.into_iter().try_for_each(|id| forget_place(db, id, true))
}
