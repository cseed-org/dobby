//! Questions in a channel and in a DM, through the real connection to Discord.

use crate::simulation;
use dobby_core::ids::ChannelId;

#[test]
fn a_mention_and_a_dm_are_answered_where_they_were_asked() {
    let mut club = simulation();
    let sam = club.officer("Sam");
    let (channel, dm) = (club.discord.channel("general"), club.discord.dm(sam));
    club.start();

    club.will_say("Half of the members, if you please.");
    let question = club.ask(sam, channel, "what is a quorum?");
    let said = club.discord.written_by_dobby();
    assert_eq!(said.len(), 1, "{said:?}");
    // A thread has the ID of the message it hangs on.
    let thread = ChannelId::new(question.get());
    assert_eq!(
        (said[0].at.channel, said[0].text.as_str()),
        (thread, "Half of the members, if you please.")
    );
    assert!(said[0].pings.is_empty());

    club.will_say("Dobby is well.");
    club.say(sam, dm, "How are you?");
    let said = club.discord.written_by_dobby();
    assert_eq!(said.len(), 2, "{said:?}");
    assert_eq!((said[1].at.channel, said[1].text.as_str()), (dm, "Dobby is well."));
    club.end();
}

#[test]
fn only_what_is_meant_for_dobby_and_from_someone_who_may_ask_reaches_the_model() {
    let mut club = simulation();
    let (sam, guest) = (club.officer("Sam"), club.discord.person("Robin", &[]));
    let channel = club.discord.channel("general");
    club.start();

    club.say(sam, channel, "Who brings the snacks?");
    assert!(club.discord.written_by_dobby().is_empty(), "nobody asked Dobby");
    club.ask(guest, channel, "what is a quorum?");
    assert_eq!(club.discord.written_by_dobby().len(), 1, "the guest hears that they may not");
    assert!(club.model.requests().is_empty());
    club.end();
}

#[test]
fn a_member_talks_to_dobby_too() {
    let mut club = simulation();
    let robin = club.member("Robin");
    let channel = club.discord.channel("general");
    club.start();
    club.model.answer_when("quorum", dobby_testkit::model::Answer::Text("Half.".into()));
    club.ask(robin, channel, "what is a quorum?");
    assert_eq!(club.discord.written_by_dobby()[0].text, "Half.");
    club.end();
}

#[test]
fn a_model_that_is_away_gets_the_person_an_apology() {
    let mut club = simulation();
    let sam = club.officer("Sam");
    let channel = club.discord.channel("general");
    club.start();
    // Nothing is queued, so the model answers with a 500.
    club.ask(sam, channel, "what is a quorum?");
    let said = club.discord.written_by_dobby();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].text.contains("thinking-magic isn't answering"), "{said:?}");
    assert!(!club.model.requests().is_empty(), "the model was asked");
    club.end();
}
