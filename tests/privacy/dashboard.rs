//! Money and requests on the officer dashboard stay between the dashboard and the person who asked.

use dobby_core::ids::{MessageId, UserId};
use dobby_testkit::{Simulation, dashboard::SimulatedDashboard, discord::Post};
use serde_json::{Value, json};

/// Some words of the request, its amounts as typed, as shown and in cents, and the comment of whoever
/// decided. No amount is short enough to be part of a time in the log by chance.
const PRIVATE: [&str; 10] = [
    "Zanzibar",
    "Quokka House",
    "4321.09",
    "4,321.09",
    "12,967.83",
    "432109",
    "1296783",
    "Ocelot",
    "narwhal",
    "wombats",
];

/// Answers each question about a purchase, until Dobby asks for receipts.
fn answer_questions(club: &mut Simulation, person: UserId) {
    let dm = club.discord.dm(person);
    let answers = [
        ("Who pays", "1"),
        ("What do you want to buy", "Zanzibar pizza"),
        ("Which shop", "Quokka House"),
        ("How many", "3"),
        ("What does one cost", "4321.09"),
        ("Tax and shipping", "4.56"),
        ("Which kind of cost", "1"),
        ("Which fund", "1"),
        ("one of these events", "skip"),
        ("What is it for", "Ocelot dinner"),
    ];
    for _ in 0..20 {
        let question = club.discord.seen_by(person, dm).pop().unwrap().text;
        if question.contains("receipt") {
            return;
        }
        let known = answers.iter().find(|(part, _)| question.contains(part));
        club.say(person, dm, known.map_or("skip", |(_, answer)| answer));
    }
    panic!("the questions don't end: {:?}", club.discord.seen_by(person, dm));
}

fn send_receipt(club: &mut Simulation, person: UserId) -> MessageId {
    let file = club.discord.upload("narwhal.pdf", "application/pdf", b"%PDF-1.7 synthetic");
    let dm = club.discord.dm(person);
    let message = club.discord.post_as(person, dm, Post::new("").file(file));
    club.dobby.wait_until_heard(message);
    message
}

#[test]
fn a_purchase_never_reaches_the_model_a_channel_or_the_log() {
    let dashboard = SimulatedDashboard::start();
    let mut club = Simulation::with(env!("CARGO_BIN_EXE_dobby"), &dashboard.settings());
    club.dobby.secret("DASHBOARD_TOKEN_FILE", SimulatedDashboard::TOKEN);
    let (sam, robin) = (club.officer("Sam"), club.officer("Robin"));
    let (channel, dm) = (club.discord.channel("general"), club.discord.dm(sam));
    dashboard.set_time(Simulation::START);
    dashboard.officer(sam, "Sam");
    dashboard.officer(robin, "Robin");
    club.start();
    club.discord.wait_for_command("request");

    let asked = club.discord.command(sam, channel, "request", &json!({"kind": "purchase"}));
    assert_eq!(club.discord.answer(asked).private_to, Some(sam));
    answer_questions(&mut club, sam);
    send_receipt(&mut club, sam);
    club.say(sam, dm, "done");
    club.discord.wait_for_message(dm, "Total: $12,967.83");
    let card = club.discord.wait_for_message(dm, "Shall I?");
    assert_eq!(dashboard.purchases(), [""; 0], "not before Sam said yes");
    club.discord.press(sam, card.at.message, "Approve");
    club.discord.wait_for_message(dm, "is on its way");
    let made = dashboard.purchases();
    assert_eq!(made.len(), 1);
    let record = dashboard.record(&made[0]).unwrap();
    assert_eq!((&record["vendor"], &record["attachments"]), (&json!("Quokka House"), &json!(1)));

    // Someone decides on the dashboard, and Sam hears of it once.
    let mut set_time = |time: &str| {
        dashboard.set_time(time);
        club.set_time(time);
    };
    set_time("2026-12-26T20:06:00Z");
    dashboard.edit(&made[0], &json!({"status": "denied", "comment": "Too many wombats"}));
    set_time("2026-12-26T20:12:00Z");
    set_time("2026-12-26T20:18:00Z");
    let seen = club.discord.seen_by(sam, dm);
    let news = seen.iter().filter(|message| message.text.contains("Too many wombats"));
    assert_eq!(news.count(), 1, "{seen:?}");
    assert!(club.model.requests().is_empty(), "code asks and answers all of it");

    // Afterwards they talk, in the same DM and in the channel.
    for place in [dm, channel] {
        club.will_say("Dobby is well.");
        club.ask(sam, place, "how are you?");
    }
    let answers = club.discord.written_by_dobby();
    assert_eq!(answers.iter().filter(|said| said.text == "Dobby is well.").count(), 2);
    let sent = Value::from(club.model.requests()).to_string();
    assert!(sent.contains("how are you?"));
    let others = format!("{:?}", club.discord.seen_by(robin, channel));
    let elsewhere: Vec<_> = answers.iter().filter(|said| said.at.channel != dm).collect();
    let elsewhere = format!("{elsewhere:?}");
    assert!(club.dobby.stop().success());
    let log = club.dobby.log();
    for word in PRIVATE {
        assert!(!sent.contains(word), "{word} was sent to the model: {sent}");
        assert!(!others.contains(word) && !elsewhere.contains(word), "{word} left the DM");
        let line = log.lines().find(|line| line.contains(word));
        assert_eq!(line, None, "{word} is in the log");
    }
    let unexpected = [club.discord.unexpected(), club.model.unexpected(), dashboard.unexpected()];
    assert_eq!(unexpected.concat(), [""; 0]);
}
