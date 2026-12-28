//! `/meeting` in a channel: who is told, when it ends, and what is refused.
#![allow(clippy::unwrap_used, clippy::panic)]

mod access;
mod limits;
mod notes;
mod proof;
mod providers;
mod recorded;
mod unsent;

use dobby_app::{
    App,
    command::Answer,
    jobs::{JobRunner, Runner},
    meetings,
    router::{Plan, Request, RequestKind},
};
use dobby_core::{
    ErrorKind,
    ids::{ChannelId, GuildId, MeetingId, MessageId, UserId},
    output::Visibility,
    ports::{
        dashboard::{EventStatus, NoteTarget},
        discord::{ChannelInfo, ChannelPlace, Destination, DiscordEvent, MessageRange},
    },
};
use dobby_testkit::{TestApp, fakes::FakeDashboard};
use jiff::SignedDuration;
use std::{sync::Arc, time::Duration};
use twilight_model::application::interaction::application_command::{
    CommandDataOption, CommandOptionValue,
};

const HERE: ChannelPlace = ChannelPlace { id: TestApp::CHANNEL, parent: None };
const THREAD: ChannelPlace =
    ChannelPlace { id: ChannelId::new(70), parent: Some(TestApp::CHANNEL) };

/// At noon UTC on 2026-12-26.
async fn world() -> TestApp {
    let test = TestApp::new(&meetings::features()).await;
    let general = ChannelInfo { id: TestApp::CHANNEL, name: "general".into(), category: None };
    test.discord.edit(|state| state.channels = vec![general]);
    test.dashboard.edit(|state| {
        state.officers = vec![FakeDashboard::officer("1", TestApp::OFFICER)];
        state.events = vec![
            FakeDashboard::event("mixer", "Spring mixer"),
            FakeDashboard::event("mixer-2", "Spring mixer *two*"),
        ];
        state.projects = vec![FakeDashboard::project("robot", "Robot arm")];
    });
    test
}

async fn meeting(
    app: &App,
    user: UserId,
    place: ChannelPlace,
    action: &str,
    about: Option<&str>,
) -> String {
    let about = about.map(|name| CommandDataOption {
        name: "about".into(),
        value: CommandOptionValue::String(name.into()),
    });
    let action = CommandDataOption {
        name: action.into(),
        value: CommandOptionValue::SubCommand(about.into_iter().collect()),
    };
    let kind =
        RequestKind::Command { name: "meeting".into(), options: vec![action], resolved: None };
    let (channel, parent, guild) = (place.id, place.parent, Some(GuildId::new(9)));
    let answer = match app.plan(Request { user, roles: None, channel, parent, guild, kind }).await {
        Plan::Refuse(message) => return message.text(),
        Plan::Reply(visibility, run) => {
            assert_eq!(visibility, Visibility::Private);
            run.run(app).await
        }
        _ => panic!("a command gets a reply"),
    };
    let Answer::Message(message) = answer else { panic!("a command gets a message") };
    message.text()
}

async fn start(test: &TestApp, about: Option<&str>) -> String {
    meeting(&test.app, TestApp::OFFICER, HERE, "start", about).await
}

async fn stop(test: &TestApp) -> String {
    meeting(&test.app, TestApp::OFFICER, HERE, "stop", None).await
}

fn said(test: &TestApp) -> Vec<(Destination, String)> {
    test.discord.edit(|state| state.sent.iter().map(|it| (it.to, it.message.text())).collect())
}

async fn is_open(test: &TestApp) -> bool {
    test.app.services.store.meetings().open_in(TestApp::CHANNEL).await.unwrap().is_some()
}

async fn work(test: &TestApp) {
    let runner = JobRunner::new(Runner::Everyday, Duration::ZERO).unwrap();
    while runner.tick(&test.app).await.unwrap() {}
}

#[tokio::test]
async fn the_channel_hears_when_it_begins_until_when_and_when_it_ended() {
    let test = world().await;
    let reply = start(&test, Some(" spring  MIXER ")).await;
    assert!(reply.starts_with("Dobby is noting this meeting."), "{reply}");
    let sent = said(&test);
    let [(to, text)] = &sent[..] else { panic!("one message: {sent:?}") };
    assert_eq!(*to, Destination::Channel(TestApp::CHANNEL));
    for part in ["about **Spring mixer**", "`/meeting stop`", "<t:1798297200:t>", "language model"]
    {
        assert!(text.contains(part), "{part} in {text}");
    }
    let open = test.app.services.store.meetings().open_in(TestApp::CHANNEL).await.unwrap().unwrap();
    assert_eq!(open.target, Some(NoteTarget::Event("mixer".into())));
    let first = test.discord.edit(|state| state.sent[0].at.message);
    assert_eq!((open.place, open.first_message), (Some(HERE), Some(first)));

    assert!(start(&test, None).await.contains("already"));
    assert_eq!(said(&test).len(), 1);
    assert!(stop(&test).await.starts_with("The meeting has ended."));
    assert!(said(&test)[1].1.contains("stopped noting"));
    assert!(!is_open(&test).await);
    assert!(stop(&test).await.starts_with("No meeting"));

    test.clock.advance(SignedDuration::from_hours(4));
    work(&test).await;
    assert_eq!(said(&test).len(), 2, "it ended already");
}

#[tokio::test]
async fn a_forgotten_one_ends_by_itself_also_after_a_restart() {
    let test = world().await;
    start(&test, None).await;
    assert!(said(&test)[0].1.starts_with("**Dobby is noting this meeting.**"));
    test.clock.advance(SignedDuration::from_secs(3 * 3600 - 1));
    work(&test).await;
    assert!(is_open(&test).await);
    test.clock.advance(SignedDuration::from_secs(1));
    let features = dobby_app::Registry::new(&meetings::features()).unwrap();
    let again = Arc::new(App::new(test.app.services.clone(), features));
    let runner = JobRunner::new(Runner::Everyday, Duration::ZERO).unwrap();
    while runner.tick(&again).await.unwrap() {}
    assert!(!is_open(&test).await);
    assert!(said(&test)[1].1.contains("stopped noting"));
}

#[tokio::test]
async fn a_thread_and_its_channel_can_each_have_one() {
    let test = world().await;
    start(&test, None).await;
    let reply = meeting(&test.app, TestApp::OFFICER, THREAD, "start", Some("robot arm")).await;
    assert!(reply.starts_with("Dobby is noting"), "{reply}");
    assert_eq!(said(&test)[1].0, Destination::Channel(THREAD.id));
    let event = DiscordEvent::ChannelDeleted { channel: TestApp::CHANNEL };
    test.app.receive(event).await;
    assert!(!is_open(&test).await);
    let reply = meeting(&test.app, TestApp::OFFICER, THREAD, "stop", None).await;
    assert!(reply.starts_with("No meeting"), "{reply}");
}

#[tokio::test]
async fn an_unclear_name_starts_nothing() {
    let test = world().await;
    let reply = start(&test, Some("mixer")).await;
    assert!(reply.contains("\n- Spring mixer \\*two\\*\n- Spring mixer"), "{reply}");
    assert!(start(&test, Some("Winter ball")).await.contains("no event or project"));
    assert!(start(&test, Some(" ")).await.contains("no event or project"));
    test.dashboard.edit(|state| {
        state.projects.push(FakeDashboard::project("other", "Spring Mixer"));
        state.events[1].status = EventStatus::Cancelled;
    });
    assert!(start(&test, Some("Spring mixer")).await.starts_with("Several"));
    assert!(start(&test, Some("two")).await.contains("no event or project"), "it is cancelled");
    assert!(said(&test).is_empty() && !is_open(&test).await);
}

#[tokio::test]
async fn only_officers_start_one_and_only_in_a_channel_that_fits() {
    let test = world().await;
    let reply = meeting(&test.app, TestApp::STRANGER, HERE, "start", None).await;
    assert!(!reply.contains("noting"), "{reply}");
    let unknown = ChannelPlace { id: ChannelId::new(80), parent: None };
    let reply = meeting(&test.app, TestApp::OFFICER, unknown, "start", None).await;
    assert!(reply.starts_with("Dobby takes no notes here."), "{reply}");
    test.app.set_dm_relay(Some(TestApp::CHANNEL), TestApp::OFFICER).await.unwrap();
    for place in [HERE, THREAD] {
        let reply = meeting(&test.app, TestApp::OFFICER, place, "start", None).await;
        assert!(reply.starts_with("Dobby takes no notes here."), "{reply}");
    }
    test.app.set_dm_relay(None, TestApp::OFFICER).await.unwrap();
    test.discord.edit(|state| state.unreadable.insert(TestApp::CHANNEL));
    assert!(start(&test, None).await.starts_with("Dobby can't read this channel."));
    let [(_, only)] = &said(&test)[..] else { panic!("one message: {:?}", said(&test)) };
    assert!(only.contains("not being noted"), "{only}");
    assert!(!is_open(&test).await);
}

#[tokio::test]
async fn nothing_is_noted_when_the_channel_could_not_be_told() {
    let test = world().await;
    test.discord.edit(|state| state.unwritable.insert(TestApp::CHANNEL));
    assert!(start(&test, None).await.starts_with("Dobby can't write in this channel"));
    assert!(!is_open(&test).await);
    test.discord.edit(|state| {
        state.unwritable.clear();
        state.fail_next_send = Some(ErrorKind::Unavailable);
    });
    start(&test, None).await;
    assert!(!is_open(&test).await);
    // The announcement may be there though the send failed.
    let [(to, only)] = &said(&test)[..] else { panic!("one message: {:?}", said(&test)) };
    assert!(*to == Destination::Channel(HERE.id) && only.contains("not being noted"), "{only}");
    assert!(start(&test, None).await.starts_with("Dobby is noting"), "nothing is in the way");

    // The end counts, though nobody hears of it.
    test.discord.edit(|state| state.fail_next_send = Some(ErrorKind::Unavailable));
    assert!(stop(&test).await.starts_with("The meeting has ended."));
    assert!(!is_open(&test).await);
}

#[tokio::test]
async fn one_that_ends_while_it_is_announced_never_began() {
    let test = world().await;
    let hold = Arc::new(tokio::sync::Barrier::new(2));
    test.discord.edit(|state| state.hold_next_send = Some(Arc::clone(&hold)));
    let other = async {
        hold.wait().await;
        let reply = stop(&test).await;
        hold.wait().await;
        reply
    };
    let (started, stopped) = tokio::join!(start(&test, None), other);
    assert!(started.contains("ended before it began"), "{started}");
    assert!(stopped.contains("not being noted"), "{stopped}");
    let sent = said(&test);
    // The announcement itself, and what whoever stopped it left for a channel that may have heard of it.
    assert_eq!(sent.len(), 2);
    assert!(sent.iter().all(|(_, text)| text.contains("not being noted")), "{sent:?}");
    let first = test.app.services.store.meetings().announced(MeetingId::new(1), MessageId::new(5));
    assert!(!first.await.unwrap());
}

#[tokio::test]
async fn nothing_from_before_the_announcement_is_ever_fetched() {
    let test = world().await;
    test.close_channel();
    test.discord.edit(|state| state.posted.push(TestApp::posted(5, "an earlier secret")));
    start(&test, None).await;
    let first = test.discord.edit(|state| state.sent[0].at.message);
    stop(&test).await;
    let runner = JobRunner::new(Runner::Model, Duration::ZERO).unwrap();
    while runner.tick(&test.app).await.unwrap() {}
    let pages = test.discord.edit(|state| state.pages.clone());
    assert!(pages.len() >= 2, "at the start, and for the notes");
    for (channel, range) in pages {
        assert_eq!(channel, HERE.id);
        assert!(matches!(range, MessageRange::After(after) if after >= first), "{range:?}");
    }
}

#[tokio::test]
async fn the_name_of_a_draft_event_is_said_only_where_officers_read() {
    let test = world().await;
    test.dashboard.edit(|state| state.events[0].status = EventStatus::Draft);
    start(&test, Some("Spring mixer")).await;
    let first = said(&test).remove(0).1;
    assert!(first.starts_with("**Dobby is noting this meeting about an event.**"), "{first}");
    stop(&test).await;
    test.close_channel();
    start(&test, Some("Spring mixer")).await;
    let last = said(&test).pop().unwrap().1;
    assert!(last.contains("about **Spring mixer**"), "{last}");
}

#[tokio::test]
async fn a_channel_hears_it_when_dobby_stopped_while_it_was_told() {
    for is_stopped in [true, false] {
        let test = world().await;
        // The announcement arrives, but Dobby never gets to know.
        test.discord.edit(|state| state.hang_after = Some(0));
        let cut = tokio::time::timeout(Duration::from_millis(200), start(&test, None)).await;
        assert!(cut.is_err() && is_open(&test).await);
        if is_stopped {
            assert!(stop(&test).await.contains("not being noted"));
        } else {
            // The job that ends it was added together with it.
            test.clock.advance(SignedDuration::from_hours(3));
            work(&test).await;
        }
        assert!(!is_open(&test).await);
        let (to, last) = said(&test).pop().unwrap();
        assert_eq!(to, Destination::Channel(HERE.id));
        assert!(last.contains("not being noted"), "{last}");
    }
}
