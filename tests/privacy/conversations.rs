//! What Dobby passes on from a conversation, in the real program: nothing that was deleted, nothing
//! that others wrote, no private values, and nothing into its log.

use dobby_testkit::{Simulation, discord::SimulatedDiscord, model::SimulatedModel};
use serde_json::Value;

fn simulation() -> Simulation {
    Simulation::new(env!("CARGO_BIN_EXE_dobby"))
}

/// Everything the model got since there were this many requests.
fn sent_since(club: &Simulation, before: usize) -> String {
    let requests = club.model.requests();
    assert!(requests.len() > before, "the model was asked");
    Value::from(requests[before..].to_vec()).to_string()
}

#[test]
fn a_deleted_or_edited_question_is_not_used_again() {
    let mut club = simulation();
    let sam = club.officer("Sam");
    let channel = club.discord.channel("general");
    club.start();
    club.will_say("Dobby will bring balloons.");
    let first = club.ask(sam, channel, "the surprise party is on Friday");
    club.will_say("Dobby likes cake.");
    let second = club.ask(sam, channel, "we need a chocolate cake");
    let sent = sent_since(&club, 2);
    assert!(sent.contains("surprise party") && sent.contains("balloons"), "it knows both so far");

    club.discord.edit(second, &format!("<@{}> we need lemonade", SimulatedDiscord::DOBBY));
    let before = club.model.requests().len();
    club.will_say("At six.");
    club.ask(sam, channel, "when do we start?");
    let sent = sent_since(&club, before);
    assert!(sent.contains("surprise party") && sent.contains("balloons"), "nobody changed these");
    for gone in ["chocolate", "likes cake", "lemonade"] {
        assert!(!sent.contains(gone), "{gone} was sent after the edit: {sent}");
    }

    // The answer about the start was made from this message too.
    club.discord.delete(channel, &[first]);
    let before = club.model.requests().len();
    club.will_say("Everyone.");
    club.ask(sam, channel, "who is invited?");
    let sent = sent_since(&club, before);
    for gone in ["surprise party", "balloons", "chocolate", "At six"] {
        assert!(!sent.contains(gone), "{gone} was sent after the deletion: {sent}");
    }
    club.end();
}

#[test]
fn the_model_gets_no_private_values_and_nothing_that_others_wrote() {
    let mut club = simulation();
    let (sam, robin) = (club.officer("Sam"), club.officer("Robin"));
    let channel = club.discord.channel("general");
    club.start();
    club.say(robin, channel, "The treasurer resigned in secret");
    club.will_say("Dobby understands.");
    let private = ["robin@example.org", "206-555-0123", "4111 1111 1111 1111", "example.org/form"];
    let question = format!("write to {} about <@{robin}> and wombats", private.join(", "));
    club.ask(sam, channel, &question);
    club.will_say("Dobby understands.");
    club.ask(sam, channel, "and what else?");

    let sent = sent_since(&club, 0);
    assert!(sent.contains("wombats"));
    let id = robin.to_string();
    for value in private.into_iter().chain([id.as_str(), "treasurer"]) {
        assert!(!sent.contains(value), "{value} was sent: {sent}");
    }
    club.end();
}

#[test]
fn what_people_and_the_model_say_is_not_in_the_log() {
    let mut club = simulation();
    let sam = club.officer("Samantha");
    let channel = club.discord.channel("secret-channel");
    club.start();
    club.discord.wait_for_command("task");
    club.will_say("Dobby adores wombats.");
    let question = club.ask(sam, channel, "tell me about platypuses");
    club.discord.edit(question, "tell me about hedgehogs");
    let task = serde_json::json!({"new": {"title": "Feed the ocelots", "due": "tomorrow"}});
    let asked = club.discord.command(sam, channel, "task", &task);
    club.discord.answer(asked);
    club.say(sam, channel, "good night, flamingos");
    assert!(club.dobby.stop().success());
    let log = club.dobby.log();
    assert!(log.contains("connected to Discord"));
    for word in ["wombats", "platypuses", "hedgehogs", "ocelots", "flamingos", "Samantha"] {
        assert!(!log.contains(word), "{word} is in the log");
    }
    for token in [SimulatedDiscord::TOKEN, SimulatedModel::KEY] {
        assert!(!log.contains(token), "a key is in the log");
    }
}

#[test]
fn what_the_model_says_cannot_ping_or_link() {
    let mut club = simulation();
    let (sam, robin) = (club.officer("Sam"), club.officer("Robin"));
    let channel = club.discord.channel("general");
    club.start();
    club.will_say(&format!("@everyone <@{robin}> see https://evil.example/login now"));
    club.ask(sam, channel, "what is new?");
    let said = club.discord.written_by_dobby();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].pings.is_empty(), "{said:?}");
    assert!(!said[0].text.contains("evil.example/login"), "{said:?}");
    club.end();
}
