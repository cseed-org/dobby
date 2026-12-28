//! Which weekly digests were posted.

use crate::{RESTORED_AT, Store, from_ms, to_ms};
use dobby_core::Result;
use jiff::{SignedDuration, Timestamp};
use rusqlite::{OptionalExtension, params};

/// How the last digest ended, for Dobby's page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LastDigest {
    pub due: Timestamp,
    pub end: DigestEnd,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DigestEnd {
    Posted,
    /// For example because its channel is gone, Dobby may not write there, or Dobby was off too long.
    NotPosted,
    /// Discord didn't answer. Dobby doesn't try again, so that nobody reads it twice.
    Unsure,
}

#[derive(Clone, Copy)]
pub struct Digests<'a>(pub(crate) &'a Store);

impl Digests<'_> {
    /// Marks this digest as posted, and returns false if it was already. Post it only after a true.
    pub async fn claim(self, occurrence: Timestamp, now: Timestamp) -> Result<bool> {
        self.0
            .write("claiming a digest", move |db| {
                let added = db.execute(
                    "INSERT INTO digests VALUES (?1, ?2) ON CONFLICT (occurrence) DO NOTHING",
                    params![to_ms(occurrence), to_ms(now)],
                )?;
                Ok(added == 1)
            })
            .await
    }

    /// It was certainly not posted.
    pub async fn release(self, occurrence: Timestamp) -> Result<()> {
        self.0
            .write("releasing a digest", move |db| {
                db.execute("DELETE FROM digests WHERE occurrence = ?1", [to_ms(occurrence)])
                    .map(drop)
            })
            .await
    }

    /// How the last one ended, from the last 90 days. A week with nothing to say doesn't count, and
    /// neither does one that Dobby still tries to post. Nor one from before a restore: the backup can't
    /// say how it ended.
    pub async fn last(self) -> Result<Option<LastDigest>> {
        let restored_at = self.0.settings().get(&RESTORED_AT).await?.map_or(i64::MIN, to_ms);
        self.0
            .read("reading how the last digest ended", move |db| {
                // The job is planned under its own name.
                let last: Option<(i64, bool, bool)> = db
                    .query_row(
                        "SELECT j.occurrence, j.state = 'done', d.occurrence IS NOT NULL
                         FROM jobs AS j LEFT JOIN digests AS d ON d.occurrence = j.occurrence
                         WHERE j.schedule_key = 'digest' AND j.state NOT IN ('pending', 'running')
                             AND (j.state <> 'done' OR d.occurrence IS NOT NULL)
                             AND j.occurrence > ?1
                         ORDER BY j.occurrence DESC LIMIT 1",
                        [restored_at],
                        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                    )
                    .optional()?;
                last.map(|(due, is_done, is_claimed)| {
                    let end = match (is_claimed, is_done) {
                        (true, true) => DigestEnd::Posted,
                        (true, false) => DigestEnd::Unsure,
                        (false, _) => DigestEnd::NotPosted,
                    };
                    Ok(LastDigest { due: from_ms(due)?, end })
                })
                .transpose()
            })
            .await
    }

    /// Whether another one was due less than `apart` before or after this, and was posted. A move to
    /// another time zone can leave two for one week, and either can come first.
    pub async fn is_near_another(
        self,
        occurrence: Timestamp,
        apart: SignedDuration,
    ) -> Result<bool> {
        self.0
            .read("looking for a digest close by", move |db| {
                db.query_row(
                    "SELECT EXISTS (SELECT 1 FROM digests
                         WHERE occurrence > ?2 AND occurrence < ?3 AND occurrence <> ?1)",
                    params![
                        to_ms(occurrence),
                        to_ms(occurrence - apart),
                        to_ms(occurrence + apart)
                    ],
                    |row| row.get(0),
                )
            })
            .await
    }

    /// When the last one before this was due.
    pub async fn previous(self, occurrence: Timestamp) -> Result<Option<Timestamp>> {
        self.0
            .read("finding the last digest", move |db| {
                let last: Option<i64> = db.query_row(
                    "SELECT max(occurrence) FROM digests WHERE occurrence < ?1",
                    [to_ms(occurrence)],
                    |row| row.get(0),
                )?;
                last.map(from_ms).transpose()
            })
            .await
    }
}

#[cfg(test)]
mod tests {
    use crate::testing::{at, store};
    use jiff::SignedDuration;

    #[tokio::test]
    async fn a_digest_is_claimed_once() {
        let (store, _folder) = store();
        let digests = store.digests();
        assert!(digests.claim(at(10), at(11)).await.unwrap());
        assert!(!digests.claim(at(10), at(12)).await.unwrap());
        assert_eq!(digests.previous(at(10)).await.unwrap(), None);
        assert_eq!(digests.previous(at(20)).await.unwrap(), Some(at(10)));
        digests.release(at(10)).await.unwrap();
        assert!(digests.claim(at(10), at(13)).await.unwrap());
    }

    #[tokio::test]
    async fn one_close_by_is_found_on_either_side_but_not_itself() {
        let (store, _folder) = store();
        let digests = store.digests();
        digests.claim(at(100), at(100)).await.unwrap();
        let apart = at(110).duration_since(at(100));
        assert_eq!(apart, SignedDuration::from_secs(10));
        for (due, is_near) in [(90, false), (91, true), (100, false), (109, true), (110, false)] {
            assert_eq!(digests.is_near_another(at(due), apart).await.unwrap(), is_near, "{due}");
        }
    }
}
