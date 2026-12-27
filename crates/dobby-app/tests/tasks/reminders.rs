//! The daily reminder, and everything that must not make it come twice or at night.

use crate::world::{ADA, ROBIN, SAM, World, message, person, text};
use dobby_app::jobs::{JobRunner, Runner};
use dobby_core::{ErrorKind, clock::Clock};
use dobby_store::Store;
use jiff::{SignedDuration, Timestamp, tz::TimeZone};
use std::{sync::Arc, time::Duration};
use twilight_model::application::interaction::application_command::CommandOptionValue;

/// Lets time pass hour by hour, and returns the local time of each DM or post that was sent.
async fn pass(world: &World, from: &str, hours: i64) -> Vec<String> {
    let zone = TimeZone::get("America/Los_Angeles").unwrap();
    let start: Timestamp = from.parse().unwrap();
    let mut times = vec![];
    for hour in 0..=hours {
        let now = start + SignedDuration::from_hours(hour);
        world.test.clock.set(now);
        let before = world.test.messages_sent();
        world.work().await;
        let local = now.to_zoned_datetime(zone.clone()).strftime("%m-%d %H:%M").to_string();
        times.extend(std::iter::repeat_n(local, world.test.messages_sent() - before));
    }
    times
}

#[tokio::test]
async fn one_dm_a_day_has_all_that_is_due_with_its_buttons() {
    let world = World::new().await;
    world.own(SAM, "Book the room", "Dec 28").await;
    world.own(SAM, "Order pizza", "Dec 28").await;
    world.own(ROBIN, "Print posters", "Dec 29").await;
    world.set("2026-12-27T17:00:00Z");
    world.work().await;
    world.work().await;
    let [dm] = world.dms(SAM).try_into().unwrap();
    assert_eq!(
        dm.text(),
        "Your tasks:\n- #1 **Book the room**, due tomorrow\n- #2 **Order pizza**, due tomorrow"
    );
    let labels: Vec<_> = dm.buttons().iter().map(|button| button.label.as_str()).collect();
    assert_eq!(
        labels,
        [
            "Done #1",
            "Snooze #1",
            "Reassign #1",
            "Done #2",
            "Snooze #2",
            "Reassign #2",
            "Stop these DMs"
        ]
    );
    assert!(world.dms(ROBIN).is_empty(), "hers is a day later");

    message(world.press(SAM, &dm, "Done #1").await);
    world.set("2026-12-28T17:00:00Z");
    world.work().await;
    let dms = world.dms(SAM);
    assert_eq!(dms[1].text(), "Your tasks:\n- #2 **Order pizza**, due today");
    assert_eq!(dms.len(), 2);
    assert_eq!(world.dms(ROBIN).len(), 1);
}

#[tokio::test]
async fn reminders_come_at_nine_on_both_daylight_saving_changes() {
    for (from, due, expected) in [
        ("2027-03-12T18:00:00Z", "2027-03-14", ["03-13 09:00", "03-14 09:00"]),
        ("2027-11-05T18:00:00Z", "2027-11-07", ["11-06 09:00", "11-07 09:00"]),
    ] {
        let world = World::new().await;
        world.set(from);
        world.own(SAM, "Book the room", due).await;
        assert_eq!(pass(&world, from, 72).await, expected);
    }
}

#[tokio::test]
async fn a_stop_in_the_middle_of_sending_repeats_nobody_and_forgets_nobody() {
    let world = World::new().await;
    for person in [SAM, ROBIN, ADA] {
        world.own(person, "Book the room", "Dec 28").await;
    }
    world.set("2026-12-27T17:00:00Z");
    // The second DM arrives, and Dobby stops before it knows.
    world.test.discord.edit(|state| state.hang_after = Some(1));
    let app = Arc::clone(&world.app);
    let stopped = tokio::spawn(async move {
        let runner = JobRunner::new(Runner::Everyday, Duration::ZERO).unwrap();
        while runner.tick(&app).await.unwrap() {}
    });
    while world.test.messages_sent() < 2 {
        tokio::task::yield_now().await;
    }
    stopped.abort();
    world.test.discord.edit(|state| state.hang_after = None);

    let store = world.app.services.store.clone();
    let world = world.restart(store);
    world.set("2026-12-27T17:07:00Z");
    world.work().await;
    world.set("2026-12-27T18:00:00Z");
    world.work().await;
    let counts = [SAM, ROBIN, ADA].map(|person| world.dms(person).len());
    assert_eq!(counts, [1, 1, 1]);
}

#[tokio::test]
async fn a_failed_dm_is_tried_again_only_if_it_certainly_did_not_arrive() {
    for (kind, sent) in [(ErrorKind::RateLimited, 1), (ErrorKind::Timeout, 0)] {
        let world = World::new().await;
        world.own(SAM, "Book the room", "Dec 28").await;
        world.set("2026-12-27T17:00:00Z");
        world.test.discord.edit(|state| state.fail_next_send = Some(kind));
        world.work().await;
        assert_eq!(world.test.messages_sent(), 0);
        world.set("2026-12-27T17:30:00Z");
        world.work().await;
        assert_eq!(world.test.messages_sent(), sent, "{kind:?}");
        // The next day has its own either way.
        world.set("2026-12-28T17:00:00Z");
        world.work().await;
        assert_eq!(world.test.messages_sent(), sent + 1);
    }
}

#[tokio::test]
async fn a_missed_day_is_told_once_and_not_at_night() {
    let world = World::new().await;
    world.own(SAM, "Book the room", "Dec 28").await;
    world.own(ROBIN, "Order pizza", "Dec 27").await;
    // Off from Saturday until Monday night at 23:00.
    let sent = pass(&world, "2026-12-29T07:00:00Z", 72).await;
    assert_eq!(sent, ["12-29 09:00", "12-29 09:00"]);
    let dm = world.dms(SAM).remove(0).text();
    assert_eq!(dm, "Your tasks:\n- #1 **Book the room**, was due Mon, Dec 28");
}

#[tokio::test]
async fn off_in_the_morning_means_later_that_day() {
    let world = World::new().await;
    world.own(SAM, "Book the room", "Dec 28").await;
    let sent = pass(&world, "2026-12-27T22:00:00Z", 4).await;
    assert_eq!(sent, ["12-27 14:00"]);
}

#[tokio::test]
async fn a_restore_repeats_nothing_and_goes_on_the_next_day() {
    let world = World::new().await;
    world.own(SAM, "Book the room", "Dec 28").await;
    world.own(ROBIN, "Order pizza", "Dec 29").await;
    let folder = tempfile::tempdir().unwrap();
    let copy = folder.path().join("copy.sqlite3");
    world.app.services.store.backup(&copy).await.unwrap();
    assert_eq!(pass(&world, "2026-12-27T17:00:00Z", 24).await.len(), 3);

    // Back to Saturday's backup, on Monday after 9:00.
    let store = Store::open(&copy).unwrap();
    store.finish_restore(world.test.clock.now()).await.unwrap();
    let world = world.restart(store);
    let sent = pass(&world, "2026-12-28T18:00:00Z", 72).await;
    assert_eq!(sent, ["12-29 09:00"], "only what was never sent: Robin's due day");
    assert_eq!(world.dms(ROBIN).len(), 2);
}

#[tokio::test]
async fn nothing_is_sent_when_nothing_should_be() {
    let world = World::new().await;
    let off = [("on", CommandOptionValue::Boolean(false))];
    // Muted, not accepted, declined, done, deleted, far away; and someone who is no officer now.
    world.own(SAM, "Muted", "Dec 28").await;
    world.task(SAM, "reminders", &off).await;
    world.own(ROBIN, "Done", "Dec 28").await;
    world.own(ROBIN, "Deleted", "Dec 28").await;
    world.own(ROBIN, "Far away", "2027-06-01").await;
    let list = world.task(ROBIN, "list", &[]).await;
    message(world.press(ROBIN, &list, "Done #2").await);
    world.task(ROBIN, "remove", &[("number", CommandOptionValue::Integer(3))]).await;
    world.own(ADA, "Left the board", "Dec 28").await;
    for (title, due) in [("Not answered", "Dec 28"), ("Declined", "Dec 29")] {
        world.propose(SAM, ROBIN, title, due).await;
    }
    world.work().await;
    let dm = world.dms(ROBIN).remove(0);
    message(world.press(ROBIN, &dm, "Decline #7").await);
    world.test.discord.edit(|state| {
        state.members.get_mut(&ADA).unwrap().roles.clear();
    });
    assert_eq!(pass(&world, "2026-12-26T19:00:00Z", 24 * 5).await, Vec::<String>::new());
}

#[tokio::test]
async fn closed_dms_are_noted_and_left_alone() {
    let world = World::new().await;
    world.own(SAM, "Book the room", "Dec 28").await;
    world.test.discord.edit(|state| state.closed_dms.insert(SAM));
    assert!(pass(&world, "2026-12-27T17:00:00Z", 1).await.is_empty());
    world.test.discord.edit(|state| state.closed_dms.clear());
    assert!(pass(&world, "2026-12-28T17:00:00Z", 1).await.is_empty());
    // Sam is told so, and how to change it.
    let options = [("title", text("Order pizza")), ("due", text("Jan 9"))];
    let added = world.task(SAM, "new", &options).await.text();
    assert!(added.contains("Reminders are off.") && !added.contains("by DM"), "{added}");
    let off = "Reminders are off. `/task reminders on:True` turns them on.";
    assert!(world.task(SAM, "list", &[]).await.text().ends_with(off));
    world.task(SAM, "reminders", &[("on", CommandOptionValue::Boolean(true))]).await;
    assert!(!world.task(SAM, "list", &[]).await.text().contains("Reminders are off"));
    assert_eq!(pass(&world, "2026-12-28T20:00:00Z", 1).await.len(), 1);
}

#[tokio::test]
async fn a_task_that_changed_hands_reminds_the_new_owner_only() {
    let world = World::new().await;
    world.own(SAM, "Book the room", "Dec 28").await;
    let options = [("number", CommandOptionValue::Integer(1)), ("owner", person(ROBIN))];
    world.task(SAM, "reassign", &options).await;
    world.work().await;
    // Not accepted yet, so it is still Sam's.
    world.set("2026-12-27T17:00:00Z");
    world.work().await;
    assert_eq!((world.dms(SAM).len(), world.dms(ROBIN).len()), (1, 1));
    let offer = world.dms(ROBIN).remove(0);
    message(world.press(ROBIN, &offer, "Accept #1").await);
    world.set("2026-12-28T17:00:00Z");
    world.work().await;
    assert_eq!((world.dms(SAM).len(), world.dms(ROBIN).len()), (1, 2));
}
