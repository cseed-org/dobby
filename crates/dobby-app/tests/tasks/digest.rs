//! The weekly digest: what is in it, for whom, and when.

use crate::world::{ROBIN, SAM, World, message};
use async_trait::async_trait;
use dobby_app::{
    App, Feature,
    features::digest::{Digest, DigestEvent, DigestPlan, DigestSources},
};
use dobby_core::{
    Error, ErrorKind, Result, Sensitive,
    clock::Clock,
    ids::{ChannelId, UserId},
    ports::discord::{ChannelPlace, Destination},
    schedule::{Schedule, Weekday},
    visibility::{ChannelAccess, Place, VisibleChannels},
};
use dobby_store::{Setting, Store};
use dobby_testkit::TestApp;
use jiff::{
    SignedDuration, Timestamp,
    civil::{Date, time},
};
use std::sync::{Arc, Mutex};

const DIGEST: ChannelId = ChannelId::new(30);
const SECRET: ChannelId = ChannelId::new(31);

/// Stands in for the memory and dashboard lanes. Keeps the time it was asked about.
#[derive(Default)]
struct Fixture {
    decisions: Vec<(ChannelId, &'static str)>,
    events: Vec<(&'static str, &'static str)>,
    events_fail: Option<ErrorKind>,
    since: Mutex<Option<Timestamp>>,
}

#[async_trait]
impl DigestSources for Fixture {
    async fn places(&self, _: &App, since: Timestamp) -> Result<Vec<ChannelPlace>> {
        *self.since.lock().unwrap() = Some(since);
        Ok(self.decisions.iter().map(|(id, _)| ChannelPlace { id: *id, parent: None }).collect())
    }

    async fn decisions(
        &self,
        _: &App,
        _: Timestamp,
        channels: &VisibleChannels,
    ) -> Result<Vec<Sensitive>> {
        let visible = self.decisions.iter().filter(|(channel, _)| channels.contains(*channel));
        Ok(visible.map(|(_, text)| (*text).into()).collect())
    }

    async fn events(&self, _: &App, _: Date, _: Date) -> Result<Vec<DigestEvent>> {
        if let Some(kind) = self.events_fail {
            return Err(Error::new(kind, "reading events"));
        }
        let event = |(title, starts_at): &(&str, &str)| DigestEvent {
            title: (*title).into(),
            starts_at: starts_at.parse().unwrap(),
            venue: Some("Hall 2".into()),
        };
        Ok(self.events.iter().map(event).collect())
    }
}

/// A digest on Mondays at 9:00. Sam and Robin read its channel and the test channel; only Sam reads
/// the secret one.
async fn world(fixture: Fixture) -> (World, Arc<Fixture>) {
    let fixture = Arc::new(fixture);
    let digest: Box<dyn Feature> = Box::new(Digest::new(fixture.clone()));
    let world = World::with(vec![digest]).await;
    let access =
        ChannelAccess { view_channel: true, read_message_history: true, place: Place::Channel };
    world.test.discord.edit(|state| {
        for (person, channel) in [
            (SAM, DIGEST),
            (ROBIN, DIGEST),
            (SAM, TestApp::CHANNEL),
            (ROBIN, TestApp::CHANNEL),
            (SAM, SECRET),
        ] {
            state.access.insert((person, channel), access);
        }
    });
    let plan = DigestPlan { channel: DIGEST, day: Weekday::Monday, time: time(9, 0, 0, 0) };
    let changes = DigestPlan::changes(Some(plan), "America/Los_Angeles").unwrap();
    world.app.services.store.settings().apply(changes, None, world.app.now()).await.unwrap();
    world.work().await;
    (world, fixture)
}

fn posts(world: &World) -> Vec<String> {
    world.test.discord.edit(|state| {
        let posts = state.sent.iter().filter(|sent| sent.to == Destination::Channel(DIGEST));
        posts.map(|sent| sent.message.text()).collect()
    })
}

#[tokio::test]
async fn it_is_short_and_uses_only_what_all_its_readers_can_see() {
    let fixture = Fixture {
        decisions: vec![(TestApp::CHANNEL, "Mixer: May 9"), (SECRET, "Budget: secret")],
        events: vec![("Demo day", "2027-01-02T02:00:00Z")],
        ..Fixture::default()
    };
    let (world, _) = world(fixture).await;
    world.own(SAM, "Order pizza", "today").await;
    world.own(ROBIN, "Book the room", "Dec 30").await;
    world.own(ROBIN, "Far away", "2027-03-01").await;
    world.own(SAM, "Finished", "Dec 30").await;
    let list = world.task(SAM, "list", &[]).await;
    message(world.press(SAM, &list, "Done #4").await);
    world.propose(SAM, ROBIN, "Not accepted", "Dec 30").await;
    world.set("2026-12-28T16:59:00Z");
    world.work().await;
    assert!(posts(&world).is_empty());
    world.set("2026-12-28T17:00:00Z");
    world.work().await;
    world.work().await;
    assert_eq!(
        posts(&world),
        ["**Weekly digest**\n\n**Decided**\n- Mixer: May 9\n\n\
          **Due this week**\n- **Book the room**, due Wed, Dec 30 (Robin)\n\n\
          **Late**\n- **Order pizza**, was due Sat, Dec 26 (Sam)\n\n\
          **Coming up**\n- **Demo day**, Fri, Jan 1, 2027 at 18:00, Hall 2"]
    );
}

#[tokio::test]
async fn a_task_from_a_channel_that_one_reader_cannot_see_is_left_out() {
    let (world, _) = world(Fixture::default()).await;
    world.own(SAM, "Book the room", "Dec 30").await;
    // Someone new can read the digest, but not the channel the task is from.
    world.test.discord.edit(|state| {
        let access = state.access[&(SAM, DIGEST)];
        state.access.insert((UserId::new(40), DIGEST), access);
    });
    world.set("2026-12-28T17:00:00Z");
    world.work().await;
    assert!(posts(&world).is_empty(), "and nothing else means no post at all");
}

#[tokio::test]
async fn a_task_of_someone_who_is_no_officer_any_more_is_left_out() {
    let (world, _) = world(Fixture::default()).await;
    world.own(ROBIN, "Book the room", "Dec 30").await;
    world.own(SAM, "Order pizza", "Dec 30").await;
    world.test.discord.edit(|state| state.members.get_mut(&ROBIN).unwrap().roles.clear());
    world.set("2026-12-28T17:00:00Z");
    world.work().await;
    let [post] = posts(&world).try_into().unwrap();
    assert!(post.contains("Order pizza") && !post.contains("Book the room"), "{post}");
}

#[tokio::test]
async fn long_sections_are_counted() {
    let (world, _) = world(Fixture::default()).await;
    for number in 0..7 {
        world.own(SAM, &format!("Task {number}"), "Dec 30").await;
    }
    world.set("2026-12-28T17:00:00Z");
    world.work().await;
    let [post] = posts(&world).try_into().unwrap();
    assert!(post.contains("Task 4") && !post.contains("Task 5") && post.ends_with("\nand 2 more"));
}

#[tokio::test]
async fn it_keeps_its_local_hour_on_both_daylight_saving_changes() {
    let events = vec![("Demo day", "2027-12-01T02:00:00Z")];
    let (world, _) = world(Fixture { events, ..Fixture::default() }).await;
    // The Mondays around both Sundays on which the clocks change.
    for (before, at) in [
        ("2027-03-08T16:59:00Z", "2027-03-08T17:00:00Z"),
        ("2027-03-15T15:59:00Z", "2027-03-15T16:00:00Z"),
        ("2027-11-01T15:59:00Z", "2027-11-01T16:00:00Z"),
        ("2027-11-08T16:59:00Z", "2027-11-08T17:00:00Z"),
    ] {
        world.set(before);
        world.work().await;
        let count = posts(&world).len();
        world.set(at);
        world.work().await;
        assert_eq!(posts(&world).len(), count + 1, "{at}");
    }
}

#[tokio::test]
async fn a_late_start_still_posts_it_and_a_missed_day_does_not() {
    let events = vec![("Demo day", "2027-12-01T02:00:00Z")];
    let (world, fixture) = world(Fixture { events, ..Fixture::default() }).await;
    let since = || fixture.since.lock().unwrap().unwrap().to_string();
    world.set("2026-12-29T04:00:00Z");
    world.work().await;
    assert_eq!(posts(&world).len(), 1);
    assert_eq!(since(), "2026-12-21T17:00:00Z", "the first one covers a week");
    // Off from Tuesday to the Tuesday after: that Monday's is too old.
    world.set("2027-01-05T18:00:00Z");
    world.work().await;
    assert_eq!(posts(&world).len(), 1);
    world.set("2027-01-11T17:00:00Z");
    world.work().await;
    assert_eq!(posts(&world).len(), 2);
    assert_eq!(since(), "2026-12-28T17:00:00Z", "the next one covers both weeks");
}

#[tokio::test]
async fn it_is_never_posted_twice() {
    for (failure, count) in [(ErrorKind::RateLimited, 1), (ErrorKind::Timeout, 0)] {
        let events = vec![("Demo day", "2027-12-01T02:00:00Z")];
        let (world, _) = world(Fixture { events, ..Fixture::default() }).await;
        world.set("2026-12-28T17:00:00Z");
        world.test.discord.edit(|state| state.fail_next_send = Some(failure));
        world.work().await;
        assert_eq!(posts(&world).len(), 0);
        for minutes in [1, 5, 30] {
            let nine: Timestamp = "2026-12-28T17:00:00Z".parse().unwrap();
            world.test.clock.set(nine + SignedDuration::from_mins(minutes));
            world.work().await;
        }
        assert_eq!(posts(&world).len(), count, "{failure:?}");
    }
}

#[tokio::test]
async fn a_restore_posts_no_digest_that_was_due_before_it() {
    let (world, _) = world(Fixture::default()).await;
    world.own(SAM, "Book the room", "Dec 30").await;
    let folder = tempfile::tempdir().unwrap();
    let copy = folder.path().join("copy.sqlite3");
    world.app.services.store.backup(&copy).await.unwrap();
    world.set("2026-12-28T17:00:00Z");
    world.work().await;
    assert_eq!(posts(&world).len(), 1);
    world.set("2026-12-28T18:00:00Z");
    let store = Store::open(&copy).unwrap();
    store.finish_restore(world.test.clock.now()).await.unwrap();
    let world = world.restart(store);
    world.work().await;
    assert_eq!(posts(&world).len(), 1);
    world.set("2027-01-04T17:00:00Z");
    world.work().await;
    assert_eq!(posts(&world).len(), 2);
}

#[tokio::test]
async fn without_the_dashboard_it_tries_again_and_then_does_without_events() {
    let fixture = Fixture { events_fail: Some(ErrorKind::Unavailable), ..Fixture::default() };
    let (world, _) = world(fixture).await;
    world.own(SAM, "Book the room", "Dec 30").await;
    for (time, count) in [("17:00", 0), ("17:01", 0), ("17:05", 1)] {
        world.set(&format!("2026-12-28T{time}:00Z"));
        world.work().await;
        assert_eq!(posts(&world).len(), count, "{time}");
    }
}

#[tokio::test]
async fn without_a_channel_or_a_time_nothing_is_posted() {
    let world = World::new().await;
    world.own(SAM, "Book the room", "2027-01-04").await;
    // Something else than Dobby's page left it half set.
    const SCHEDULE: Setting<Schedule> = Setting::new("digest_schedule");
    let schedule = Schedule::Day { zone: "UTC".into(), time: time(18, 0, 0, 0) };
    let settings = world.app.services.store.settings();
    settings.set(&SCHEDULE, &schedule, None, world.app.now()).await.unwrap();
    world.work().await;
    world.set("2026-12-27T18:00:00Z");
    world.work().await;
    assert_eq!(world.test.messages_sent(), 0);
}
