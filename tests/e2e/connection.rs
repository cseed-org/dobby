//! What happens to messages when the connection to Discord breaks.

use crate::simulation;
use dobby_testkit::discord::{Failure, SimulatedDiscord};

#[test]
fn a_question_asked_while_the_connection_was_broken_is_answered_once() {
    let mut club = simulation();
    let sam = club.officer("Sam");
    let channel = club.discord.channel("general");
    club.start();
    club.will_say("Half of the members.");
    club.discord.drop_connection();
    club.ask(sam, channel, "what is a quorum?");
    assert_eq!(club.discord.written_by_dobby().len(), 1);
    assert_eq!(club.discord.connections(), (1, 1), "it goes on with the same session");
    club.end();
}

#[test]
fn after_an_outage_dobby_connects_again_and_leaves_old_questions_alone() {
    let mut club = simulation();
    let sam = club.officer("Sam");
    let channel = club.discord.channel("general");
    club.start();
    club.discord.go_down();
    let missed = format!("<@{}> are you there?", SimulatedDiscord::DOBBY);
    club.discord.post(sam, channel, &missed);
    club.discord.come_back();
    club.discord.wait_until_connected();

    club.will_say("Half of the members.");
    club.ask(sam, channel, "what is a quorum?");
    let said = club.discord.written_by_dobby();
    assert_eq!(said.len(), 1, "{said:?}");
    assert_eq!(said[0].text, "Half of the members.");
    assert_eq!(club.discord.connections().0, 2, "a new session");
    club.end();
}

#[test]
fn an_answer_that_may_have_arrived_is_not_sent_again() {
    let mut club = simulation();
    let sam = club.officer("Sam");
    let channel = club.discord.channel("general");
    club.start();
    club.will_say("Half of the members.");
    club.discord.fail_next("POST", "/messages", Failure::LoseAnswer);
    club.ask(sam, channel, "what is a quorum?");
    assert_eq!(club.discord.written_by_dobby().len(), 1);
    club.end();
}
