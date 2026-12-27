//! Which reminders are due. A task's next one is moved on in the same transaction that hands it out,
//! before it is sent: whatever happens afterwards, nobody gets it twice.

use super::{Task, Tasks, first_reminder, reachable, select};
use crate::{from_db, to_db};
use dobby_core::{
    Result,
    ids::{ChannelId, UserId},
    ports::discord::ChannelPlace,
    visibility::VisibleChannels,
};
use jiff::civil::Date;
use rusqlite::{Connection, params};
use serde_json::Value;

impl Tasks<'_> {
    /// Who has something to be reminded of, wants DMs, and got none today.
    pub async fn to_remind(self, today: Date) -> Result<Vec<UserId>> {
        self.0
            .read("finding due reminders", move |db| {
                db.prepare_cached(
                    "SELECT DISTINCT t.owner_id FROM readable_tasks AS t
                     LEFT JOIN task_people AS p ON p.person_id = t.owner_id
                     WHERE t.state = 'accepted' AND t.remind_on <= ?1
                         AND p.muted_at IS NULL AND p.unreachable_at IS NULL
                         AND (p.reminded_on IS NULL OR p.reminded_on < ?1)
                     ORDER BY t.owner_id",
                )?
                .query_map([today.to_string()], |row| Ok(UserId::new(from_db(row.get(0)?))))?
                .collect()
            })
            .await
    }

    /// Takes everything the person is to be reminded of today. Send it now: nobody else gets it.
    pub async fn claim_reminders(self, person: UserId, today: Date) -> Result<Vec<Task>> {
        self.0
            .write("claiming reminders", move |db| {
                let (id, day) = (to_db(person.get()), today.to_string());
                let had_one = db
                    .prepare_cached(
                        "SELECT 1 FROM task_people WHERE person_id = ?1 AND reminded_on >= ?2",
                    )?
                    .exists(params![id, day])?;
                if had_one || !reachable(db, person)?.by_dm() {
                    return Ok(vec![]);
                }
                let filter = "t.owner_id = ?1 AND t.state = 'accepted' AND t.remind_on <= ?2";
                let tasks = select(db, filter, params![id, day])?;
                if tasks.is_empty() {
                    return Ok(tasks);
                }
                for task in &tasks {
                    let next = task.due.and_then(|due| first_reminder(due, today));
                    set_reminder(db, task.key.id.get(), next)?;
                }
                db.execute(
                    "INSERT INTO task_people (person_id, reminded_on) VALUES (?1, ?2)
                     ON CONFLICT (person_id) DO UPDATE SET reminded_on = excluded.reminded_on",
                    params![id, day],
                )?;
                Ok(tasks)
            })
            .await
    }

    /// The DM was certainly not sent, so it can be tried again today.
    pub async fn release_reminders(
        self,
        person: UserId,
        tasks: Vec<Task>,
        today: Date,
    ) -> Result<()> {
        self.0
            .write("releasing reminders", move |db| {
                for task in &tasks {
                    set_reminder(db, task.key.id.get(), Some(today))?;
                }
                db.execute(
                    "UPDATE task_people SET reminded_on = NULL WHERE person_id = ?1",
                    [to_db(person.get())],
                )
                .map(drop)
            })
            .await
    }

    /// Moves every reminder up to this day on, as if it had been sent. For the day of a restore: what
    /// was sent between the backup and then is not known. Harmless to repeat.
    pub async fn skip_reminders(self, through: Date) -> Result<()> {
        let day = through.to_string();
        self.0
            .write("skipping reminders after a restore", move |db| {
                for task in select(db, "t.state = 'accepted' AND t.remind_on <= ?1", [day])? {
                    let next = task.due.and_then(|due| first_reminder(due, through));
                    set_reminder(db, task.key.id.get(), next)?;
                }
                Ok(())
            })
            .await
    }

    /// Who has open tasks due by this day.
    pub async fn owners(self, until: Date) -> Result<Vec<UserId>> {
        self.0
            .read("finding the owners of due tasks", move |db| {
                db.prepare_cached(
                    "SELECT DISTINCT owner_id FROM readable_tasks
                     WHERE state = 'accepted' AND due_on <= ?1 AND channel_id IS NOT NULL",
                )?
                .query_map([until.to_string()], |row| Ok(UserId::new(from_db(row.get(0)?))))?
                .collect()
            })
            .await
    }

    /// Where the open tasks due by this day were made, to ask who can see those channels.
    pub async fn places(self, until: Date) -> Result<Vec<ChannelPlace>> {
        self.0
            .read("finding the channels of tasks", move |db| {
                db.prepare_cached(
                    "SELECT DISTINCT channel_id, parent_id FROM readable_tasks
                     WHERE state = 'accepted' AND due_on <= ?1 AND channel_id IS NOT NULL",
                )?
                .query_map([until.to_string()], |row| {
                    let channel = |id| ChannelId::new(from_db(id));
                    Ok(ChannelPlace {
                        id: channel(row.get(0)?),
                        parent: row.get::<_, Option<i64>>(1)?.map(channel),
                    })
                })?
                .collect()
            })
            .await
    }

    /// The accepted tasks due by this day that were made in these channels. A task whose message is
    /// known to be deleted is left out, and after a restore one whose message was not compared with
    /// Discord yet. Only here, because others read this: its owner keeps the task either way.
    pub async fn due_by(self, until: Date, channels: &VisibleChannels) -> Result<Vec<Task>> {
        let channels: Vec<i64> = channels.iter().map(|id| to_db(id.get())).collect();
        let channels = Value::from(channels).to_string();
        self.0
            .read("listing due tasks", move |db| {
                select(
                    db,
                    "t.state = 'accepted' AND t.due_on <= ?1
                     AND t.channel_id IN (SELECT value FROM json_each(?2))
                     AND NOT EXISTS (
                         SELECT 1 FROM task_sources AS s
                         WHERE s.task_id = t.id AND (
                             s.message_id IN (SELECT message_id FROM deleted_messages)
                             OR s.message_id IN (SELECT message_id FROM unchecked_messages)))",
                    params![until.to_string(), channels],
                )
            })
            .await
    }
}

fn set_reminder(db: &Connection, id: i64, day: Option<Date>) -> rusqlite::Result<()> {
    db.prepare_cached("UPDATE tasks SET remind_on = ?2 WHERE id = ?1")?
        .execute(params![id, day.map(|day| day.to_string())])
        .map(drop)
}

#[cfg(test)]
mod tests;
