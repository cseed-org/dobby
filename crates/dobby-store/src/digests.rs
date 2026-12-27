//! Which weekly digests were posted.

use crate::{Store, from_ms, to_ms};
use dobby_core::Result;
use jiff::Timestamp;
use rusqlite::params;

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
}
