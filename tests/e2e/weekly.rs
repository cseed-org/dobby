//! What Dobby posts by itself on its days: the reminder and the weekly digest, across the change to
//! daylight saving time on 14 March 2027.

use crate::simulation;
use dobby_app::features::digest::DigestPlan;
use dobby_core::{
    ids::{ChannelId, UserId},
    schedule::Weekday,
};
use dobby_store::Store;
use dobby_testkit::{Simulation, discord::Failure};
use jiff::civil::time;
use serde_json::json;

fn plan_digest(club: &Simulation, channel: ChannelId) {
    let plan = DigestPlan { channel, day: Weekday::Monday, time: time(9, 0, 0, 0) };
    let changes = DigestPlan::changes(Some(plan), "America/Los_Angeles").unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    runtime.block_on(async {
        let store = Store::open(&club.dobby.database()).unwrap();
        store.settings().apply(changes, None, Simulation::START.parse().unwrap()).await.unwrap();
    });
}

fn add_task(club: &Simulation, person: UserId, channel: ChannelId, title: &str) {
    let task = json!({"new": {"title": title, "due": "2027-03-15"}});
    let asked = club.discord.command(person, channel, "task", &task);
    let answer = club.discord.answer(asked).text;
    assert!(answer.contains(title), "{answer}");
}

const REMINDER: &str = "Your tasks:";
const DIGEST: &str = "**Weekly digest**";

/// How many messages in this channel have these words.
fn count(club: &Simulation, channel: ChannelId, words: &str) -> usize {
    let said = club.discord.written_by_dobby();
    said.iter().filter(|said| said.at.channel == channel && said.text.contains(words)).count()
}

#[test]
fn reminders_and_the_digest_come_once_at_nine_also_after_crashes_and_a_clock_change() {
    let mut club = simulation();
    let sam = club.officer("Sam");
    let channel = club.discord.channel("general");
    // Robin reads the digest, and doesn't see this one.
    club.officer("Robin");
    let board = club.discord.private_channel("board", &[]);
    club.discord.set_visible(board, sam, true);
    let dm = club.discord.dm(sam);
    club.set_time("2027-03-13T20:00:00Z");
    plan_digest(&club, channel);
    club.start();
    club.discord.wait_for_command("task");
    add_task(&club, sam, channel, "Book the room");
    add_task(&club, sam, board, "Plan the surprise");

    // Sunday, 8:30 and then 9:30. The day before, 9:00 was an hour later in UTC.
    club.set_time("2027-03-14T15:30:00Z");
    assert_eq!(count(&club, dm, REMINDER), 0, "it is quiet until 9:00");
    club.set_time("2027-03-14T16:30:00Z");
    assert_eq!(count(&club, dm, REMINDER), 1);
    club.dobby.kill();
    club.start();
    club.set_time("2027-03-14T20:00:00Z");
    assert_eq!(count(&club, dm, REMINDER), 1, "once a day, also after a crash");

    // Monday. Dobby is off at 9:00 and posts it when it is back.
    club.set_time("2027-03-15T15:59:59Z");
    assert_eq!(count(&club, channel, DIGEST), 0, "it is not 9:00 yet");
    club.dobby.kill();
    club.set_time("2027-03-15T16:00:00Z");
    club.start();
    let posted = club.discord.wait_for_message(channel, DIGEST);
    assert!(posted.text.contains("Book the room"), "{}", posted.text);
    assert!(!posted.text.contains("surprise"), "not all readers see where it is from");
    assert!(posted.pings.is_empty(), "{posted:?}");
    club.dobby.kill();
    club.start();
    club.set_time("2027-03-16T03:00:00Z");
    assert_eq!(count(&club, channel, DIGEST), 1, "it is posted once");
    assert_eq!(count(&club, dm, REMINDER), 2, "one for each day");
    assert_eq!(count(&club, dm, "Plan the surprise"), 2, "Sam's own DMs have both tasks");
    club.end();
}

#[test]
fn a_reminder_and_a_digest_whose_answer_was_lost_are_not_sent_again() {
    let mut club = simulation();
    let sam = club.officer("Sam");
    let (channel, dm) = (club.discord.channel("general"), club.discord.dm(sam));
    club.set_time("2027-03-14T20:00:00Z");
    plan_digest(&club, channel);
    club.start();
    club.discord.wait_for_command("task");
    add_task(&club, sam, channel, "Book the room");
    club.set_time("2027-03-15T15:59:00Z");
    let sent = |club: &Simulation| (count(club, dm, REMINDER), count(club, channel, DIGEST));
    let before = sent(&club).0;

    // Both are due at 9:00. They arrive, and Dobby never hears that they did.
    for _ in 0..2 {
        club.discord.fail_next("POST", "/messages", Failure::LoseAnswer);
    }
    club.set_time("2027-03-15T16:00:00Z");
    for time in ["2027-03-15T16:10:00Z", "2027-03-15T18:00:00Z"] {
        club.set_time(time);
    }
    club.dobby.kill();
    club.start();
    club.set_time("2027-03-16T03:00:00Z");
    assert_eq!(sent(&club), (before + 1, 1), "each is sent once");
    club.end();
}
