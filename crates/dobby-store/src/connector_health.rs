//! How calls to connected services went, counted by hour.

use crate::{Store, from_ms, to_ms};
use dobby_core::{Result, ports::connectors::Service};
use jiff::Timestamp;
use rusqlite::params;

const HOUR_MS: i64 = 60 * 60 * 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HealthHour {
    pub service: Service,
    /// When it began.
    pub hour: Timestamp,
    pub worked: u32,
    pub failed: u32,
    pub last_worked: Option<Timestamp>,
    pub last_failed: Option<Timestamp>,
}

#[derive(Clone, Copy)]
pub struct ConnectorHealth<'a>(pub(crate) &'a Store);

fn start_of_hour(time: Timestamp) -> i64 {
    to_ms(time).div_euclid(HOUR_MS) * HOUR_MS
}

impl ConnectorHealth<'_> {
    /// Counts one call.
    pub async fn count(self, service: Service, worked: bool, now: Timestamp) -> Result<()> {
        let hour = start_of_hour(now);
        self.0
            .write("counting a call to a service", move |db| {
                db.prepare_cached(
                    "INSERT INTO connector_health
                         (service, hour, worked, failed, last_worked_at, last_failed_at)
                     VALUES (?1, ?2, ?3, 1 - ?3, iif(?3, ?4, NULL), iif(?3, NULL, ?4))
                     ON CONFLICT (service, hour) DO UPDATE SET
                         worked = worked + excluded.worked,
                         failed = failed + excluded.failed,
                         last_worked_at = coalesce(excluded.last_worked_at, last_worked_at),
                         last_failed_at = coalesce(excluded.last_failed_at, last_failed_at)",
                )?
                .execute(params![service.as_str(), hour, worked, to_ms(now)])?;
                Ok(())
            })
            .await
    }

    /// Forgets the hours before the one `time` is in.
    pub async fn forget_before(self, time: Timestamp) -> Result<()> {
        self.0
            .write("forgetting how services did", move |db| {
                db.execute("DELETE FROM connector_health WHERE hour < ?1", [start_of_hour(time)])?;
                Ok(())
            })
            .await
    }

    /// The hours from the one `from` is in, oldest first.
    pub async fn since(self, from: Timestamp) -> Result<Vec<HealthHour>> {
        let rows = self
            .0
            .read("reading how services did", move |db| {
                db.prepare_cached(
                    "SELECT service, hour, worked, failed, last_worked_at, last_failed_at
                     FROM connector_health WHERE hour >= ?1 ORDER BY hour, service",
                )?
                .query_map([start_of_hour(from)], |row| {
                    let time = |value: Option<i64>| value.map(from_ms).transpose();
                    // A service that an older version of Dobby had is left out.
                    let Some(service) = Service::parse(&row.get::<_, String>(0)?) else {
                        return Ok(None);
                    };
                    Ok(Some(HealthHour {
                        service,
                        hour: from_ms(row.get(1)?)?,
                        worked: row.get(2)?,
                        failed: row.get(3)?,
                        last_worked: time(row.get(4)?)?,
                        last_failed: time(row.get(5)?)?,
                    }))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()
            })
            .await?;
        Ok(rows.into_iter().flatten().collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{at, store};

    #[tokio::test]
    async fn calls_are_counted_by_service_and_hour_and_then_forgotten() {
        let (store, _folder) = store();
        let count =
            |service, worked, seconds| store.connector_health().count(service, worked, at(seconds));
        for (worked, seconds) in [(true, 3600), (false, 3700), (true, 3800), (false, 7200)] {
            count(Service::Notion, worked, seconds).await.unwrap();
        }
        count(Service::Luma, true, 7300).await.unwrap();
        let hour = |service, hour, worked, failed, last_worked: Option<i64>, last_failed| {
            let last_failed: Option<i64> = last_failed;
            HealthHour {
                service,
                hour: at(hour),
                worked,
                failed,
                last_worked: last_worked.map(at),
                last_failed: last_failed.map(at),
            }
        };
        let first = hour(Service::Notion, 3600, 2, 1, Some(3800), Some(3700));
        let luma = hour(Service::Luma, 7200, 1, 0, Some(7300), None);
        let second = hour(Service::Notion, 7200, 0, 1, None, Some(7200));
        let since = |seconds| store.connector_health().since(at(seconds));
        assert_eq!(since(3700).await.unwrap(), [first, luma, second]);
        assert_eq!(since(7200).await.unwrap(), [luma, second]);

        store.connector_health().forget_before(at(7300)).await.unwrap();
        assert_eq!(since(0).await.unwrap(), [luma, second]);
    }
}
