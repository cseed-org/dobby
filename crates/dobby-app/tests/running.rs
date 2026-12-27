//! What the registry and the job runner do when a feature misbehaves.
#![allow(clippy::unwrap_used, clippy::panic)]

use async_trait::async_trait;
use dobby_app::{
    App, Feature,
    app::TIME_ZONE,
    conversation::{Conversation, ConversationCall, ConversationHandler, ConversationSpec},
    events::changes,
    feature::EventListener,
    jobs::{IdleReport, JobHandler, JobRunner, JobSpec, Runner, When},
};
use dobby_core::{
    Error, ErrorKind, Result,
    access::AccessLevel,
    clock::Clock,
    ids::MessageId,
    output::Message,
    ports::discord::{Destination, DiscordEvent, PostedMessage},
    schedule::MissedRun,
};
use dobby_store::{ClaimedJob, NewJob};
use dobby_testkit::TestApp;
use jiff::SignedDuration;
use serde_json::Value;
use std::{
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
    time::Duration,
};
use tokio::sync::Notify;

/// Counts by sending a message, then meets its fate.
struct Probe {
    name: &'static str,
    fate: Fate,
}

#[derive(Clone, Copy)]
enum Fate {
    Works,
    Fails(ErrorKind),
    Panics,
}

impl Probe {
    async fn act(&self, app: &App) -> Result<()> {
        let to = Destination::Channel(TestApp::CHANNEL);
        app.services.discord.send(to, &Message::new(self.name)).await?;
        match self.fate {
            Fate::Works => Ok(()),
            Fate::Fails(kind) => Err(kind.into()),
            Fate::Panics => panic!("synthetic"),
        }
    }
}

struct Probing(&'static str, Fate, Runner);

impl Feature for Probing {
    fn name(&self) -> &'static str {
        self.0
    }

    fn listener(&self) -> Option<Box<dyn EventListener>> {
        Some(Box::new(Probe { name: self.0, fate: self.1 }))
    }

    fn jobs(&self) -> Vec<JobSpec> {
        vec![JobSpec {
            name: self.0,
            when: When::OnDemand,
            missed: MissedRun::RunOnce,
            max_attempts: 3,
            runner: self.2,
            handler: Box::new(Probe { name: self.0, fate: self.1 }),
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
    let bad = Probing("bad", Fate::Fails(ErrorKind::Timeout), Runner::Everyday);
    let good = Probing("good", Fate::Works, Runner::Everyday);
    let test = TestApp::new(&[Box::new(bad), Box::new(good)]).await;
    test.app.receive(DiscordEvent::Reconnected).await;
    assert_eq!(test.messages_sent(), 2);
}

/// Runs a job until nothing of it is left, for two days, and counts the tries.
async fn tries(fate: Fate) -> usize {
    let test = TestApp::new(&[Box::new(Probing("job", fate, Runner::Everyday))]).await;
    let now = test.clock.now();
    assert!(test.app.add_job("job", "job:1".into(), now, now, Value::Null).await.unwrap());
    assert!(!test.app.add_job("job", "job:1".into(), now, now, Value::Null).await.unwrap());
    let runner = JobRunner::new(Runner::Everyday, Duration::ZERO).unwrap();
    for _ in 0..48 {
        while runner.tick(&test.app).await.unwrap() {}
        test.clock.advance(SignedDuration::from_hours(1));
    }
    test.messages_sent()
}

#[tokio::test]
async fn only_what_may_pass_is_tried_again() {
    assert_eq!(tries(Fate::Works).await, 1);
    assert_eq!(tries(Fate::Fails(ErrorKind::Timeout)).await, 3);
    assert_eq!(tries(Fate::Fails(ErrorKind::Unreachable)).await, 1);
    assert_eq!(tries(Fate::Panics).await, 1, "and the runner goes on");
}

#[tokio::test]
async fn a_job_of_a_removed_feature_is_no_crash_and_an_unknown_one_is_not_added() {
    let test = TestApp::new(&[]).await;
    let now = test.clock.now();
    let job = NewJob {
        name: "removed",
        key: "removed".into(),
        occurrence: now,
        run_at: now,
        payload: Value::Null,
        max_attempts: 1,
    };
    assert!(test.app.services.store.jobs().add(job).await.unwrap());
    let runner = JobRunner::new(Runner::Everyday, Duration::ZERO).unwrap();
    assert!(runner.tick(&test.app).await.unwrap());
    assert!(!runner.tick(&test.app).await.unwrap());
    assert!(test.app.add_job("removed", "a".into(), now, now, Value::Null).await.is_err());
}

/// Two hours is too late for it, and it is measured from when the run was due.
struct Reminder;

impl Feature for Reminder {
    fn name(&self) -> &'static str {
        "reminder"
    }

    fn jobs(&self) -> Vec<JobSpec> {
        vec![JobSpec {
            name: "reminder",
            when: When::OnDemand,
            missed: MissedRun::RunWithinHours(2),
            max_attempts: 1,
            runner: Runner::Everyday,
            handler: Box::new(Probe { name: "reminder", fate: Fate::Works }),
        }]
    }
}

#[tokio::test]
async fn a_run_moved_past_the_quiet_hours_is_not_late() {
    let test = TestApp::new(&[Box::new(Reminder)]).await;
    let now = test.clock.now();
    let in_hours = |hours| now + SignedDuration::from_hours(hours);
    let runner = JobRunner::new(Runner::Everyday, Duration::ZERO).unwrap();
    let app = &test.app;
    app.add_job("reminder", "1".into(), now, in_hours(11), Value::Null).await.unwrap();
    test.clock.set(in_hours(11));
    assert!(runner.tick(app).await.unwrap());
    assert_eq!(test.messages_sent(), 1);
    app.add_job("reminder", "2".into(), now, in_hours(12), Value::Null).await.unwrap();
    test.clock.set(in_hours(15));
    assert!(runner.tick(app).await.unwrap(), "claimed, then skipped");
    assert_eq!(test.messages_sent(), 1);
}

#[tokio::test]
async fn work_for_the_model_does_not_hold_up_the_rest_and_the_idle_report_waits_for_both() {
    let test = TestApp::new(&[
        Box::new(Probing("quick", Fate::Works, Runner::Everyday)),
        Box::new(Probing("slow", Fate::Works, Runner::Model)),
    ])
    .await;
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("clock.idle");
    let moving = folder.path().join("clock.new");
    std::fs::write(&moving, "the test's").unwrap();
    let report = Some(Arc::new(IdleReport::new(file.clone())));
    let runner = |kind| JobRunner::new(kind, Duration::ZERO).unwrap().reporting(report.clone());
    let (everyday, model) = (runner(Runner::Everyday), runner(Runner::Model));
    let now = test.clock.now();
    for name in ["slow", "quick"] {
        test.app.add_job(name, name.into(), now, now, Value::Null).await.unwrap();
    }
    assert!(everyday.tick(&test.app).await.unwrap());
    assert!(!everyday.tick(&test.app).await.unwrap(), "the slow one is not its work");
    assert!(!file.exists());
    assert!(model.tick(&test.app).await.unwrap());
    assert!(!model.tick(&test.app).await.unwrap());
    assert!(!file.exists(), "the slow job may have added a quick one");
    assert!(!everyday.tick(&test.app).await.unwrap());
    assert!(!file.exists(), "looking may have added a job for the model");
    assert!(!model.tick(&test.app).await.unwrap());
    assert_eq!(std::fs::read_to_string(file).unwrap(), format!("1 {now} 0"));
    assert_eq!(std::fs::read_to_string(moving).unwrap(), "the test's");
    assert_eq!(test.messages_sent(), 2);
}

#[tokio::test]
async fn each_idle_report_needs_a_new_look_by_both_runners() {
    let test = TestApp::new(&[]).await;
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("clock.idle");
    let report = Some(Arc::new(IdleReport::new(file.clone())));
    let runner = |kind| JobRunner::new(kind, Duration::ZERO).unwrap().reporting(report.clone());
    let (everyday, model) = (runner(Runner::Everyday), runner(Runner::Model));
    let reports = || {
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        text.split(' ').next().unwrap().parse().unwrap_or(0)
    };
    for (runner, expected) in [
        (&model, 0),
        (&everyday, 0),
        (&everyday, 0),
        (&model, 1),
        (&model, 1),
        (&everyday, 1),
        (&model, 2),
    ] {
        assert!(!runner.tick(&test.app).await.unwrap());
        assert_eq!(reports(), expected);
    }
}

#[tokio::test]
async fn an_idle_report_waits_for_every_runner() {
    let test = TestApp::new(&[]).await;
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("clock.idle");
    let report = Some(Arc::new(IdleReport::new(file.clone())));
    let runner = |kind| JobRunner::new(kind, Duration::ZERO).unwrap().reporting(report.clone());
    let everyday = runner(Runner::Everyday);
    let (model, reading) = (runner(Runner::Model), runner(Runner::Reading));
    for runner in [&everyday, &model, &model] {
        assert!(!runner.tick(&test.app).await.unwrap());
        assert!(!file.exists(), "one has not looked yet");
    }
    assert!(!reading.tick(&test.app).await.unwrap());
    assert!(file.exists());
}

/// Fails as often as this when it hears of a deletion, and then adds a job for the model.
struct Rebuilding(u32);

struct RebuildingListener(AtomicU32);

impl Feature for Rebuilding {
    fn name(&self) -> &'static str {
        "rebuilding"
    }

    fn listener(&self) -> Option<Box<dyn EventListener>> {
        Some(Box::new(RebuildingListener(AtomicU32::new(self.0))))
    }

    fn jobs(&self) -> Vec<JobSpec> {
        Probing("rebuild", Fate::Works, Runner::Model).jobs()
    }
}

#[async_trait]
impl EventListener for RebuildingListener {
    async fn hear(&self, app: &App, _: &DiscordEvent) -> Result<()> {
        let left = self.0.load(Ordering::SeqCst);
        if left > 0 {
            self.0.store(left - 1, Ordering::SeqCst);
            return Err(ErrorKind::Timeout.into());
        }
        let now = app.now();
        app.add_job("rebuild", "rebuild:1".into(), now, now, Value::Null).await.map(drop)
    }
}

#[tokio::test]
async fn the_idle_report_waits_for_a_job_that_a_retried_deletion_added() {
    let test = TestApp::new(&[Box::new(Rebuilding(1))]).await;
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("clock.idle");
    let report = Some(Arc::new(IdleReport::new(file.clone())));
    let runner = |kind| JobRunner::new(kind, Duration::ZERO).unwrap().reporting(report.clone());
    let (everyday, model) = (runner(Runner::Everyday), runner(Runner::Model));
    let messages = vec![MessageId::new(1)];
    test.app.receive(DiscordEvent::Deleted { channel: TestApp::CHANNEL, messages }).await;
    test.clock.advance(SignedDuration::from_mins(2));

    assert!(!model.tick(&test.app).await.unwrap(), "nothing to do yet");
    assert!(!everyday.tick(&test.app).await.unwrap(), "it only tried the deletion again");
    assert!(!file.exists(), "that added a job for the model");
    assert!(model.tick(&test.app).await.unwrap());
    assert_eq!(test.messages_sent(), 1);
    assert!(!everyday.tick(&test.app).await.unwrap());
    assert!(!file.exists());
    assert!(!model.tick(&test.app).await.unwrap());
    assert!(file.exists());
}

#[tokio::test]
async fn the_idle_report_waits_for_the_changes_after_one_that_fails() {
    // The deletion of two messages fails when it comes, and the first of them again when retried.
    let test = TestApp::new(&[Box::new(Rebuilding(2))]).await;
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("clock.idle");
    let report = Some(Arc::new(IdleReport::new(file.clone())));
    let runner = |kind| JobRunner::new(kind, Duration::ZERO).unwrap().reporting(report.clone());
    let (everyday, model) = (runner(Runner::Everyday), runner(Runner::Model));
    let messages = vec![MessageId::new(1), MessageId::new(2)];
    test.app.receive(DiscordEvent::Deleted { channel: TestApp::CHANNEL, messages }).await;
    test.clock.advance(SignedDuration::from_mins(2));

    assert!(!everyday.tick(&test.app).await.unwrap());
    assert!(!model.tick(&test.app).await.unwrap());
    assert!(!file.exists(), "the second message is still due");
    assert!(!everyday.tick(&test.app).await.unwrap());
    assert!(model.tick(&test.app).await.unwrap(), "the job that it added");
    assert!(!everyday.tick(&test.app).await.unwrap());
    assert!(!model.tick(&test.app).await.unwrap());
    assert!(file.exists());
}

/// Answers when it is told to.
#[derive(Clone, Default)]
struct Thinking(Arc<Notify>);

impl Feature for Thinking {
    fn name(&self) -> &'static str {
        "thinking"
    }

    fn conversation(&self) -> Option<ConversationSpec> {
        let handler = ConversationHandler::Chat(Box::new(self.clone()));
        Some(ConversationSpec { access: AccessLevel::Guest, handler })
    }
}

#[async_trait]
impl Conversation for Thinking {
    async fn run(&self, _: &App, _: ConversationCall) -> Result<Option<Message>> {
        self.0.notified().await;
        Ok(Some(Message::new("Done")))
    }
}

#[tokio::test]
async fn the_idle_report_waits_for_answers_and_names_the_last_message() {
    let thinking = Thinking::default();
    let test = TestApp::new(&[Box::new(thinking.clone())]).await;
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("clock.idle");
    let report = Some(Arc::new(IdleReport::new(file.clone())));
    let runner = |kind| JobRunner::new(kind, Duration::ZERO).unwrap().reporting(report.clone());
    let (everyday, model) = (runner(Runner::Everyday), runner(Runner::Model));
    let look = async || {
        assert!(!everyday.tick(&test.app).await.unwrap());
        assert!(!model.tick(&test.app).await.unwrap());
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        text.rsplit(' ').next().unwrap().to_owned()
    };
    let asked = PostedMessage { mentions_dobby: true, ..TestApp::posted(7, "hello") };
    let answering = test.app.receive(DiscordEvent::Posted(asked)).await.unwrap();
    assert_eq!(look().await, "", "it still answers");
    thinking.0.notify_one();
    answering.await.unwrap();
    assert_eq!(test.messages_sent(), 1);
    assert_eq!(look().await, "7");

    let ignored = PostedMessage { author_is_bot: true, ..TestApp::posted(8, "beep") };
    assert!(test.app.receive(DiscordEvent::Posted(ignored)).await.is_none());
    assert_eq!(look().await, "8", "a message without an answer counts too");
}

#[tokio::test]
async fn the_runner_stops_when_told() {
    let test = TestApp::new(&[]).await;
    let (stop, stopping) = tokio::sync::watch::channel(false);
    let runner = JobRunner::new(Runner::Model, Duration::from_secs(3600)).unwrap();
    let stopped = async { stop.send(true).map_err(|_| Error::internal("stopping")) };
    let ((), sent) = tokio::join!(runner.run(&test.app, stopping), stopped);
    sent.unwrap();
}

#[tokio::test]
async fn the_club_has_a_time_zone() {
    let test = TestApp::new(&[]).await;
    let zone = async || test.app.time_zone().await;
    assert_eq!(zone().await.unwrap().iana_name(), Some("America/Los_Angeles"));
    let settings = test.app.services.store.settings();
    for (name, works) in [("Europe/Paris", true), ("Nowhere/Else", false)] {
        settings.set(&TIME_ZONE, &name.to_owned(), None, test.app.now()).await.unwrap();
        assert_eq!(zone().await.is_ok(), works);
    }
}

#[tokio::test]
async fn the_idle_report_waits_for_a_deletion_that_is_only_hidden_so_far() {
    let test = TestApp::new(&[]).await;
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("clock.idle");
    let report = Some(Arc::new(IdleReport::new(file.clone())));
    let runner = |kind| JobRunner::new(kind, Duration::ZERO).unwrap().reporting(report.clone());
    let (everyday, model) = (runner(Runner::Everyday), runner(Runner::Model));
    let look = async || {
        for runner in [&everyday, &model, &everyday, &model] {
            assert!(!runner.tick(&test.app).await.unwrap());
        }
        file.exists()
    };
    let deleted =
        DiscordEvent::Deleted { channel: TestApp::CHANNEL, messages: vec![MessageId::new(1)] };
    let hiding = test.app.hide(changes(&deleted));
    assert!(!look().await, "nobody has heard of it yet");
    test.app.receive_hidden(deleted, hiding).await;
    assert!(look().await);
}
