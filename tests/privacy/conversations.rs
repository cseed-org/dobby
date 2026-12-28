//! What Dobby passes on from a conversation, in the real program: nothing that was deleted, nothing
//! that others wrote, no private values, and nothing into its log.

use dobby_core::ids::ChannelId;
use dobby_store::Store;
use dobby_testkit::{
    Simulation,
    discord::{Failure, SimulatedDiscord},
    model::SimulatedModel,
};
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

/// Where Dobby answered last, and where the conversation goes on.
fn place(club: &Simulation) -> ChannelId {
    club.discord.written_by_dobby().last().unwrap().at.channel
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
    let here = place(&club);
    let second = club.ask(sam, here, "we need a chocolate cake");
    let sent = sent_since(&club, 2);
    assert!(sent.contains("surprise party") && sent.contains("balloons"), "it knows both so far");

    club.discord.edit(second, &format!("<@{}> we need lemonade", SimulatedDiscord::DOBBY));
    let before = club.model.requests().len();
    club.will_say("At six.");
    club.ask(sam, here, "when do we start?");
    let sent = sent_since(&club, before);
    assert!(sent.contains("surprise party") && sent.contains("balloons"), "nobody changed these");
    for gone in ["chocolate", "likes cake", "lemonade"] {
        assert!(!sent.contains(gone), "{gone} was sent after the edit: {sent}");
    }

    // The answer about the start was made from this message too.
    club.discord.delete(channel, &[first]);
    let before = club.model.requests().len();
    club.will_say("Everyone.");
    club.ask(sam, here, "who is invited?");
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
    let here = place(&club);
    club.ask(sam, here, "and what else?");

    let sent = sent_since(&club, 0);
    assert!(sent.contains("wombats"));
    let id = robin.to_string();
    for value in private.into_iter().chain([id.as_str(), "treasurer"]) {
        assert!(!sent.contains(value), "{value} was sent: {sent}");
    }
    club.end();
}

/// Told in a channel that Dobby remembers, and in a DM.
#[test]
fn an_address_that_someone_tells_dobby_is_neither_sent_nor_kept() {
    const ADDRESS: &str = "sam.zanzibar@example.org";
    let mut club = simulation();
    let sam = club.officer("Sam");
    let (channel, dm) = (club.discord.channel("general"), club.discord.dm(sam));
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    runtime.block_on(async {
        let store = Store::open(&club.dobby.database()).unwrap();
        let now = Simulation::START.parse().unwrap();
        store.channels().remember([channel].into(), sam, now).await.unwrap();
    });
    club.start();
    club.say(sam, channel, "The wombats are booked");
    let told = format!("my email is {ADDRESS}");
    club.ask(sam, channel, &told);
    club.say(sam, dm, &told);

    let answers = club.discord.written_by_dobby();
    assert_eq!(answers.len(), 2, "{answers:?}");
    for answer in answers {
        assert!(answer.text.contains("/email") && !answer.text.contains("zanzibar"), "{answer:?}");
    }
    assert!(club.model.requests().is_empty());
    assert!(!club.dobby.log().contains("zanzibar"));
    let files = std::fs::read_dir(club.dobby.folder()).unwrap().map(|file| file.unwrap().path());
    let database = files.filter(|file| file.to_string_lossy().contains(".sqlite3"));
    let stored: Vec<u8> = database.flat_map(|file| std::fs::read(file).unwrap()).collect();
    let has = |word: &str| stored.windows(word.len()).any(|part| part == word.as_bytes());
    assert!(has("wombats"), "the channel is remembered");
    assert!(!has("zanzibar"), "the address is stored");
    club.end();
}

#[test]
fn an_exchange_stays_with_its_person_and_its_place() {
    let mut club = simulation();
    let (sam, robin) = (club.officer("Sam"), club.officer("Robin"));
    let (channel, dm) = (club.discord.channel("general"), club.discord.dm(sam));
    club.start();
    club.will_say("Dobby likes quokkas.");
    club.ask(robin, channel, "tell me about quokkas");
    let robins = place(&club);
    club.will_say("Dobby likes ocelots.");
    club.say(sam, dm, "tell me about ocelots");

    let before = club.model.requests().len();
    // In the channel, and where Robin's conversation goes on.
    for place in [channel, robins] {
        club.will_say("Dobby understands.");
        club.ask(sam, place, "and what else?");
    }
    let sent = sent_since(&club, before);
    for word in ["quokka", "ocelot"] {
        assert!(!sent.contains(word), "{word} was sent: {sent}");
    }
    let seen = [channel, robins].map(|place| club.discord.seen_by(robin, place));
    assert!(!format!("{seen:?}").contains("ocelot"), "a DM stays private: {seen:?}");
    club.end();
}

#[test]
fn what_people_and_the_model_say_is_not_in_the_log() {
    let mut club = simulation();
    let sam = club.officer("Samantha");
    let channel = club.discord.channel("general");
    club.start();
    club.discord.wait_for_command("task");
    club.will_say("Dobby adores wombats.");
    let question = club.ask(sam, channel, "tell me about platypuses");
    club.discord.edit(question, "tell me about hedgehogs");
    let task = serde_json::json!({"new": {"title": "Feed the ocelots", "due": "tomorrow"}});
    let asked = club.discord.command(sam, channel, "task", &task);
    let task = club.discord.answer(asked).text;
    let dm = club.discord.dm(sam);
    club.will_say("Dobby will write to them about axolotls.");
    club.say(sam, dm, "write to robin@example.org or 206-555-0123 about axolotls");
    // The model is away, and then Discord doesn't take the answer.
    club.say(sam, dm, "tell me about narwhals");
    club.will_say("Dobby adores pangolins.");
    club.discord.fail_next("POST", "/messages", Failure::Status(500));
    club.say(sam, dm, "tell me about pangolins");
    club.say(sam, channel, "good night, flamingos");
    assert!(club.dobby.stop().success());
    // All of it did happen, so it could have been logged.
    let said = format!("{task} {:?}", club.discord.written_by_dobby());
    for word in ["wombats", "ocelots", "axolotls", "isn't answering"] {
        assert!(said.contains(word), "{word} is not in {said}");
    }
    assert!(Value::from(club.model.requests()).to_string().contains("pangolins"));
    assert_eq!((club.discord.unexpected(), club.model.unexpected()), (vec![], vec![]));
    let log = club.dobby.log();
    assert!(log.contains("connected to Discord"));
    let animals =
        ["wombats", "platypuses", "hedgehogs", "ocelots", "axolotls", "narwhals", "pangolins"];
    let others = ["flamingos", "Samantha", "robin@example.org", "206-555-0123"];
    for word in animals.into_iter().chain(others) {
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
    assert!(said[0].text.ends_with("now"), "it is the model's answer: {said:?}");
    assert!(said[0].pings.is_empty(), "{said:?}");
    assert!(!said[0].text.contains("evil.example/login"), "{said:?}");
    club.end();
}
