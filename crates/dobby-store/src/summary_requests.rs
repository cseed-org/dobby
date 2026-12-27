//! How often the model was asked for summaries today. Kept, so that a restart gives no new allowance.

use crate::{Store, from_db, to_db};
use dobby_core::{Result, ids::ChannelId};
use jiff::civil::Date;
use rusqlite::params;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RequestCount {
    pub all: u32,
    /// Of these, for conversations that had a summary before.
    pub rebuilds: u32,
}

#[derive(Clone, Copy)]
pub struct SummaryRequests<'a>(pub(crate) &'a Store);

impl SummaryRequests<'_> {
    /// Counts one more for this channel, and forgets the days before.
    pub async fn count(self, day: Date, channel: ChannelId, is_rebuild: bool) -> Result<()> {
        self.0
            .write("counting a request for a summary", move |db| {
                let day = day.to_string();
                db.prepare_cached("DELETE FROM summary_requests WHERE day < ?1")?
                    .execute([&day])?;
                db.prepare_cached(
                    "INSERT INTO summary_requests VALUES (?1, ?2, 1, ?3)
                     ON CONFLICT DO UPDATE SET requests = requests + 1, rebuilds = rebuilds + ?3",
                )?
                .execute(params![day, to_db(channel.get()), is_rebuild])?;
                Ok(())
            })
            .await
    }

    /// By channel.
    pub async fn on(self, day: Date) -> Result<BTreeMap<ChannelId, RequestCount>> {
        self.0
            .read("reading how many summaries were asked for", move |db| {
                db.prepare_cached(
                    "SELECT channel_id, requests, rebuilds FROM summary_requests WHERE day = ?1",
                )?
                .query_map([day.to_string()], |row| {
                    let count = RequestCount { all: row.get(1)?, rebuilds: row.get(2)? };
                    Ok((ChannelId::new(from_db(row.get(0)?)), count))
                })?
                .collect()
            })
            .await
    }
}

#[cfg(test)]
mod tests {
    use crate::{RequestCount, Store, testing::store};
    use dobby_core::ids::ChannelId;
    use jiff::civil::date;

    #[tokio::test]
    async fn requests_are_counted_by_day_and_channel_across_a_restart() {
        let (store, folder) = store();
        let (one, other) = (ChannelId::new(2), ChannelId::new(3));
        let (today, tomorrow) = (date(2026, 12, 31), date(2027, 1, 1));
        let count = |all, rebuilds| RequestCount { all, rebuilds };
        for (channel, is_rebuild) in [(one, false), (one, true), (other, false)] {
            store.summary_requests().count(today, channel, is_rebuild).await.unwrap();
        }
        drop(store);
        let store = Store::open(&folder.path().join("dobby.sqlite3")).unwrap();
        let on = async |day| store.summary_requests().on(day).await.unwrap();
        assert_eq!(on(today).await, [(one, count(2, 1)), (other, count(1, 0))].into());
        assert!(on(tomorrow).await.is_empty());
        store.summary_requests().count(tomorrow, one, true).await.unwrap();
        assert_eq!(on(tomorrow).await, [(one, count(1, 1))].into());
        assert!(on(today).await.is_empty(), "the day before is forgotten");
    }
}
