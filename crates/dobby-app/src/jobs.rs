//! Background work: planning scheduled runs, claiming what is due, and running it.

use crate::App;
use async_trait::async_trait;
use dobby_core::{
    Error, Result,
    schedule::{MissedRun, Schedule},
};
use dobby_store::{ClaimedJob, JobOutcome, LeaseOwner, NewJob, Setting};
use jiff::SignedDuration;
use serde_json::Value;
use std::time::Duration;
use tokio::sync::watch;

/// A run is stopped after this long. The lease is longer, so nobody else starts it meanwhile.
const TIME_LIMIT: Duration = Duration::from_secs(5 * 60);
const LEASE: SignedDuration = SignedDuration::from_mins(6);

pub struct JobSpec {
    pub name: &'static str,
    pub when: When,
    pub missed: MissedRun,
    /// Use 1 for work that must not happen twice, such as sending a message: if Dobby stops in the
    /// middle, the run ends as unknown instead of repeating.
    pub max_attempts: u32,
    pub handler: Box<dyn JobHandler>,
}

pub enum When {
    /// Runs are added with `store.jobs().add`, for example one per reminder.
    OnDemand,
    Every(Schedule),
    /// The schedule in this setting. Nothing runs while it is unset.
    Setting(&'static Setting<Schedule>),
}

#[async_trait]
pub trait JobHandler: Send + Sync {
    async fn run(&self, app: &App, job: &ClaimedJob) -> Result<()>;
}

/// One loop, one job at a time.
pub struct JobRunner {
    owner: LeaseOwner,
    pause: Duration,
}

impl JobRunner {
    /// `pause` is how long it waits when nothing is due.
    pub fn new(pause: Duration) -> Result<Self> {
        Ok(Self { owner: LeaseOwner::new()?, pause })
    }

    /// Works until `stop` turns true. A job in progress finishes first.
    pub async fn run(&self, app: &App, mut stop: watch::Receiver<bool>) {
        while !*stop.borrow() {
            match self.tick(app).await {
                Ok(true) => continue,
                Ok(false) => {}
                Err(error) => tracing::error!(%error, "the job loop failed; trying again"),
            }
            // A closed channel means the process is ending.
            if let Ok(Err(_)) = tokio::time::timeout(self.pause, stop.changed()).await {
                return;
            }
        }
    }

    /// Plans the schedules and runs the job that is due longest. Returns whether there was one.
    pub async fn tick(&self, app: &App) -> Result<bool> {
        let jobs = app.services.store.jobs();
        let interrupted = jobs.tidy(app.now()).await?;
        if interrupted > 0 {
            tracing::warn!(interrupted, "jobs were cut off and may have had an effect");
        }
        self.plan(app).await?;
        let Some(job) = jobs.claim(&self.owner, app.now(), LEASE).await? else {
            return Ok(false);
        };
        let outcome = self.work(app, &job).await;
        tracing::info!(job = job.name, id = %job.id, ?outcome, "ran a job");
        jobs.finish(&job, outcome, app.now()).await?;
        Ok(true)
    }

    async fn plan(&self, app: &App) -> Result<()> {
        let now = app.now();
        for spec in app.registry.jobs() {
            let schedule = match &spec.when {
                When::OnDemand => continue,
                When::Every(schedule) => Some(schedule.clone()),
                When::Setting(setting) => app.services.store.settings().get(setting).await?,
            };
            let jobs = app.services.store.jobs();
            let Some(schedule) = schedule else {
                jobs.cancel(spec.name.to_owned()).await?;
                continue;
            };
            let next = match schedule.next_after(now) {
                Ok(next) => next,
                Err(error) => {
                    tracing::error!(job = spec.name, %error, "a job has a bad schedule");
                    continue;
                }
            };
            let run = NewJob {
                name: spec.name,
                key: spec.name.to_owned(),
                occurrence: next,
                run_at: next,
                payload: Value::Null,
                max_attempts: spec.max_attempts,
            };
            jobs.plan(run, now).await?;
        }
        Ok(())
    }

    async fn work(&self, app: &App, job: &ClaimedJob) -> JobOutcome {
        let Some(spec) = app.registry.job(&job.name) else {
            tracing::error!(job = job.name, "a stored job is no longer registered");
            return JobOutcome::Failed;
        };
        if !spec.missed.should_run(job.occurrence, app.now()) {
            return JobOutcome::Skipped;
        }
        let run = tokio::time::timeout(TIME_LIMIT, spec.handler.run(app, job)).await;
        let Err(error) = run.unwrap_or_else(|_| Err(Error::internal("running a job: too slow")))
        else {
            return JobOutcome::Done;
        };
        tracing::error!(job = job.name, attempt = job.attempt, %error, "a job failed");
        if job.attempt < job.max_attempts {
            // 1, 4, 9… minutes.
            let minutes = i64::from(job.attempt).pow(2);
            JobOutcome::RetryAt(app.now() + SignedDuration::from_mins(minutes))
        } else if error.kind().had_no_effect() {
            JobOutcome::Failed
        } else {
            JobOutcome::Unknown
        }
    }
}
