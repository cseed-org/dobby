//! Remembering channels: what is stored, and staying in step with Discord.
#![allow(clippy::unwrap_used, clippy::panic)]

use async_trait::async_trait;
use dobby_app::{
    App, Feature,
    feature::EventListener,
    jobs::{IdleReport, JobRunner, Runner},
    memory,
};
use dobby_core::{
    ErrorKind, Result,
    access::AccessLevel,
    clock::Clock,
    ids::{ChannelId, GuildId, MessageId, UserId},
    ports::discord::{ChannelInfo, ChannelPlace, DiscordEvent, MessageRef, PostedMessage},
    redaction::Audience,
    visibility::{ChannelAccess, Place},
};
use dobby_store::{Fingerprint, KnownMessage, MESSAGES_KEPT};
use dobby_testkit::TestApp;
use jiff::{SignedDuration, Timestamp};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

const CHANNEL: ChannelId = TestApp::CHANNEL;
const GUILD: GuildId = GuildId::new(9);
const THREAD: ChannelId = ChannelId::new(70);

async fn world() -> TestApp {
    world_of(&memory::features()).await
}

async fn world_of(features: &[Box<dyn Feature>]) -> TestApp {
    let test = TestApp::new(features).await;
    test.discord.edit(|state| {
        let info = ChannelInfo { id: CHANNEL, name: "general".into(), category: None };
        state.channels.push(info);
    });
    memory::turn_on(&test.app, GUILD, CHANNEL, TestApp::OFFICER).await.unwrap();
    work(&test).await;
    test
}

/// Does everything that is due.
async fn work(test: &TestApp) {
    work_of(&test.app).await;
}

/// A tick without a job is not enough: a round of retries ends after two seconds and leaves the rest for the next
/// one. The report comes only when nothing is left, however slow the computer is.
async fn work_of(app: &Arc<App>) {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("clock.idle");
    let report = Arc::new(IdleReport::new(file.clone()));
    let runners = [Runner::Everyday, Runner::Reading].map(|one| {
        JobRunner::new(one, Duration::ZERO).unwrap().reporting(Some(Arc::clone(&report)))
    });
    while !file.exists() {
        for runner in &runners {
            while runner.tick(app).await.unwrap() {}
        }
    }
}

/// Lets a minute pass, after which found changes are handled.
async fn a_minute(test: &TestApp) {
    test.clock.advance(SignedDuration::from_mins(1));
    work(test).await;
}

/// A message posted this long ago, with an ID like Discord's.
fn posted(test: &TestApp, ago: SignedDuration, number: u64, content: &str) -> PostedMessage {
    let sent_at: Timestamp = test.clock.now() - ago;
    let id = ((sent_at.as_millisecond() - 1_420_070_400_000).cast_unsigned() << 22) + number;
    PostedMessage { sent_at, ..TestApp::posted(id, content) }
}

fn in_thread(message: PostedMessage) -> PostedMessage {
    let at = MessageRef { channel: THREAD, ..message.at };
    PostedMessage { at, parent: Some(CHANNEL), ..message }
}

async fn known(app: &App, channel: ChannelId) -> Vec<KnownMessage> {
    app.services.store.messages().known(channel, MessageId::new(0), 1000).await.unwrap()
}

const HOUR: SignedDuration = SignedDuration::from_hours(1);

#[tokio::test]
async fn a_channel_is_read_back_90_days_when_it_is_turned_on() {
    let test = TestApp::new(&memory::features()).await;
    let app = &test.app;
    let refused = memory::turn_on(app, GUILD, CHANNEL, TestApp::OFFICER).await.unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::InvalidInput, "not a channel of the server");
    let mut history = vec![posted(&test, MESSAGES_KEPT + HOUR, 0, "too old")];
    history.extend((1..=620).map(|number| posted(&test, HOUR, number, "recent")));
    test.discord.edit(|state| {
        state.channels.push(ChannelInfo { id: CHANNEL, name: "general".into(), category: None });
        state.posted = history;
    });
    memory::turn_on(app, GUILD, CHANNEL, TestApp::OFFICER).await.unwrap();
    work(&test).await;
    assert_eq!(known(app, CHANNEL).await.len(), 620, "over several runs");
    memory::turn_off(app, CHANNEL, TestApp::OFFICER).await.unwrap();
    assert!(known(app, CHANNEL).await.is_empty());
}

#[tokio::test]
async fn it_catches_up_after_a_disconnect() {
    let test = world().await;
    let app = &test.app;
    let [kept, changed, gone, missed] = [(1, "kept"), (2, "before"), (3, "gone"), (4, "missed")]
        .map(|(number, text)| posted(&test, HOUR, number, text));
    for message in [&kept, &changed, &gone] {
        app.receive(DiscordEvent::Posted(message.clone())).await;
    }
    let edited = PostedMessage {
        content: "after".into(),
        edited_at: Some(test.clock.now()),
        ..changed.clone()
    };
    test.discord.edit(|state| state.posted = vec![kept.clone(), edited.clone(), missed.clone()]);
    app.receive(DiscordEvent::Reconnected).await;
    // A failure is tried again.
    test.discord.fail_next(ErrorKind::Unavailable);
    work(&test).await;
    assert_eq!(known(app, CHANNEL).await.len(), 3);
    a_minute(&test).await;
    a_minute(&test).await;
    let known = known(app, CHANNEL).await;
    let ids: Vec<_> = known.iter().map(|known| known.id).collect();
    assert_eq!(ids, [kept.at.message, changed.at.message, missed.at.message]);
    assert_eq!(known[1].fingerprint, Some(Fingerprint::of(&edited)));
}

#[tokio::test]
async fn it_catches_up_when_hundreds_were_deleted() {
    // More than the 500 that one page of the comparison looks at.
    let test = world().await;
    let many: Vec<_> = (1..=600).map(|number| posted(&test, HOUR, number, "a")).collect();
    let store = &test.app.services.store;
    store.messages().save(many.clone(), test.app.now()).await.unwrap();
    test.discord.edit(|state| state.posted = vec![many[550].clone()]);
    test.app.receive(DiscordEvent::Reconnected).await;
    work(&test).await;
    a_minute(&test).await;
    // One round of handling them stops after two real seconds, and the next goes on.
    let mut left = known(&test.app, CHANNEL).await;
    for _ in 0..30 {
        if left.len() <= 1 {
            break;
        }
        work(&test).await;
        left = known(&test.app, CHANNEL).await;
    }
    assert_eq!(left.iter().map(|known| known.id).collect::<Vec<_>>(), [many[550].at.message]);
}

#[tokio::test]
async fn threads_that_began_while_offline_are_read() {
    let test = world().await;
    let old = ChannelId::new(71);
    let first = in_thread(posted(&test, HOUR, 1, "in a thread"));
    // Discord does not tell the parent of a message that is read later.
    let first = PostedMessage { parent: None, ..first };
    let long_ago = test.clock.now() - MESSAGES_KEPT - HOUR;
    test.discord.edit(|state| {
        state.threads.insert(THREAD, (CHANNEL, None));
        state.threads.insert(old, (CHANNEL, Some(long_ago)));
        state.posted = vec![first.clone()];
    });
    test.app.receive(DiscordEvent::Reconnected).await;
    work(&test).await;
    assert_eq!(known(&test.app, THREAD).await.len(), 1);
    let places = test.app.services.store.messages().places().await.unwrap();
    assert!(places.contains(&ChannelPlace { id: THREAD, parent: Some(CHANNEL) }));
    assert!(!places.iter().any(|place| place.id == old), "nothing in it is kept anyway");
    // It goes with its channel.
    memory::turn_off(&test.app, CHANNEL, TestApp::OFFICER).await.unwrap();
    assert!(known(&test.app, THREAD).await.is_empty());
}

#[tokio::test]
async fn a_new_thread_is_read_from_its_start_and_goes_with_its_channel() {
    let test = world().await;
    let app = &test.app;
    let [first, second] = [1, 2].map(|number| in_thread(posted(&test, HOUR, number, "a")));
    // Read later, Discord does not tell the parent.
    let later = |message: &PostedMessage| PostedMessage { parent: None, ..message.clone() };
    test.discord.edit(|state| state.posted = vec![later(&first), later(&second)]);
    app.receive(DiscordEvent::Posted(second.clone())).await;
    work(&test).await;
    assert_eq!(known(app, THREAD).await.len(), 2);
    app.receive(DiscordEvent::ChannelDeleted { channel: CHANNEL }).await;
    assert!(known(app, THREAD).await.is_empty());
    assert!(app.services.store.messages().places().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_channel_that_went_while_offline_is_forgotten() {
    let test = world().await;
    let app = &test.app;
    let message = posted(&test, HOUR, 1, "a");
    test.discord.edit(|state| state.posted = vec![message.clone()]);
    app.receive(DiscordEvent::Posted(message)).await;
    app.receive(DiscordEvent::Reconnected).await;
    // It said so once by mistake: the channel is still in its list.
    test.discord.fail_next(ErrorKind::NotFound);
    work(&test).await;
    a_minute(&test).await;
    assert_eq!(known(app, CHANNEL).await.len(), 1);
    test.discord.edit(|state| state.channels.clear());
    app.receive(DiscordEvent::Reconnected).await;
    test.discord.fail_next(ErrorKind::NotFound);
    work(&test).await;
    a_minute(&test).await;
    assert!(app.services.store.messages().places().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_history_that_cannot_be_read_is_not_taken_for_deleted() {
    let test = world().await;
    let app = &test.app;
    let message = posted(&test, HOUR, 1, "a");
    test.discord.edit(|state| state.posted = vec![message.clone()]);
    app.receive(DiscordEvent::Posted(message.clone())).await;
    let wrong = |what: &str| {
        test.discord.edit(|state| {
            state.no_history = (what == "no history").then_some(CHANNEL).into_iter().collect();
            state.empty_pages = what == "empty pages";
            state.no_texts = what == "no texts";
        });
    };
    for what in ["no history", "empty pages", "no texts"] {
        wrong(what);
        app.receive(DiscordEvent::Reconnected).await;
        work(&test).await;
        for _ in 0..3 {
            test.clock.advance(HOUR);
            work(&test).await;
        }
        let kept = known(app, CHANNEL).await;
        assert!(kept.len() == 1 && kept[0].has_words, "{what}");
    }
    // With the permissions back, a deletion counts. No event tells of them, but a day is enough.
    wrong("nothing");
    test.discord.edit(|state| state.posted.clear());
    test.clock.advance(SignedDuration::from_hours(24));
    work(&test).await;
    a_minute(&test).await;
    assert!(known(app, CHANNEL).await.is_empty());
}

#[tokio::test]
async fn a_thread_that_dobby_started_is_neither_remembered_nor_read() {
    let test = world().await;
    let app = &test.app;
    let thread = app.services.discord.create_thread(CHANNEL, "An answer").await.unwrap();
    let message = in_thread(posted(&test, HOUR, 1, "and who brings the chairs?"));
    let at = MessageRef { channel: thread, ..message.at };
    let message = PostedMessage { at, in_dobbys_thread: true, ..message };
    test.discord.edit(|state| state.posted = vec![message.clone()]);
    app.receive(DiscordEvent::Posted(message.clone())).await;
    app.receive(DiscordEvent::Edited(message)).await;
    app.receive(DiscordEvent::Reconnected).await;
    let reading = JobRunner::new(Runner::Reading, Duration::ZERO).unwrap();
    assert!(reading.tick(app).await.unwrap(), "the channel");
    assert!(!reading.tick(app).await.unwrap(), "and not the thread");
    assert!(known(app, thread).await.is_empty());
    let places = app.services.store.messages().places().await.unwrap();
    assert!(!places.iter().any(|place| place.id == thread));
}

#[tokio::test]
async fn a_page_with_gaps_is_not_taken_for_deleted() {
    let test = world().await;
    let app = &test.app;
    let all: Vec<_> = (1..=5).map(|number| posted(&test, HOUR, number, "a")).collect();
    test.discord.edit(|state| {
        state.posted.clone_from(&all);
        state.pages_with_gaps = true;
    });
    app.services.store.messages().save(all, app.now()).await.unwrap();
    app.receive(DiscordEvent::Reconnected).await;
    work(&test).await;
    a_minute(&test).await;
    assert_eq!(known(app, CHANNEL).await.len(), 5);
    // One is really deleted while the page has gaps. It must not take the others along.
    let first = test.discord.edit(|state| state.posted.remove(0)).at.message;
    app.receive(DiscordEvent::Reconnected).await;
    test.clock.advance(HOUR);
    work(&test).await;
    a_minute(&test).await;
    let left = known(app, CHANNEL).await;
    assert!(left.len() == 4 && left.iter().all(|known| known.id != first));
    // The same page is true once the others are gone too.
    test.discord.edit(|state| state.posted.drain(..3).for_each(drop));
    app.receive(DiscordEvent::Reconnected).await;
    test.clock.advance(HOUR);
    work(&test).await;
    a_minute(&test).await;
    assert_eq!(known(app, CHANNEL).await.len(), 1);
}

/// A feature that needs more time for one deletion than a round of retries has.
struct Slow;

impl Feature for Slow {
    fn name(&self) -> &'static str {
        "slow"
    }

    fn listener(&self) -> Option<Box<dyn EventListener>> {
        Some(Box::new(Self))
    }
}

#[async_trait]
impl EventListener for Slow {
    async fn hear(&self, _: &App, event: &DiscordEvent) -> Result<()> {
        if matches!(event, DiscordEvent::Deleted { .. }) {
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(3)).await;
            tokio::time::resume();
        }
        Ok(())
    }
}

#[tokio::test]
async fn a_slow_computer_hides_all_deleted_messages_at_once_and_removes_them_in_rounds() {
    let mut features = memory::features();
    features.push(Box::new(Slow));
    let test = world_of(&features).await;
    let (app, officer) = (&test.app, TestApp::OFFICER);
    test.discord.edit(|state| state.access.insert((officer, CHANNEL), open(Place::Channel)));
    // Dobby remembers four messages, and Discord has none of them any more.
    let all: Vec<_> = (1..=4).map(|number| posted(&test, HOUR, number, "a")).collect();
    let ids: Vec<_> = all.iter().map(|message| message.at.message).collect();
    app.services.store.messages().save(all, app.now()).await.unwrap();
    let readable = async || {
        let visible = memory::sources_for(app, Audience::Person(officer), officer).await.unwrap();
        let messages = app.services.store.messages();
        messages.still_readable(&visible, ids.clone(), app.now()).await.unwrap().len()
    };
    assert_eq!(readable().await, 4);
    app.receive(DiscordEvent::Reconnected).await;
    work(&test).await;
    assert_eq!((readable().await, known(app, CHANNEL).await.len()), (0, 4), "hidden together");

    test.clock.advance(SignedDuration::from_mins(1));
    let everyday = JobRunner::new(Runner::Everyday, Duration::ZERO).unwrap();
    for left in [3, 2] {
        everyday.tick(app).await.unwrap();
        assert_eq!((readable().await, known(app, CHANNEL).await.len()), (0, left));
    }
    work(&test).await;
    assert!(known(app, CHANNEL).await.is_empty());
}

#[tokio::test]
async fn a_thread_is_forgotten_only_when_discord_does_not_list_it_either() {
    let test = world().await;
    let app = &test.app;
    let message = in_thread(posted(&test, HOUR, 1, "a"));
    let long_ago = test.clock.now() - MESSAGES_KEPT - HOUR;
    test.discord.edit(|state| {
        // Archived for long, so only a search from the beginning finds it.
        state.threads.insert(THREAD, (CHANNEL, Some(long_ago)));
        state.posted = vec![message.clone()];
        state.not_found.insert(THREAD);
    });
    app.receive(DiscordEvent::Posted(message)).await;
    let compare = async || {
        app.receive(DiscordEvent::Reconnected).await;
        // Also the retries of a comparison that failed.
        for _ in 0..3 {
            test.clock.advance(HOUR);
            work(&test).await;
        }
    };
    compare().await;
    assert_eq!(known(app, THREAD).await.len(), 1, "it is still in Discord's list");

    // Dobby was removed from it, or it is gone.
    test.discord.edit(|state| state.threads.clear());
    compare().await;
    assert!(known(app, THREAD).await.is_empty());

    // Let in again, Dobby remembers it again.
    test.discord.edit(|state| {
        state.not_found.clear();
        state.threads.insert(THREAD, (CHANNEL, None));
    });
    compare().await;
    assert_eq!(known(app, THREAD).await.len(), 1);

    // When Discord itself says that it was deleted, that is for good.
    app.receive(DiscordEvent::ChannelDeleted { channel: THREAD }).await;
    compare().await;
    assert!(known(app, THREAD).await.is_empty());
}

#[tokio::test]
async fn an_edit_is_found_where_a_part_of_the_known_messages_ends() {
    let test = world().await;
    let app = &test.app;
    let store = &app.services.store;
    let many: Vec<_> = (1..=500).map(|number| posted(&test, HOUR, number, "a")).collect();
    let last = many[499].clone();
    store.messages().save(many, app.now()).await.unwrap();
    // The last message is known twice, and only the first fits in the 500. The second one differs.
    let other = PostedMessage { edited_at: Some(app.now()), ..last.clone() };
    let source = (last.at.message, Fingerprint::of(&other));
    store.add_summary_from(CHANNEL, vec![source]).await.unwrap();
    let rows = async || {
        let known = known(app, CHANNEL).await;
        known.iter().filter(|known| known.id == last.at.message).count()
    };
    assert_eq!(rows().await, 2);
    test.discord.edit(|state| state.posted = vec![last.clone()]);
    app.receive(DiscordEvent::Reconnected).await;
    work(&test).await;
    a_minute(&test).await;
    assert_eq!(known(app, CHANNEL).await.len(), 1);
    assert_eq!(rows().await, 1, "the summary's version is gone");
}

#[tokio::test]
async fn a_channel_turned_off_before_its_comparison_is_not_read_again() {
    let test = world().await;
    let app = &test.app;
    let old = posted(&test, HOUR, 1, "a");
    let reply = in_thread(posted(&test, HOUR, 2, "b"));
    test.discord.edit(|state| {
        state.threads.insert(THREAD, (CHANNEL, Some(test.clock.now())));
        state.posted = vec![old, reply];
    });
    app.receive(DiscordEvent::Reconnected).await;
    memory::turn_off(app, CHANNEL, TestApp::OFFICER).await.unwrap();
    work(&test).await;
    for place in [CHANNEL, THREAD] {
        assert!(known(app, place).await.is_empty());
    }
}

#[tokio::test]
async fn the_channel_of_the_instagram_relay_is_never_remembered() {
    let test = world().await;
    let app = &test.app;
    app.receive(DiscordEvent::Posted(posted(&test, HOUR, 1, "a"))).await;
    memory::keep_relay_out(app).await.unwrap();
    assert_eq!(known(app, CHANNEL).await.len(), 1, "there is no relay");
    app.set_dm_relay(Some(CHANNEL), TestApp::OFFICER).await.unwrap();
    // Even if nobody tells memory about the setting.
    app.receive(DiscordEvent::Posted(in_thread(posted(&test, HOUR, 2, "a DM")))).await;
    for place in [CHANNEL, THREAD] {
        assert!(known(app, place).await.is_empty());
    }
    let refused = memory::turn_on(app, GUILD, CHANNEL, TestApp::OFFICER).await.unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::InvalidInput);
    let log = app.services.store.audit().latest(1).await.unwrap();
    assert_eq!((&*log[0].action, log[0].actor), ("memory.off", None), "Dobby did it itself");
}

#[tokio::test]
async fn reminders_do_not_wait_for_a_comparison() {
    let test = world().await;
    test.app.receive(DiscordEvent::Reconnected).await;
    let runner = |one| JobRunner::new(one, Duration::ZERO).unwrap();
    assert!(!runner(Runner::Everyday).tick(&test.app).await.unwrap());
    // However often Discord reconnects, one comparison is enough.
    test.clock.advance(SignedDuration::from_secs(1));
    test.app.receive(DiscordEvent::Reconnected).await;
    let reading = runner(Runner::Reading);
    assert!(reading.tick(&test.app).await.unwrap());
    assert!(!reading.tick(&test.app).await.unwrap());
}

#[tokio::test]
async fn messages_leave_after_90_days_without_anyone_asking() {
    let test = world().await;
    let app = &test.app;
    let message = posted(&test, HOUR, 1, "a");
    test.discord.edit(|state| state.posted = vec![message.clone()]);
    app.receive(DiscordEvent::Posted(message)).await;
    test.clock.advance(MESSAGES_KEPT - HOUR - HOUR);
    work(&test).await;
    assert_eq!(known(app, CHANNEL).await.len(), 1);
    test.clock.advance(HOUR + HOUR);
    work(&test).await;
    assert!(known(app, CHANNEL).await.is_empty());
}

#[tokio::test]
async fn a_restored_backup_is_compared_with_discord() {
    let test = world().await;
    let app = &test.app;
    let message = posted(&test, HOUR, 1, "a");
    test.discord.edit(|state| state.posted = vec![message.clone()]);
    app.receive(DiscordEvent::Posted(message)).await;
    let folder = tempfile::tempdir().unwrap();
    let copy = folder.path().join("copy.sqlite3");
    app.services.store.backup(&copy).await.unwrap();

    let store = dobby_store::Store::open(&copy).unwrap();
    let services = dobby_app::Services { store: store.clone(), ..app.services.clone() };
    let registry = dobby_app::Registry::new(&memory::features()).unwrap();
    let restored = Arc::new(App::new(services, registry));
    store.finish_restore(app.now()).await.unwrap();
    assert!(known(&restored, CHANNEL).await.is_empty());
    restored.receive(DiscordEvent::Reconnected).await;
    work_of(&restored).await;
    assert_eq!(known(&restored, CHANNEL).await.len(), 1);
}

/// Another feature, such as tasks, and what it hears is gone.
#[derive(Clone, Default)]
struct Other(Arc<Mutex<Vec<DiscordEvent>>>);

impl Feature for Other {
    fn name(&self) -> &'static str {
        "other"
    }

    fn listener(&self) -> Option<Box<dyn EventListener>> {
        Some(Box::new(self.clone()))
    }
}

#[async_trait]
impl EventListener for Other {
    async fn hear(&self, _: &App, event: &DiscordEvent) -> Result<()> {
        if *event != DiscordEvent::Reconnected {
            self.0.lock().unwrap().push(event.clone());
        }
        Ok(())
    }
}

#[tokio::test]
async fn after_a_restore_every_feature_hears_which_sources_of_tasks_are_gone() {
    let test = world().await;
    // One where Dobby does not remember, one where it does, and one that is gone itself.
    let [elsewhere, gone] = [80, 81].map(ChannelId::new);
    let at = |channel, message: &PostedMessage| MessageRef { channel, ..message.at };
    let old = MESSAGES_KEPT + HOUR;
    let there: Vec<_> = (1..=6)
        .map(|number| posted(&test, old, number, "a"))
        .map(|message| PostedMessage { at: at(elsewhere, &message), ..message })
        .collect();
    let here = [7, 8].map(|number| posted(&test, old, number, "a"));
    let store = &test.app.services.store;
    let ids = |messages: &[PostedMessage]| messages.iter().map(|one| one.at.message).collect();
    store.add_task_from(elsewhere, ids(&there)).await.unwrap();
    store.add_task_from(CHANNEL, ids(&here)).await.unwrap();
    // The last message that is looked up in the first step is known twice, and only the second differs.
    let later = PostedMessage { edited_at: Some(test.app.now()), ..there[3].clone() };
    let source = (later.at.message, Fingerprint::of(&later));
    store.add_summary_from(elsewhere, vec![source]).await.unwrap();
    store.add_task_from(gone, vec![MessageId::new(9)]).await.unwrap();
    // Deleted after the backup: the first and last there, and the first here.
    let mut left = there[1..5].to_vec();
    left.push(here[1].clone());
    test.discord.edit(|state| state.posted = left);

    let folder = tempfile::tempdir().unwrap();
    let copy = folder.path().join("copy.sqlite3");
    store.backup(&copy).await.unwrap();
    let store = dobby_store::Store::open(&copy).unwrap();
    store.finish_restore(test.app.now()).await.unwrap();
    let services = dobby_app::Services { store: store.clone(), ..test.app.services.clone() };
    let other = Other::default();
    let mut features = memory::features();
    features.push(Box::new(other.clone()));
    let restored = Arc::new(App::new(services, dobby_app::Registry::new(&features).unwrap()));
    restored.receive(DiscordEvent::Reconnected).await;
    for _ in 0..2 {
        work_of(&restored).await;
        test.clock.advance(SignedDuration::from_mins(1));
    }
    let mut heard: Vec<_> = other
        .0
        .lock()
        .unwrap()
        .iter()
        .map(|event| match event {
            DiscordEvent::Deleted { channel, messages } => (*channel, messages.clone()),
            DiscordEvent::Edited(message) => (message.at.channel, vec![message.at.message]),
            other => panic!("nothing else happened: {other:?}"),
        })
        .collect();
    heard.sort();
    let one = |message: &PostedMessage| (message.at.channel, vec![message.at.message]);
    let mut expected = vec![(gone, vec![MessageId::new(9)])];
    expected.extend([&here[0], &there[0], &there[3], &there[5]].map(one));
    expected.sort();
    assert_eq!(heard, expected, "each once, and nothing about those that are still there");
    assert!(store.messages().unchecked_places().await.unwrap().is_empty());
}

fn open(place: Place) -> ChannelAccess {
    ChannelAccess { view_channel: true, read_message_history: true, place }
}

/// The remembered places that an answer may use.
async fn sources(test: &TestApp, audience: Audience, asker: UserId) -> Result<Vec<ChannelId>> {
    Ok(memory::sources_for(&test.app, audience, asker).await?.iter().collect())
}

#[tokio::test]
async fn an_answer_uses_only_what_all_its_readers_can_see() {
    let test = world().await;
    let (officer, other) = (TestApp::OFFICER, TestApp::STRANGER);
    let first = in_thread(posted(&test, HOUR, 1, "a"));
    test.app.receive(DiscordEvent::Posted(first)).await;
    let lobby = ChannelId::new(8);
    let private = Place::PrivateThread { is_member: true, manage_threads: false };
    test.discord.edit(|state| {
        for (person, channel, place) in [
            (officer, CHANNEL, Place::Channel),
            (officer, THREAD, private),
            (officer, lobby, Place::Channel),
            (other, CHANNEL, Place::Channel),
            (other, lobby, Place::Channel),
        ] {
            state.access.insert((person, channel), open(place));
        }
    });
    let alone = Audience::Person(officer);
    assert_eq!(sources(&test, alone, officer).await.unwrap(), [CHANNEL, THREAD]);
    let there = Audience::Channel(lobby);
    assert_eq!(sources(&test, there, officer).await.unwrap(), [CHANNEL], "others read it too");
    // Someone who can see nothing there gets nothing, even where the others can.
    assert!(sources(&test, there, UserId::new(3)).await.unwrap().is_empty());
    // Asked afresh each time, and a failure is not taken for a yes.
    test.discord.edit(|state| state.access.remove(&(officer, CHANNEL)));
    assert_eq!(sources(&test, alone, officer).await.unwrap(), [THREAD]);
    test.discord.fail_next(ErrorKind::Unavailable);
    assert!(sources(&test, alone, officer).await.is_err());

    let mut caller = TestApp::caller(AccessLevel::Officer);
    assert_eq!(memory::audience(&caller), alone, "a DM");
    caller.guild = Some(GuildId::new(9));
    assert_eq!(memory::audience(&caller), Audience::Channel(CHANNEL));
    let places = test.app.services.store.messages().places().await.unwrap();
    assert!(places.contains(&ChannelPlace { id: THREAD, parent: Some(CHANNEL) }));
}
