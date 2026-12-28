//! The weekly digest: what is in it, for whom, and when.

use crate::world::{GUEST, ROBIN, SAM, World, message, text};
use async_trait::async_trait;
use dobby_app::{
    App, Feature,
    features::digest::{Digest, DigestPlan, DigestSources, catch_up_in_zone},
};
use dobby_core::{
    ErrorKind, Result, Sensitive,
    clock::Clock,
    ids::{ChannelId, UserId},
    ports::{
        dashboard::{Event, EventStatus, Reader},
        discord::{ChannelInfo, ChannelPlace, Destination},
    },
    schedule::{Schedule, Weekday},
    visibility::{ChannelAccess, Place, VisibleChannels},
};
use dobby_store::{DigestEnd, LastDigest, Setting, SettingChange, Store};
use dobby_testkit::{TestApp, fakes::FakeDashboard};
use jiff::{SignedDuration, Timestamp, civil::time};
use std::{
    ops::Range,
    sync::{Arc, Mutex},
};

const DIGEST: ChannelId = ChannelId::new(30);
const SECRET: ChannelId = ChannelId::new(31);

/// Stands in for the memory lane. Keeps the time it was asked about.
#[derive(Default)]
struct Fixture {
    /// With the note behind it.
    decisions: Vec<(ChannelId, &'static str, &'static str)>,
    /// Where something was not searched for decisions yet.
    behind: Vec<ChannelId>,
    /// On the dashboard, the latest first as it gives them.
    events: Vec<Event>,
    /// Someone who is no officer reads the digest's channel and the test channel.
    has_guests: bool,
    made: Mutex<Option<Range<Timestamp>>>,
    /// Happens once while the digest is being written, after it read the events.
    meanwhile: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

#[async_trait]
impl DigestSources for Fixture {
    async fn places(&self, _: &App, made: Range<Timestamp>) -> Result<Vec<ChannelPlace>> {
        *self.made.lock().unwrap() = Some(made);
        if let Some(happens) = self.meanwhile.lock().unwrap().take() {
            happens();
        }
        Ok(self.decisions.iter().map(|(id, ..)| ChannelPlace { id: *id, parent: None }).collect())
    }

    async fn decisions(
        &self,
        _: &App,
        _: Range<Timestamp>,
        channels: &VisibleChannels,
    ) -> Result<Vec<(Sensitive, &'static str)>> {
        let visible = self.decisions.iter().filter(|(channel, ..)| channels.contains(*channel));
        Ok(visible.map(|(_, text, note)| ((*text).into(), *note)).collect())
    }

    async fn behind(&self, _: &App, made: Range<Timestamp>) -> Result<Vec<ChannelPlace>> {
        assert_eq!(self.made.lock().unwrap().as_ref(), Some(&made), "the time of the decisions");
        Ok(self.behind.iter().map(|id| ChannelPlace { id: *id, parent: None }).collect())
    }
}

fn event(name: &str, starts_at: &str) -> Event {
    Event {
        starts_at: Some(starts_at.parse().unwrap()),
        location: Some("Hall 2".into()),
        ..FakeDashboard::event(name, name)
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
        if fixture.has_guests {
            for channel in [DIGEST, TestApp::CHANNEL] {
                state.access.insert((GUEST, channel), access);
            }
        }
    });
    world.test.dashboard.edit(|state| {
        state.officers = vec![FakeDashboard::officer("1", SAM)];
        state.events = fixture.events.clone();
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

async fn last(world: &World) -> Option<LastDigest> {
    world.app.services.store.digests().last().await.unwrap()
}

fn ended(due: &str, end: DigestEnd) -> Option<LastDigest> {
    Some(LastDigest { due: due.parse().unwrap(), end })
}

#[tokio::test]
async fn it_is_short_and_uses_only_what_all_its_readers_can_see() {
    let fixture = Fixture {
        decisions: vec![(TestApp::CHANNEL, "Mixer: May 9", ""), (SECRET, "Budget: secret", "")],
        events: vec![
            event("After a week", "2027-01-06T02:00:00Z"),
            event("Workshop", "2027-01-03T02:00:00Z"),
            event("Demo day", "2027-01-02T02:00:00Z"),
            Event { status: EventStatus::Draft, ..event("Draft", "2027-01-02T01:00:00Z") },
            Event { status: EventStatus::Cancelled, ..event("Off", "2027-01-01T02:00:00Z") },
            Event {
                starts_at: None,
                tentative_from: Some("2026-12-30".parse().unwrap()),
                ..FakeDashboard::event("Some day", "Some day")
            },
        ],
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
          **Coming up**\n- **Demo day**, Fri, Jan 1, 2027 at 18:00, Hall 2\n\
          - **Workshop**, Sat, Jan 2, 2027 at 18:00, Hall 2"]
    );
    // The club's calendar lists events too, so with it they would be there twice.
    world.test.dashboard.edit(|state| assert_eq!(state.reads, [("events", Reader::Dobby)]));
}

#[tokio::test]
async fn it_says_when_decisions_can_be_missing_in_a_channel_its_readers_see() {
    let decisions = vec![(TestApp::CHANNEL, "Mixer: May 9", "")];
    let (both, only_secret) = (vec![SECRET, TestApp::CHANNEL], vec![SECRET]);
    let post = "**Weekly digest**\n\n**Decided**\n- Mixer: May 9";
    let behind_too = format!("{post}\n\nSummaries are behind, so decisions can be missing.");
    for (decisions, behind, expected) in [
        (decisions.clone(), only_secret, vec![post.to_owned()]),
        (decisions, both.clone(), vec![behind_too]),
        // Nothing else to say means no post.
        (vec![], both, vec![]),
    ] {
        let (world, _) = world(Fixture { decisions, behind, ..Fixture::default() }).await;
        world.set("2026-12-28T17:00:00Z");
        world.work().await;
        assert_eq!(posts(&world), expected);
    }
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
async fn a_task_from_a_thread_is_in_it_only_if_all_its_readers_can_read_the_thread() {
    let (world, _) = world(Fixture::default()).await;
    let [public, hidden, private, unknown] = [32, 33, 34, 35].map(ChannelId::new);
    world.test.discord.edit(|state| {
        state.channels.push(ChannelInfo { id: SECRET, name: "board".into(), category: None });
        for (thread, channel) in [
            (public, TestApp::CHANNEL),
            (hidden, SECRET),
            (private, TestApp::CHANNEL),
            (unknown, TestApp::CHANNEL),
        ] {
            state.threads.insert(thread, (channel, None));
        }
        for (person, is_member) in [(SAM, true), (ROBIN, false)] {
            let place = Place::PrivateThread { is_member, manage_threads: false };
            let access = ChannelAccess { place, ..state.access[&(SAM, DIGEST)] };
            state.access.insert((person, private), access);
        }
    });
    for (title, thread, parent) in [
        ("Book the room", public, Some(TestApp::CHANNEL)),
        ("Hidden channel", hidden, Some(SECRET)),
        ("Private thread", private, Some(TestApp::CHANNEL)),
        ("Channel not said", unknown, None),
    ] {
        world.own_in(ChannelPlace { id: thread, parent }, SAM, title, "Dec 30").await;
    }
    world.set(TRIES[0]);
    world.work().await;
    assert_eq!(
        posts(&world),
        ["**Weekly digest**\n\n**Due this week**\n- **Book the room**, due Wed, Dec 30 (Sam)"]
    );
}

#[tokio::test]
async fn a_task_from_the_instagram_relay_is_in_no_digest() {
    let (world, _) = world(Fixture::default()).await;
    let (relay, thread) = (TestApp::CHANNEL, ChannelId::new(32));
    world.test.discord.edit(|state| state.threads.insert(thread, (relay, None)));
    let due = "Dec 30";
    world.app.set_dm_relay(Some(relay), SAM).await.unwrap();
    world.own(SAM, "Refund a stranger", due).await;
    let place = ChannelPlace { id: thread, parent: Some(relay) };
    world.own_in(place, SAM, "Answer a stranger", due).await;
    // The same channel without the relay, so nothing else keeps a task out.
    world.app.set_dm_relay(None, SAM).await.unwrap();
    world.own(SAM, "Book the room", due).await;
    world.set(TRIES[0]);
    world.work().await;
    assert_eq!(
        posts(&world),
        ["**Weekly digest**\n\n**Due this week**\n- **Book the room**, due Wed, Dec 30 (Sam)"]
    );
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

const TRIES: [&str; 3] = ["2026-12-28T17:00:00Z", "2026-12-28T17:01:00Z", "2026-12-28T17:05:00Z"];

#[tokio::test]
async fn events_are_left_out_where_a_guest_reads() {
    let events = vec![event("Demo day", "2027-01-02T02:00:00Z")];
    let (world, _) = world(Fixture { events, has_guests: true, ..Fixture::default() }).await;
    world.own(SAM, "Book the room", "Dec 30").await;
    world.set(TRIES[0]);
    world.work().await;
    let [post] = posts(&world).try_into().unwrap();
    assert!(post.contains("Book the room") && !post.contains("Demo day"), "{post}");
    // Whether they could be read is no news for a guest either.
    world.test.dashboard.edit(|state| assert!(state.reads.is_empty()));
}

#[tokio::test]
async fn events_are_left_out_only_after_three_tries_to_learn_who_reads() {
    for (failures, posted_at) in [(1, 1), (3, 2)] {
        let events = vec![event("Demo day", "2027-01-02T02:00:00Z")];
        let (world, _) = world(Fixture { events, ..Fixture::default() }).await;
        world.own(SAM, "Book the room", "Dec 30").await;
        for (number, time) in TRIES.into_iter().enumerate() {
            world.set(time);
            if number < failures {
                // The digest asks that first.
                world.test.discord.fail_next(ErrorKind::Unavailable);
            }
            world.work().await;
            assert_eq!(posts(&world).len(), usize::from(number >= posted_at), "{time}");
        }
        let [post] = posts(&world).try_into().unwrap();
        assert_eq!(post.contains("Demo day"), failures == 1, "{post}");
        assert!(post.contains("Book the room") && !post.contains("couldn't"), "{post}");
    }
}

#[tokio::test]
async fn a_guest_who_gets_access_after_the_events_were_read_sees_none() {
    let events = vec![event("Demo day", "2027-01-02T02:00:00Z")];
    let (world, fixture) = world(Fixture { events, ..Fixture::default() }).await;
    world.own(SAM, "Book the room", "Dec 30").await;
    let (discord, dashboard) = (Arc::clone(&world.test.discord), Arc::clone(&world.test.dashboard));
    *fixture.meanwhile.lock().unwrap() = Some(Box::new(move || {
        dashboard.edit(|state| assert_eq!(state.reads, [("events", Reader::Dobby)]));
        discord.edit(|state| {
            let access = state.access[&(SAM, DIGEST)];
            for channel in [DIGEST, TestApp::CHANNEL] {
                state.access.insert((GUEST, channel), access);
            }
        });
    }));
    world.set(TRIES[0]);
    world.work().await;
    assert!(fixture.meanwhile.lock().unwrap().is_none());
    let [post] = posts(&world).try_into().unwrap();
    assert!(post.contains("Book the room") && !post.contains("Demo day"), "{post}");
}

#[tokio::test]
async fn a_draft_is_named_only_with_its_task_and_only_among_officers() {
    for has_guests in [false, true] {
        let gala = Event { status: EventStatus::Draft, ..event("Gala", "2027-01-02T02:00:00Z") };
        let fixture = Fixture { events: vec![gala], has_guests, ..Fixture::default() };
        let (world, _) = world(fixture).await;
        let options =
            [("title", text("Order pizza")), ("due", text("Dec 30")), ("event", text("gala"))];
        let added = world.task(SAM, "new", &options).await.text();
        assert!(added.contains("for Gala"), "a task may name a draft: {added}");
        world.set("2026-12-28T17:00:00Z");
        world.work().await;
        let event = if has_guests { "" } else { ", for Gala" };
        let line = format!("- **Order pizza**, due Wed, Dec 30{event} (Sam)");
        assert_eq!(posts(&world), [format!("**Weekly digest**\n\n**Due this week**\n{line}")]);
    }
}

#[tokio::test]
async fn four_days_are_enough_also_when_the_clocks_go_forward_in_between() {
    let (world, _) = world(Fixture::default()).await;
    world.own(SAM, "Book the room", "Dec 30").await;
    let store = &world.app.services.store;
    for (day, at) in
        [(Weekday::Thursday, "2027-03-11T17:00:00Z"), (Weekday::Monday, "2027-03-15T16:00:00Z")]
    {
        let plan = DigestPlan { channel: DIGEST, day, time: time(9, 0, 0, 0) };
        let changes = DigestPlan::changes(Some(plan), "America/Los_Angeles").unwrap();
        if day == Weekday::Thursday {
            world.set("2027-03-09T17:00:00Z");
        }
        store.settings().apply(changes, None, world.app.now()).await.unwrap();
        world.work().await;
        let count = posts(&world).len();
        world.set(at);
        world.work().await;
        assert_eq!(posts(&world).len(), count + 1, "{at}");
    }
}

#[tokio::test]
async fn long_texts_and_line_breaks_stay_one_short_line() {
    let long: &str = "Marigold ".repeat(100).leak();
    let fixture = Fixture {
        decisions: vec![
            (TestApp::CHANNEL, "Mixer\n\n# Late\r\n- May 9", ""),
            (TestApp::CHANNEL, long, " (proposed)"),
        ],
        events: vec![event("Demo\n**day**", "2027-01-02T02:00:00Z")],
        ..Fixture::default()
    };
    let (world, _) = world(fixture).await;
    world.set("2026-12-28T17:00:00Z");
    world.work().await;
    let [post] = posts(&world).try_into().unwrap();
    assert!(post.contains("\n- Mixer # Late - May 9\n- Marigold"), "{post}");
    assert!(post.contains(r"- **Demo \*\*day\*\***, Fri, Jan 1"), "{post}");
    assert!(post.lines().all(|line| line.chars().count() <= 2 + 150), "{post}");
    // Cut off, it would look decided.
    let is_marked = |line: &str| line.starts_with("- Marigold") && line.ends_with(" (proposed)");
    assert!(post.lines().any(is_marked), "{post}");
}

#[tokio::test]
async fn another_time_or_time_zone_posts_no_second_one_in_the_same_week() {
    for moves_zone in [false, true] {
        let (world, _) = world(Fixture::default()).await;
        world.own(SAM, "Book the room", "Dec 30").await;
        world.set("2026-12-28T17:00:00Z");
        world.work().await;
        let store = &world.app.services.store;
        // Both are 19:00 UTC.
        let changes: Vec<SettingChange> = if moves_zone {
            DigestPlan::changes_for_zone(store, "Pacific/Honolulu").await.unwrap()
        } else {
            let plan =
                DigestPlan { channel: DIGEST, day: Weekday::Monday, time: time(11, 0, 0, 0) };
            DigestPlan::changes(Some(plan), "America/Los_Angeles").unwrap()
        };
        store.settings().apply(changes, None, world.app.now()).await.unwrap();
        world.work().await;
        for (at, count) in [("2026-12-28T19:00:00Z", 1), ("2027-01-04T19:00:00Z", 2)] {
            world.set(at);
            world.work().await;
            assert_eq!(posts(&world).len(), count, "{at}, zone: {moves_zone}");
            let posted = if count == 1 { "2026-12-28T17:00:00Z" } else { at };
            assert_eq!(last(&world).await, ended(posted, DigestEnd::Posted));
        }
    }
}

async fn move_to(world: &World, zone: &str) {
    let store = &world.app.services.store;
    catch_up_in_zone(&world.app, zone).await.unwrap();
    let changes = DigestPlan::changes_for_zone(store, zone).await.unwrap();
    store.settings().apply(changes, None, world.app.now()).await.unwrap();
    world.work().await;
}

#[tokio::test]
async fn a_move_that_jumps_over_its_time_posts_it_at_the_next_hour_allowed_and_once() {
    for (zone, moved, at) in [
        // Monday, 5:00 in Los Angeles, is 14:00 in Vienna.
        ("Europe/Vienna", "2026-12-28T13:00:00Z", "2026-12-28T13:00:00Z"),
        // 22:00 in Tokyo, so on Tuesday morning.
        ("Asia/Tokyo", "2026-12-28T13:00:00Z", "2026-12-29T00:00:00Z"),
    ] {
        let (world, _) = world(Fixture::default()).await;
        world.own(SAM, "Book the room", "Dec 30").await;
        world.set(moved);
        move_to(&world, zone).await;
        let early = usize::from(moved == at);
        assert_eq!(posts(&world).len(), early, "{zone}");
        world.set(at);
        world.work().await;
        assert_eq!(posts(&world).len(), 1, "{zone}");

        // There and back again within the week.
        move_to(&world, "America/Los_Angeles").await;
        for (time, count) in [("2026-12-29T17:00:00Z", 1), ("2027-01-04T17:00:00Z", 2)] {
            world.set(time);
            world.work().await;
            assert_eq!(posts(&world).len(), count, "{zone}, {time}");
        }
    }
}

/// At 5:00 on Monday in Los Angeles the club moves to Tokyo, where it is 22:00, so this week's digest
/// waits for the morning there. Then something else makes the usual one come first.
#[tokio::test]
async fn whatever_follows_a_move_there_is_one_digest_that_week_and_one_the_next() {
    #[derive(Debug)]
    enum Then {
        MovesTo(&'static str),
        LaterThatDay,
        ZoneWasNotSaved,
    }
    for (then, first, next) in [
        (Then::MovesTo("America/Los_Angeles"), "2026-12-28T17:00:00Z", "2027-01-04T17:00:00Z"),
        (Then::MovesTo("America/New_York"), "2026-12-28T14:00:00Z", "2027-01-04T14:00:00Z"),
        (Then::LaterThatDay, "2026-12-28T14:00:00Z", "2027-01-04T14:00:00Z"),
        (Then::ZoneWasNotSaved, "2026-12-28T17:00:00Z", "2027-01-04T17:00:00Z"),
    ] {
        let (world, _) = world(Fixture::default()).await;
        world.own(SAM, "Book the room", "Dec 30").await;
        world.set("2026-12-28T13:00:00Z");
        if matches!(then, Then::ZoneWasNotSaved) {
            catch_up_in_zone(&world.app, "Asia/Tokyo").await.unwrap();
            world.work().await;
        } else {
            move_to(&world, "Asia/Tokyo").await;
        }
        world.set("2026-12-28T13:30:00Z");
        match then {
            Then::MovesTo(zone) => move_to(&world, zone).await,
            Then::LaterThatDay => {
                let time = time(23, 0, 0, 0);
                let plan = DigestPlan { channel: DIGEST, day: Weekday::Monday, time };
                let changes = DigestPlan::changes(Some(plan), "Asia/Tokyo").unwrap();
                let settings = world.app.services.store.settings();
                settings.apply(changes, None, world.app.now()).await.unwrap();
                world.work().await;
            }
            Then::ZoneWasNotSaved => {}
        }
        assert_eq!(posts(&world).len(), 0, "{then:?}");
        // The second is 9:00 on Tuesday in Tokyo.
        for (at, count) in
            [(first, 1), ("2026-12-29T00:00:00Z", 1), ("2026-12-30T17:00:00Z", 1), (next, 2)]
        {
            world.set(at);
            world.work().await;
            assert_eq!(posts(&world).len(), count, "{then:?}, {at}");
        }
    }
}

#[tokio::test]
async fn a_move_that_jumps_over_nothing_posts_nothing_extra() {
    for (zone, moved, next) in [
        // Still to come in both, past in both, and later in the new one.
        ("America/New_York", "2026-12-28T13:00:00Z", "2026-12-28T14:00:00Z"),
        ("Europe/Vienna", "2026-12-29T13:00:00Z", "2027-01-04T08:00:00Z"),
        ("Pacific/Honolulu", "2026-12-28T13:00:00Z", "2026-12-28T19:00:00Z"),
    ] {
        let (world, _) = world(Fixture::default()).await;
        world.own(SAM, "Book the room", "Dec 30").await;
        world.set(moved);
        world.work().await;
        let before = posts(&world).len();
        move_to(&world, zone).await;
        assert_eq!(posts(&world).len(), before, "{zone}");
        world.set(next);
        world.work().await;
        assert_eq!(posts(&world).len(), before + 1, "{zone}");
    }
}

#[tokio::test]
async fn it_keeps_its_local_hour_on_both_daylight_saving_changes() {
    let (world, _) = world(Fixture::default()).await;
    world.own(SAM, "Book the room", "Dec 30").await;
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
    let (world, fixture) = world(Fixture::default()).await;
    world.own(SAM, "Book the room", "Dec 30").await;
    let made = || {
        let made = fixture.made.lock().unwrap().clone().unwrap();
        (made.start.to_string(), made.end.to_string())
    };
    let days = |from: &str, to: &str| (format!("{from}T17:00:00Z"), format!("{to}T17:00:00Z"));
    world.set("2026-12-29T04:00:00Z");
    world.work().await;
    assert_eq!(posts(&world).len(), 1);
    // Up to a day before, so that a decision found late is in the next one.
    assert_eq!(made(), days("2026-12-20", "2026-12-27"), "the first one covers a week");
    // Off from Tuesday to the Tuesday after: that Monday's is too old.
    world.set("2027-01-05T18:00:00Z");
    world.work().await;
    assert_eq!(posts(&world).len(), 1);
    assert_eq!(last(&world).await, ended("2027-01-04T17:00:00Z", DigestEnd::NotPosted));
    world.set("2027-01-11T17:00:00Z");
    world.work().await;
    assert_eq!(posts(&world).len(), 2);
    assert_eq!(made(), days("2026-12-27", "2027-01-10"), "the next one covers both weeks");
}

#[tokio::test]
async fn it_is_never_posted_twice() {
    for (failure, count, end) in [
        (ErrorKind::RateLimited, 1, DigestEnd::Posted),
        (ErrorKind::Timeout, 0, DigestEnd::Unsure),
        (ErrorKind::NotAllowed, 0, DigestEnd::NotPosted),
    ] {
        let (world, _) = world(Fixture::default()).await;
        world.own(SAM, "Book the room", "Dec 30").await;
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
        // For Dobby's page.
        assert_eq!(last(&world).await, ended("2026-12-28T17:00:00Z", end), "{failure:?}");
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
    assert_eq!(last(&world).await, None, "the backup doesn't know that it was posted");
    world.set("2027-01-04T17:00:00Z");
    world.work().await;
    assert_eq!(posts(&world).len(), 2);
    assert_eq!(last(&world).await, ended("2027-01-04T17:00:00Z", DigestEnd::Posted));
}

#[tokio::test]
async fn one_missed_before_a_late_restore_is_not_called_unposted() {
    let (world, _) = world(Fixture::default()).await;
    let folder = tempfile::tempdir().unwrap();
    let copy = folder.path().join("copy.sqlite3");
    world.app.services.store.backup(&copy).await.unwrap();
    // Monday's is still planned in the backup, and by Tuesday it is too late for it.
    world.set("2026-12-29T18:00:00Z");
    let store = Store::open(&copy).unwrap();
    store.finish_restore(world.test.clock.now()).await.unwrap();
    let world = world.restart(store);
    world.work().await;
    assert_eq!(last(&world).await, None);
}

#[tokio::test]
async fn without_the_dashboard_it_tries_again_and_then_says_so() {
    let unread = "\n\nDobby couldn't read the events from the dashboard.";
    for has_task in [true, false] {
        let (world, _) = world(Fixture::default()).await;
        let mut task = "";
        if has_task {
            world.own(SAM, "Book the room", "Dec 30").await;
            task = "\n\n**Due this week**\n- **Book the room**, due Wed, Dec 30 (Sam)";
        }
        for (time, count) in TRIES.into_iter().zip([0, 0, 1]) {
            world.set(time);
            world.test.dashboard.fail_next(ErrorKind::Unavailable);
            world.work().await;
            assert_eq!(posts(&world).len(), count, "{time}");
        }
        assert_eq!(posts(&world), [format!("**Weekly digest**{task}{unread}")]);
        assert_eq!(last(&world).await, ended(TRIES[0], DigestEnd::Posted));
    }
}

#[tokio::test]
async fn a_club_without_the_dashboard_reads_nothing_about_it() {
    let (world, _) = world(Fixture::default()).await;
    world.set(TRIES[0]);
    world.test.dashboard.fail_next(ErrorKind::NotConfigured);
    world.work().await;
    assert!(posts(&world).is_empty());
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
