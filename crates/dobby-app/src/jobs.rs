//! Background work: planning scheduled runs, claiming what is due, and running it.

use crate::App;
use async_trait::async_trait;
use dobby_core::{
    Error, ErrorKind, Result,
    schedule::{MissedRun, Schedule},
};
use dobby_store::{ClaimedJob, JobNames, JobOutcome, LeaseOwner, NewJob, Setting};
use jiff::{SignedDuration, Timestamp};
use serde_json::Value;
use std::{
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};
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
    pub runner: Runner,
    pub handler: Box<dyn JobHandler>,
}

/// Each runner does one job at a time, so a slow one holds up only its own kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Runner {
    /// Reminders and everything else that is quick.
    Everyday,
    /// Work that waits for the model, which can take minutes to wake.
    Model,
    /// Reading much from Discord, which can take long and must hold up neither of the others.
    Reading,
}

pub enum When {
    /// Runs are added with [`App::add_job`], for example one per reminder.
    OnDemand,
    Every(Schedule),
    /// The schedule in this setting. Nothing runs while it is unset.
    Setting(&'static Setting<Schedule>),
}

#[async_trait]
pub trait JobHandler: Send + Sync {
    async fn run(&self, app: &App, job: &ClaimedJob) -> Result<()>;
}

impl App {
    /// Adds a run of an `OnDemand` job. `key` and `occurrence` say which run it is: a repeat of both
    /// is ignored and returns false. It starts at `run_at`, which may be later, for example after
    /// quiet hours. The payload holds IDs, not text.
    pub async fn add_job(
        &self,
        name: &str,
        key: String,
        occurrence: Timestamp,
        run_at: Timestamp,
        payload: Value,
    ) -> Result<bool> {
        let unknown = Error::new(ErrorKind::NotFound, "adding a job");
        let spec = self.registry.job(name).ok_or(unknown)?;
        let (name, max_attempts) = (spec.name, spec.max_attempts);
        let job = NewJob { name, key, occurrence, run_at, payload, max_attempts };
        self.services.store.jobs().add(job).await
    }

    /// Adds runs of an `OnDemand` job that are due now, all or none. A key that has a run waiting
    /// gets no second one.
    pub async fn add_jobs(&self, name: &str, runs: Vec<(String, Value)>) -> Result<()> {
        let unknown = Error::new(ErrorKind::NotFound, "adding jobs");
        let spec = self.registry.job(name).ok_or(unknown)?;
        let (name, max_attempts, now) = (spec.name, spec.max_attempts, self.now());
        let job = |(key, payload)| NewJob {
            name,
            key,
            occurrence: now,
            run_at: now,
            payload,
            max_attempts,
        };
        let jobs = runs.into_iter().map(job).collect();
        self.services.store.jobs().add_unless_waiting(jobs).await
    }
}

/// With simulated time, tells a test in a file up to when all scheduled work is done: how many times
/// it reported, and the time.
///
/// For each report the everyday runner looks first, because looking can add jobs for the others: it
/// plans the schedules and tries missed changes again. The others look after it. All look again for the
/// next report. So once a second new report is there, all saw everything the test did before it began
/// to wait, such as a new schedule.
pub struct IdleReport {
    file: PathBuf,
    state: Mutex<IdleState>,
}

#[derive(Default)]
struct IdleState {
    /// A look counts only if it began in the current round.
    round: u64,
    reports: u64,
    /// The everyday runner found nothing due at this time, in the round before.
    everyday: Option<Timestamp>,
    /// The runners besides the everyday one, and which of them found nothing since.
    others: Vec<Runner>,
    looked: Vec<Runner>,
}

impl IdleReport {
    pub fn new(file: PathBuf) -> Self {
        Self { file, state: Mutex::default() }
    }

    fn state(&self) -> MutexGuard<'_, IdleState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A finished job may have added another, for any runner.
    fn worked(&self) {
        self.state().begin_round(None);
    }

    /// `runner` began to look in this round, and found nothing due at `now`.
    fn idle(&self, runner: Runner, round: u64, now: Timestamp) {
        let mut state = self.state();
        if state.round != round {
            return;
        }
        match runner {
            // Not again for the same time: that would make the other's look old each time.
            Runner::Everyday if state.everyday != Some(now) => state.begin_round(Some(now)),
            Runner::Model | Runner::Reading if state.everyday == Some(now) => {
                if !state.looked.contains(&runner) {
                    state.looked.push(runner);
                }
                if state.looked.len() < state.others.len() {
                    return;
                }
                state.begin_round(None);
                state.reports += 1;
                // Not `clock.new`: the tests move the clock with that one.
                let new = self.file.with_extension("idle.new");
                let written = std::fs::write(&new, format!("{} {now}", state.reports));
                if written.and_then(|()| std::fs::rename(new, &self.file)).is_err() {
                    tracing::warn!("the idle report could not be written");
                }
            }
            Runner::Everyday | Runner::Model | Runner::Reading => {}
        }
    }
}

impl IdleState {
    fn begin_round(&mut self, everyday: Option<Timestamp>) {
        self.round += 1;
        self.everyday = everyday;
        self.looked.clear();
    }
}

/// One loop, one job at a time.
pub struct JobRunner {
    runner: Runner,
    owner: LeaseOwner,
    pause: Duration,
    report: Option<Arc<IdleReport>>,
}

impl JobRunner {
    /// `pause` is how long it waits when nothing is due.
    pub fn new(runner: Runner, pause: Duration) -> Result<Self> {
        Ok(Self { runner, owner: LeaseOwner::new()?, pause, report: None })
    }

    #[must_use]
    pub fn reporting(self, report: Option<Arc<IdleReport>>) -> Self {
        if let Some(report) = report.as_ref().filter(|_| self.runner != Runner::Everyday) {
            report.state().others.push(self.runner);
        }
        Self { report, ..self }
    }

    /// Works until `stop` turns true. A job in progress finishes first.
    pub async fn run(&self, app: &Arc<App>, mut stop: watch::Receiver<bool>) {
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

    /// Runs the job that is due longest, and returns whether there was one. The everyday runner also
    /// plans the schedules and retries what a listener missed.
    pub async fn tick(&self, app: &Arc<App>) -> Result<bool> {
        let round = self.report.as_ref().map(|report| report.state().round);
        let now = app.now();
        let jobs = app.services.store.jobs();
        if self.runner == Runner::Everyday {
            let interrupted = jobs.tidy(now).await?;
            if interrupted > 0 {
                tracing::warn!(interrupted, "jobs were cut off and may have had an effect");
            }
            if let Err(error) = app.retry_changes().await {
                tracing::error!(%error, "changes in Discord could not be tried again");
            }
            self.plan(app).await?;
        }
        let of = |mine: &dyn Fn(Runner) -> bool| {
            app.registry.jobs().filter(|spec| mine(spec.runner)).map(|spec| spec.name).collect()
        };
        let names = match self.runner {
            Runner::Everyday => JobNames::AllBut(of(&|runner| runner != Runner::Everyday)),
            Runner::Model | Runner::Reading => JobNames::Only(of(&|runner| runner == self.runner)),
        };
        let Some(job) = jobs.claim(&self.owner, app.now(), LEASE, names).await? else {
            if let (Some(report), Some(round)) = (&self.report, round) {
                report.idle(self.runner, round, now);
            }
            return Ok(false);
        };
        let outcome = self.work(app, &job).await;
        tracing::info!(job = job.name, id = %job.id, ?outcome, "ran a job");
        let recorded = jobs.finish(&job, outcome, app.now()).await;
        if let Some(report) = &self.report {
            report.worked();
        }
        recorded.map(|()| true)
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

    async fn work(&self, app: &Arc<App>, job: &ClaimedJob) -> JobOutcome {
        let Some(spec) = app.registry.job(&job.name) else {
            tracing::error!(job = job.name, "a stored job is no longer registered");
            return JobOutcome::Failed;
        };
        if !spec.missed.should_run(job.run_at, app.now()) {
            return JobOutcome::Skipped;
        }
        // In a task of its own, so that a panic ends only this job.
        let mut run = tokio::spawn({
            let (app, job) = (Arc::clone(app), job.clone());
            async move {
                match app.registry.job(&job.name) {
                    Some(spec) => spec.handler.run(&app, &job).await,
                    None => Err(ErrorKind::NotFound.into()),
                }
            }
        });
        let error = match tokio::time::timeout(TIME_LIMIT, &mut run).await {
            Ok(Ok(Ok(()))) => return JobOutcome::Done,
            Ok(Ok(Err(error))) => error,
            Ok(Err(_)) => {
                tracing::error!(job = job.name, "a job broke");
                return JobOutcome::Unknown;
            }
            Err(_) => {
                run.abort();
                Error::new(ErrorKind::Timeout, "running a job")
            }
        };
        tracing::error!(job = job.name, attempt = job.attempt, %error, "a job failed");
        if job.attempt < job.max_attempts && error.kind().may_pass() {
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
