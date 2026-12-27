//! Work that has to survive a restart. A job row is one run: unique per schedule and occurrence, so
//! planning it twice is harmless, and claimed by a lease, so two runners never both have it.

use crate::{DbContext, Store, from_ms, to_ms};
use dobby_core::{Error, ErrorKind, Result, ids::JobId};
use jiff::{SignedDuration, Timestamp};
use rusqlite::{Connection, OptionalExtension, named_params, params};
use serde_json::Value;

const KEEP_FINISHED: SignedDuration = SignedDuration::from_hours(24 * 90);

#[derive(Clone, Debug, PartialEq)]
pub struct NewJob {
    /// The registered job that handles it.
    pub name: &'static str,
    /// What the run is about, for example `reminder:12`.
    pub key: String,
    /// Which run of `key` this is. For a schedule, the time it is due.
    pub occurrence: Timestamp,
    pub run_at: Timestamp,
    /// IDs, not text: the handler reads what it needs when it runs.
    pub payload: Value,
    /// 1 for work that must not happen twice: after a crash it ends as `unknown`.
    pub max_attempts: u32,
}

/// Which jobs a runner takes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JobNames {
    Only(Vec<&'static str>),
    /// Everything else, so also a job that no feature has any more.
    AllBut(Vec<&'static str>),
}

/// Names one running process, so it cannot finish a job another took over.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeaseOwner(String);

impl LeaseOwner {
    pub fn new() -> Result<Self> {
        crate::random_hex().map(Self)
    }
}

/// `Debug` leaves the payload out.
#[derive(Clone, PartialEq)]
pub struct ClaimedJob {
    pub id: JobId,
    pub name: String,
    pub occurrence: Timestamp,
    /// When this try was due: later than `occurrence` after a retry, or when it was planned so.
    pub run_at: Timestamp,
    pub payload: Value,
    /// 1 for the first try.
    pub attempt: u32,
    pub max_attempts: u32,
    owner: LeaseOwner,
}

impl std::fmt::Debug for ClaimedJob {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClaimedJob")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("attempt", &self.attempt)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobOutcome {
    Done,
    /// Too late to be useful.
    Skipped,
    /// Fails instead when no attempts are left.
    RetryAt(Timestamp),
    Failed,
    /// It may have had its effect. Never run again.
    Unknown,
}

#[derive(Clone, Copy)]
pub struct Jobs<'a>(pub(crate) &'a Store);

impl Jobs<'_> {
    /// Adds one run. Returns false if that run of `key` was already there, whatever its state.
    pub async fn add(self, job: NewJob) -> Result<bool> {
        self.0.write("adding a job", move |db| insert(db, &job)).await
    }

    /// Adds these in one transaction. If a run of the same key waits already, it does for both: with
    /// all its tries again, and not later than the new one would be.
    pub async fn add_unless_waiting(self, new: Vec<NewJob>) -> Result<()> {
        self.0
            .write("adding jobs", move |db| {
                for mut job in new {
                    let waiting = db
                        .prepare_cached(
                            "UPDATE jobs SET run_at = min(run_at, ?2), attempts = 0
                             WHERE schedule_key = ?1 AND state = 'pending'",
                        )?
                        .execute(params![job.key, to_ms(job.run_at)])?;
                    if waiting > 0 {
                        continue;
                    }
                    let last: Option<i64> = db
                        .prepare_cached("SELECT max(occurrence) FROM jobs WHERE schedule_key = ?1")?
                        .query_row([&job.key], |row| row.get(0))?;
                    if let Some(last) = last {
                        // One that runs now may be past what the new one is for.
                        job.occurrence = job.occurrence.max(from_ms(last + 1)?);
                    }
                    insert(db, &job)?;
                }
                Ok(())
            })
            .await
    }

    /// Makes `next` the only planned run of its schedule after `now`, for example after the
    /// schedule's setting changed. Runs already due stay.
    pub async fn plan(self, next: NewJob, now: Timestamp) -> Result<()> {
        self.0
            .write("planning a job", move |db| {
                db.prepare_cached(
                    "DELETE FROM jobs WHERE schedule_key = ?1 AND occurrence <> ?2
                     AND state = 'pending' AND attempts = 0 AND run_at > ?3",
                )?
                .execute(params![next.key, to_ms(next.occurrence), to_ms(now)])?;
                insert(db, &next).map(drop)
            })
            .await
    }

    /// Cancels the runs of `key` that have not started.
    pub async fn cancel(self, key: String) -> Result<()> {
        self.0
            .write("cancelling jobs", move |db| {
                db.execute("DELETE FROM jobs WHERE schedule_key = ?1 AND state = 'pending'", [key])
                    .map(drop)
            })
            .await
    }

    /// Takes the job that is due longest, if any, until `lease` has passed. A job whose lease ran
    /// out is due again while it has attempts left.
    pub async fn claim(
        self,
        owner: &LeaseOwner,
        now: Timestamp,
        lease: SignedDuration,
        names: JobNames,
    ) -> Result<Option<ClaimedJob>> {
        let owner = owner.clone();
        let (names, only) = match names {
            JobNames::Only(names) => (names, true),
            JobNames::AllBut(names) => (names, false),
        };
        let names = Value::from(names).to_string();
        self.0
            .write("claiming a job", move |db| {
                db.prepare_cached(
                    "UPDATE jobs SET state = 'running', lease_owner = :owner, lease_until = :until,
                         attempts = attempts + 1
                     WHERE id = (
                         SELECT id FROM jobs
                         WHERE ((state = 'pending' AND run_at <= :now)
                                 OR (state = 'running' AND lease_until <= :now
                                     AND attempts < max_attempts))
                             AND (name IN (SELECT value FROM json_each(:names))) = :only
                         ORDER BY run_at, id LIMIT 1
                     )
                     RETURNING id, name, occurrence, payload, attempts, max_attempts,
                         run_at",
                )?
                .query_row(
                    named_params! {
                        ":owner": owner.0, ":until": to_ms(now + lease), ":now": to_ms(now),
                        ":names": names, ":only": only,
                    },
                    |row| {
                        let payload: String = row.get(3)?;
                        Ok(ClaimedJob {
                            id: JobId::new(row.get(0)?),
                            name: row.get(1)?,
                            occurrence: from_ms(row.get(2)?)?,
                            payload: serde_json::from_str(&payload).unwrap_or_default(),
                            attempt: row.get(4)?,
                            max_attempts: row.get(5)?,
                            run_at: from_ms(row.get(6)?)?,
                            owner: owner.clone(),
                        })
                    },
                )
                .optional()
            })
            .await
    }

    /// Records how a claimed job ended. A conflict means its lease ran out and it was taken over.
    pub async fn finish(self, job: &ClaimedJob, outcome: JobOutcome, now: Timestamp) -> Result<()> {
        let (state, run_at) = match outcome {
            JobOutcome::Done => ("done", None),
            JobOutcome::Skipped => ("skipped", None),
            JobOutcome::RetryAt(at) if job.attempt < job.max_attempts => ("pending", Some(at)),
            JobOutcome::RetryAt(_) | JobOutcome::Failed => ("failed", None),
            JobOutcome::Unknown => ("unknown", None),
        };
        let job = job.clone();
        self.0
            .transact("finishing a job", move |db| {
                let changed = db
                    .execute(
                        "UPDATE jobs SET state = :state, run_at = coalesce(:run_at, run_at),
                             lease_owner = NULL, lease_until = NULL,
                             finished_at = iif(:state = 'pending', NULL, :now)
                         WHERE id = :id AND state = 'running' AND lease_owner = :owner
                             AND attempts = :attempt",
                        named_params! {
                            ":state": state, ":run_at": run_at.map(to_ms), ":now": to_ms(now),
                            ":id": job.id.get(), ":owner": job.owner.0, ":attempt": job.attempt,
                        },
                    )
                    .context("finishing a job")?;
                if changed == 1 {
                    Ok(())
                } else {
                    Err(Error::new(ErrorKind::Conflict, "finishing a job"))
                }
            })
            .await
    }

    /// Closes jobs that crashed on their last attempt as `unknown`, returns how many, and forgets
    /// jobs finished 90 days ago.
    pub async fn tidy(self, now: Timestamp) -> Result<usize> {
        self.0
            .write("tidying jobs", move |db| {
                db.prepare_cached(
                    "DELETE FROM jobs WHERE state NOT IN ('pending', 'running')
                     AND finished_at < ?1",
                )?
                .execute([to_ms(now - KEEP_FINISHED)])?;
                db.prepare_cached(
                    "UPDATE jobs SET state = 'unknown', lease_owner = NULL, lease_until = NULL,
                         finished_at = ?1
                     WHERE state = 'running' AND lease_until <= ?1 AND attempts >= max_attempts",
                )?
                .execute([to_ms(now)])
            })
            .await
    }
}

pub(crate) fn insert(db: &Connection, job: &NewJob) -> rusqlite::Result<bool> {
    let added = db
        .prepare_cached(
            "INSERT INTO jobs (name, schedule_key, occurrence, payload, run_at, max_attempts)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (schedule_key, occurrence) DO NOTHING",
        )?
        .execute(params![
            job.name,
            job.key,
            to_ms(job.occurrence),
            job.payload.to_string(),
            to_ms(job.run_at),
            job.max_attempts,
        ])?;
    Ok(added == 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{at, store};
    use serde_json::json;

    const LEASE: SignedDuration = SignedDuration::from_secs(60);
    const ALL: JobNames = JobNames::AllBut(Vec::new());

    fn job(key: &str, due: i64, max_attempts: u32) -> NewJob {
        NewJob {
            name: "example",
            key: key.into(),
            occurrence: at(due),
            run_at: at(due),
            payload: json!({"id": 1}),
            max_attempts,
        }
    }

    #[tokio::test]
    async fn a_run_is_added_once_and_claimed_once() {
        let (store, _folder) = store();
        let (me, other) = (LeaseOwner::new().unwrap(), LeaseOwner::new().unwrap());
        assert!(store.jobs().add(job("a", 10, 3)).await.unwrap());
        assert!(!store.jobs().add(job("a", 10, 3)).await.unwrap());
        assert_eq!(store.jobs().claim(&me, at(9), LEASE, ALL).await.unwrap(), None);

        let jobs = store.jobs();
        let (first, second) = tokio::join!(
            jobs.claim(&me, at(10), LEASE, ALL),
            jobs.claim(&other, at(10), LEASE, ALL)
        );
        let claims: Vec<_> = [first.unwrap(), second.unwrap()].into_iter().flatten().collect();
        assert_eq!(claims.len(), 1);
        assert_eq!(claims[0].payload, json!({"id": 1}));
        jobs.finish(&claims[0], JobOutcome::Done, at(11)).await.unwrap();
        assert!(jobs.finish(&claims[0], JobOutcome::Done, at(11)).await.is_err());
        assert!(!jobs.add(job("a", 10, 3)).await.unwrap(), "a finished run is not repeated");
    }

    #[tokio::test]
    async fn a_run_that_waits_already_does_for_a_second_one() {
        let (store, _folder) = store();
        let (jobs, me) = (store.jobs(), LeaseOwner::new().unwrap());
        let next = async |now| jobs.claim(&me, at(now), LEASE, ALL).await.unwrap();
        jobs.add_unless_waiting(vec![job("a", 10, 2), job("b", 11, 2)]).await.unwrap();
        jobs.add_unless_waiting(vec![job("a", 10, 2)]).await.unwrap();
        let first = next(12).await.unwrap();
        // It failed once and would wait long: the second one hurries it.
        jobs.finish(&first, JobOutcome::RetryAt(at(900)), at(12)).await.unwrap();
        jobs.add_unless_waiting(vec![job("a", 13, 2)]).await.unwrap();
        assert_ne!(next(13).await.unwrap().id, first.id, "the other key");
        let again = next(13).await.unwrap();
        assert_eq!((again.id, again.attempt), (first.id, 1));
        assert_eq!(next(13).await, None);
        // It runs now, so it does not count, not even for the same occurrence.
        jobs.add_unless_waiting(vec![job("a", 10, 2)]).await.unwrap();
        let second = next(13).await.unwrap();
        assert!(second.id != first.id && second.occurrence > first.occurrence);
    }

    #[tokio::test]
    async fn two_runners_share_the_jobs_by_name() {
        let (store, _folder) = store();
        let (jobs, me) = (store.jobs(), LeaseOwner::new().unwrap());
        jobs.add(NewJob { run_at: at(20), ..job("a", 10, 3) }).await.unwrap();
        let claim = |names| jobs.claim(&me, at(20), LEASE, names);
        assert_eq!(claim(JobNames::Only(vec!["other"])).await.unwrap(), None);
        assert_eq!(claim(JobNames::AllBut(vec!["example"])).await.unwrap(), None);
        let claimed = claim(JobNames::Only(vec!["example"])).await.unwrap().unwrap();
        assert_eq!((claimed.occurrence, claimed.run_at), (at(10), at(20)));
    }

    #[tokio::test]
    async fn an_expired_lease_is_taken_over_and_the_loser_cannot_finish() {
        let (store, _folder) = store();
        let (jobs, me, other) =
            (store.jobs(), LeaseOwner::new().unwrap(), LeaseOwner::new().unwrap());
        jobs.add(job("a", 10, 2)).await.unwrap();
        let lost = jobs.claim(&me, at(10), LEASE, ALL).await.unwrap().unwrap();
        assert_eq!(jobs.claim(&other, at(69), LEASE, ALL).await.unwrap(), None);
        let taken = jobs.claim(&other, at(70), LEASE, ALL).await.unwrap().unwrap();
        assert_eq!((taken.id, taken.attempt), (lost.id, 2));
        let error = jobs.finish(&lost, JobOutcome::Done, at(71)).await.unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Conflict);
        jobs.finish(&taken, JobOutcome::RetryAt(at(99)), at(71)).await.unwrap();
        assert_eq!(jobs.claim(&me, at(100), LEASE, ALL).await.unwrap(), None, "no attempts left");
    }

    #[tokio::test]
    async fn a_crash_on_the_last_attempt_is_unknown_not_repeated() {
        let (store, _folder) = store();
        let (jobs, me) = (store.jobs(), LeaseOwner::new().unwrap());
        jobs.add(job("once", 10, 1)).await.unwrap();
        jobs.claim(&me, at(10), LEASE, ALL).await.unwrap().unwrap();
        assert_eq!(jobs.claim(&me, at(200), LEASE, ALL).await.unwrap(), None);
        assert_eq!(jobs.tidy(at(200)).await.unwrap(), 1);
        assert_eq!(jobs.claim(&me, at(300), LEASE, ALL).await.unwrap(), None);
        let after_90_days = at(200) + KEEP_FINISHED + SignedDuration::from_secs(1);
        jobs.tidy(after_90_days).await.unwrap();
        assert!(jobs.add(job("once", 10, 1)).await.unwrap(), "forgotten after 90 days");
    }

    #[tokio::test]
    async fn a_new_plan_replaces_the_future_and_keeps_what_is_due() {
        let (store, _folder) = store();
        let (jobs, me) = (store.jobs(), LeaseOwner::new().unwrap());
        for (due, now) in [(10, 0), (20, 15), (30, 16)] {
            jobs.plan(job("digest", due, 1), at(now)).await.unwrap();
        }
        let mut due = Vec::new();
        while let Some(job) = jobs.claim(&me, at(100), LEASE, ALL).await.unwrap() {
            due.push(job.occurrence.as_second());
        }
        assert_eq!(due, [10, 30]);
        jobs.add(job("reminder:1", 200, 1)).await.unwrap();
        jobs.cancel("reminder:1".into()).await.unwrap();
        assert_eq!(jobs.claim(&me, at(300), LEASE, ALL).await.unwrap(), None);
    }
}
