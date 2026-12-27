//! `/task` from the command to the DM and its buttons.

use crate::simulation;
use dobby_testkit::Simulation;
use serde_json::{Value, json};

fn propose(owner: dobby_core::ids::UserId) -> Value {
    json!({"new": {"title": "Book the room", "due": "tomorrow", "owner": owner.get().to_string()}})
}

fn offers(club: &Simulation, person: dobby_core::ids::UserId) -> usize {
    let dm = club.discord.dm(person);
    let seen = club.discord.seen_by(person, dm);
    seen.iter().filter(|message| message.text.contains("Will you take this task?")).count()
}

#[test]
fn a_proposed_task_is_offered_by_dm_and_accepted_with_its_button() {
    let mut club = simulation();
    let (sam, robin) = (club.officer("Sam"), club.officer("Robin"));
    let channel = club.discord.channel("general");
    club.start();
    club.discord.wait_for_command("task");

    let asked = club.discord.command(sam, channel, "task", &propose(robin));
    let answer = club.discord.answer(asked);
    assert!(answer.text.starts_with("Proposed to Robin:"), "{}", answer.text);
    assert_eq!(answer.private_to, Some(sam));
    assert!(club.discord.seen_by(robin, channel).is_empty());

    let offer = club.discord.wait_for_message(club.discord.dm(robin), "Will you take this task?");
    assert!(offer.text.contains("Book the room") && offer.text.contains("Sam"), "{}", offer.text);
    assert!(offer.pings.is_empty());
    let pressed = club.discord.press(robin, offer.at.message, "Accept #1");
    let news = club.discord.answer(pressed);
    assert!(news.text.starts_with("You took **Book the room**."), "{}", news.text);
    assert_eq!(news.at.message, offer.at.message, "the DM itself changes");

    let list = club.discord.command(sam, channel, "task", &json!({"list": {}}));
    let list = club.discord.answer(list);
    assert!(list.text.contains("(Robin took it)"), "{}", list.text);
    club.end();
}

#[test]
fn an_offer_waits_for_the_morning_and_comes_once_also_after_a_crash() {
    let mut club = simulation();
    let (sam, robin) = (club.officer("Sam"), club.officer("Robin"));
    let channel = club.discord.channel("general");
    club.start();
    club.discord.wait_for_command("task");
    // 21:30 for the club.
    club.set_time("2026-12-27T05:30:00Z");
    let asked = club.discord.command(sam, channel, "task", &propose(robin));
    let answer = club.discord.answer(asked);
    assert!(answer.text.ends_with("Dobby asks them by DM after 9:00."), "{}", answer.text);
    club.set_time("2026-12-27T16:59:59Z");
    assert_eq!(offers(&club, robin), 0, "it is quiet until 9:00");

    club.dobby.kill();
    club.set_time("2026-12-27T17:30:00Z");
    assert_eq!(offers(&club, robin), 0);
    club.start();
    assert_eq!(offers(&club, robin), 1);
    club.dobby.kill();
    club.start();
    club.set_time("2026-12-28T20:00:00Z");
    assert_eq!(offers(&club, robin), 1, "nobody is asked twice");
    club.end();
}

#[test]
fn only_officers_can_use_tasks_or_get_them() {
    let mut club = simulation();
    let (sam, robin) = (club.officer("Sam"), club.member("Robin"));
    let channel = club.discord.channel("general");
    club.start();
    club.discord.wait_for_command("task");
    let mine = json!({"new": {"title": "Book the room", "due": "tomorrow"}});
    let refused = club.discord.command(robin, channel, "task", &mine);
    let refused = club.discord.answer(refused);
    assert_eq!(refused.private_to, Some(robin));
    assert!(refused.text.contains("You don't have access to that."), "{}", refused.text);
    let refused = club.discord.command(sam, channel, "task", &propose(robin));
    let refused = club.discord.answer(refused).text;
    assert!(refused.contains("Only officers can have tasks."), "{refused}");
    club.set_time("2026-12-28T20:00:00Z");
    assert_eq!(offers(&club, robin), 0);

    let list = club.discord.command(sam, channel, "task", &json!({"list": {}}));
    let list = club.discord.answer(list).text;
    assert!(list.starts_with("You have no open tasks."), "{list}");
    club.end();
}
