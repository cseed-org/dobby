//! Which channels Dobby remembers. An admin turns each one on, on Dobby's page.

use crate::{Store, audit, from_db, to_db, to_ms};
use dobby_core::{
    Result,
    ids::{ChannelId, UserId},
};
use jiff::Timestamp;
use rusqlite::params;
use std::collections::BTreeSet;

#[derive(Clone, Copy)]
pub struct Channels<'a>(pub(crate) &'a Store);

impl Channels<'_> {
    pub async fn remembered(self) -> Result<BTreeSet<ChannelId>> {
        self.0
            .read("reading the remembered channels", |db| {
                db.prepare_cached("SELECT channel_id FROM memory_channels")?
                    .query_map([], |row| Ok(ChannelId::new(from_db(row.get(0)?))))?
                    .collect()
            })
            .await
    }

    /// Starts to remember these channels. One that is remembered already stays as it is.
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
    /// messages, and the summaries and decisions made from them. Tasks stay: they are their owners'.
    pub async fn forget(
        self,
        channels: BTreeSet<ChannelId>,
        by: UserId,
        now: Timestamp,
    ) -> Result<()> {
        self.0
            .purge("turning memory off", move |db| {
                for channel in channels {
                    let id = to_db(channel.get());
                    if db.execute("DELETE FROM memory_channels WHERE channel_id = ?1", [id])? == 0 {
                        continue;
                    }
                    for table in ["messages", "topics", "decisions"] {
                        db.execute(
                            &format!("DELETE FROM {table} WHERE channel_id = ?1 OR parent_id = ?1"),
                            [id],
                        )?;
                    }
                    let subject = format!("channel:{channel}");
                    audit::insert(db, now, Some(by), "memory.off", &subject, "done")?;
                }
                Ok(())
            })
            .await
    }
}

#[cfg(test)]
mod tests;
