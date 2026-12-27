use super::{OFFICER, World};
use dobby_app::features::countdown::LATE_EVENT_CHANNEL;
use dobby_core::{
    ErrorKind,
    clock::Clock as _,
    ids::ChannelId,
    ports::{
        dashboard::{DesignState, Event, EventStatus, Ref},
        discord::Destination,
    },
};
use dobby_testkit::fakes::FakeDashboard;
use jiff::civil::date;

const NEWS: ChannelId = ChannelId::new(70);

fn event(id: &str, name: &str) -> Event {
    let mut event = FakeDashboard::event(id, name);
    event.location = Some("Hall".into());
    event.capacity = Some(80);
    event.rsvps.registered = 41;
    event.hosts = vec![event.lead.clone().unwrap(), Ref { id: "u2".into(), name: "Kim".into() }];
    event.design.indicator = DesignState::Requested;
    event.design.open = 1;
    event.design.due_date = Some(date(2026, 12, 24));
    event.purchases.waiting = 2;
    event.purchases.needed_by = Some(date(2027, 1, 6));
    event
}

fn add(world: &World, events: Vec<Event>) {
    world.test.dashboard.edit(|state| state.events.extend(events));
}

#[tokio::test]
async fn one_event_at_a_glance() {
    let world = World::new().await;
    add(&world, vec![event("e1", "Synthetic mixer")]);
    let text = world.command("event", Some(("name", " MIXER "))).await;
    let expected = "**Synthetic mixer**\n<t:1799460000:f> (<t:1799460000:R>) · Hall\n\
                    **Design:** in progress, 1 open, due Dec 24\n\
                    **Purchases:** 2 waiting for approval, 0 approved, 0 done, needed by Jan 6\n\
                    **RSVPs:** 41 of 80\n**Hosts:** Sam (lead), Kim · Events\n\
                    **Late:** the design was due Dec 24";
    assert_eq!(text, expected);
}

#[tokio::test]
async fn an_unclear_name_gets_a_list_and_an_exact_one_an_answer() {
    let world = World::new().await;
    let mut over = FakeDashboard::event("e3", "Old gala");
    over.status = EventStatus::Completed;
    add(&world, vec![event("e2", "Mixer two"), FakeDashboard::event("e1", "Mixer"), over]);
    let list = world.command("event", None).await;
    assert!(list.starts_with("**Coming up**\n- Mixer ·"), "the soonest first: {list}");
    assert!(list.contains("Mixer two") && list.contains("something is late"));
    assert!(!list.contains("gala"));
    assert!(world.command("event", Some(("name", "mix"))).await.starts_with("Which one"));
    assert!(world.command("event", Some(("name", "mixer"))).await.starts_with("**Mixer**\n"));
    assert!(
        world.command("event", Some(("name", "gala"))).await.starts_with("**Old gala** (over)")
    );
    let none = world.command("event", Some(("name", "nothing"))).await;
    assert_eq!(none, "Dobby found no event with that name.");
}

#[tokio::test]
async fn only_officers_of_the_dashboard_see_events() {
    let world = World::new().await;
    add(&world, vec![event("e1", "Synthetic mixer")]);
    world.test.dashboard.edit(|state| state.officers.clear());
    assert!(!world.command("event", None).await.contains("mixer"));
}

#[tokio::test]
async fn what_is_late_is_posted_once_by_day() {
    let world = World::new().await;
    let mut cancelled = event("e2", "Cancelled one");
    cancelled.status = EventStatus::Cancelled;
    add(&world, vec![event("e1", "Synthetic mixer"), cancelled]);
    // Four in the morning for the club.
    let settings = world.test.app.services.store.settings();
    world.later(60).await;
    settings.set(&LATE_EVENT_CHANNEL, &NEWS, Some(OFFICER), world.test.clock.now()).await.unwrap();
    world.later(60).await;
    let posted = || world.sent_to(Destination::Channel(NEWS));
    assert_eq!(posted().len(), 0, "not at night");

    // A post that certainly failed is made again.
    world.test.clock.set("2026-12-26T18:00:00Z".parse().unwrap());
    world.test.discord.edit(|state| state.fail_next_send = Some(ErrorKind::RateLimited));
    world.run_jobs().await;
    assert_eq!(posted().len(), 0);
    world.later(31).await;
    assert_eq!(posted().len(), 1);
    assert!(posted()[0].contains("**Synthetic mixer**: the design was due Dec 24"));
    assert!(!posted()[0].contains("Cancelled"));
    world.later(31).await;
    assert_eq!(posted().len(), 1, "never repeated");

    // The next thing is new.
    world
        .test
        .dashboard
        .edit(|state| state.events[0].purchases.needed_by = Some(date(2026, 12, 25)));
    world.later(31).await;
    assert_eq!(posted().len(), 2);
    assert!(!posted()[1].contains("design"));
}

#[tokio::test]
async fn a_post_that_may_have_arrived_is_not_repeated() {
    let world = World::new().await;
    add(&world, vec![event("e1", "Synthetic mixer")]);
    world.test.clock.set("2026-12-26T18:00:00Z".parse().unwrap());
    let settings = world.test.app.services.store.settings();
    settings.set(&LATE_EVENT_CHANNEL, &NEWS, None, world.test.clock.now()).await.unwrap();
    world.run_jobs().await;
    world.test.discord.edit(|state| state.fail_next_send = Some(ErrorKind::Timeout));
    world.later(31).await;
    world.later(31).await;
    assert_eq!(world.sent_to(Destination::Channel(NEWS)).len(), 0);
}
