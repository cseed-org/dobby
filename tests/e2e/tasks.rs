//! `/task` from the command to the list and its buttons.

use crate::simulation;
use dobby_core::ids::{ChannelId, UserId};
use dobby_testkit::{Simulation, discord::Seen};
use serde_json::{Value, json};

fn propose(owner: UserId) -> Value {
    let owner = owner.get().to_string();
    json!({"new": {"title": "Book the room", "due": "2027-03-01", "owner": owner}})
}

fn task(club: &Simulation, person: UserId, channel: ChannelId, options: &Value) -> Seen {
    let answer = club.discord.answer(club.discord.command(person, channel, "task", options));
    assert_eq!(answer.private_to, Some(person));
    answer
}

#[test]
fn an_offered_task_sends_no_dm_and_is_taken_from_the_list() {
    let mut club = simulation();
    let (sam, robin) = (club.officer("Sam"), club.officer("Robin"));
    let channel = club.discord.channel("general");
    club.start();
    club.discord.wait_for_command("task");

    let told = "Dobby doesn't notify them. It is in their `/task list`, so tell them yourself.";
    let answer = task(&club, sam, channel, &propose(robin)).text;
    assert!(answer.starts_with("Proposed to Robin:") && answer.ends_with(told), "{answer}");
    let own = json!({"new": {"title": "Order pizza", "due": "2027-03-01"}});
    task(&club, sam, channel, &own);
    let reassign = json!({"reassign": {"number": 2, "owner": robin.get().to_string()}});
    let answer = task(&club, sam, channel, &reassign).text;
    assert!(answer.starts_with("Offered to Robin:") && answer.ends_with(told), "{answer}");

    // In the evening, the next morning, after a crash, and days later.
    let nothing_came = |club: &Simulation| {
        let seen = [channel, club.discord.dm(robin)].map(|at| club.discord.seen_by(robin, at));
        assert!(seen.iter().all(Vec::is_empty), "{seen:?}");
    };
    for time in ["2026-12-27T05:30:00Z", "2026-12-27T17:30:00Z"] {
        club.set_time(time);
        nothing_came(&club);
    }
    club.dobby.kill();
    club.start();
    club.set_time("2026-12-30T20:00:00Z");
    nothing_came(&club);

    let list = task(&club, robin, channel, &json!({"list": {}}));
    assert!(list.text.contains("**Book the room**, due Mon, Mar 1, 2027 (proposed by Sam"));
    assert!(list.text.contains("asks you to take it over)"), "{}", list.text);
    assert!(list.pings.is_empty());
    let news = club.discord.answer(club.discord.press(robin, list.at.message, "Accept #1"));
    assert!(news.text.starts_with("You took **Book the room**."), "{}", news.text);
    let news = club.discord.answer(club.discord.press(robin, list.at.message, "Decline #2"));
    assert!(news.text.starts_with("You declined **Order pizza**."), "{}", news.text);

    let list = task(&club, sam, channel, &json!({"list": {}})).text;
    assert!(list.contains("(Robin took it)") && list.contains("(Robin said no)"), "{list}");
    club.set_time("2026-12-31T20:00:00Z");
    for person in [sam, robin] {
        let dms = club.discord.seen_by(person, club.discord.dm(person));
        assert!(dms.is_empty(), "nobody gets a DM about the answer either: {dms:?}");
    }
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
    assert!(club.discord.seen_by(robin, club.discord.dm(robin)).is_empty());

    let list = club.discord.command(sam, channel, "task", &json!({"list": {}}));
    let list = club.discord.answer(list).text;
    assert!(list.starts_with("You have no open tasks."), "{list}");
    club.end();
}
