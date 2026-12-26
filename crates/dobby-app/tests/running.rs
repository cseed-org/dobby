//! What the registry and the job runner do when a feature misbehaves.
#![allow(clippy::unwrap_used)]

use async_trait::async_trait;
use dobby_app::{
    App, Feature,
    feature::EventListener,
    jobs::{JobHandler, JobRunner, JobSpec, When},
};
use dobby_core::{
    Error, ErrorKind, Result,
    clock::Clock,
    output::Message,
    ports::discord::{Destination, DiscordEvent},
    schedule::MissedRun,
};
use dobby_store::{ClaimedJob, NewJob};
use dobby_testkit::TestApp;
use jiff::SignedDuration;
use serde_json::Value;
use std::time::Duration;

/// Counts by sending a message, then fails if told to.
struct Probe {
    name: &'static str,
    fails: bool,
}

impl Probe {
    async fn act(&self, app: &App) -> Result<()> {
        let to = Destination::Channel(TestApp::CHANNEL);
        app.services.discord.send(to, &Message::new(self.name)).await?;
        if self.fails { Err(ErrorKind::Timeout.into()) } else { Ok(()) }
    }
}

struct Probing(&'static str, bool);

impl Feature for Probing {
    fn name(&self) -> &'static str {
        self.0
    }

    fn listener(&self) -> Option<Box<dyn EventListener>> {
        Some(Box::new(Probe { name: self.0, fails: self.1 }))
    }

    fn jobs(&self) -> Vec<JobSpec> {
        vec![JobSpec {
            name: self.0,
            when: When::OnDemand,
            missed: MissedRun::RunOnce,
            max_attempts: 1,
            handler: Box::new(Probe { name: self.0, fails: self.1 }),
        }]
    }
}

#[async_trait]
impl EventListener for Probe {
    async fn hear(&self, app: &App, _: &DiscordEvent) -> Result<()> {
        self.act(app).await
    }
}

#[async_trait]
impl JobHandler for Probe {
    async fn run(&self, app: &App, _: &ClaimedJob) -> Result<()> {
        self.act(app).await
    }
}

#[tokio::test]
async fn a_failing_listener_does_not_stop_the_next() {
    let test =
        TestApp::new(&[Box::new(Probing("bad", true)), Box::new(Probing("good", false))]).await;
    test.app.hear(&DiscordEvent::Reconnected).await;
    assert_eq!(test.messages_sent(), 2);
}

#[tokio::test]
async fn work_that_may_have_happened_is_not_repeated_and_a_lost_handler_is_no_crash() {
    let test = TestApp::new(&[Box::new(Probing("once", true))]).await;
    let now = test.clock.now();
    for name in ["once", "removed_feature"] {
        let job = NewJob {
            name,
            key: name.into(),
            occurrence: now,
            run_at: now,
            payload: Value::Null,
            max_attempts: 1,
        };
        assert!(test.app.services.store.jobs().add(job).await.unwrap());
    }
    let runner = JobRunner::new(Duration::ZERO).unwrap();
    assert!(runner.tick(&test.app).await.unwrap());
    assert!(runner.tick(&test.app).await.unwrap());
    test.clock.advance(SignedDuration::from_hours(48));
    assert!(!runner.tick(&test.app).await.unwrap());
    assert_eq!(test.messages_sent(), 1);
}

#[tokio::test]
async fn the_runner_stops_when_told() {
    let test = TestApp::new(&[]).await;
    let (stop, stopping) = tokio::sync::watch::channel(false);
    let runner = JobRunner::new(Duration::from_secs(3600)).unwrap();
    let stopped = async { stop.send(true).map_err(|_| Error::internal("stopping")) };
    let ((), sent) = tokio::join!(runner.run(&test.app, stopping), stopped);
    sent.unwrap();
}
