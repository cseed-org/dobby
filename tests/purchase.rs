//! A purchase filled in with the real program and the simulated dashboard. The end-to-end and the
//! privacy tests both have this module.

use dobby_core::ids::UserId;
use dobby_testkit::{
    Simulation,
    dashboard::SimulatedDashboard,
    discord::{Post, Seen},
};
use serde_json::json;

/// Dobby, running, with two officers whom the dashboard knows: Sam and Robin.
pub fn club() -> (SimulatedDashboard, Simulation, [UserId; 2]) {
    let dashboard = SimulatedDashboard::start();
    let mut club = Simulation::with(env!("CARGO_BIN_EXE_dobby"), &dashboard.settings());
    club.dobby.secret("DASHBOARD_TOKEN_FILE", SimulatedDashboard::TOKEN);
    dashboard.set_time(Simulation::START);
    let officers = ["Sam", "Robin"].map(|name| {
        let person = club.officer(name);
        dashboard.officer(person, name);
        person
    });
    club.start();
    club.discord.wait_for_command("request");
    (dashboard, club, officers)
}

/// Answers every question and sends a receipt. Returns the message with the card's buttons.
pub fn fill_in(club: &mut Simulation, person: UserId) -> Seen {
    let (channel, dm) = (club.discord.channel("shopping"), club.discord.dm(person));
    let asked = club.discord.command(person, channel, "request", &json!({"kind": "purchase"}));
    assert_eq!(club.discord.answer(asked).private_to, Some(person));
    answer_questions(club, person);

    let file = club.discord.upload("narwhal.pdf", "application/pdf", b"%PDF-1.7 synthetic");
    let receipt = club.discord.post_as(person, dm, Post::new("").file(file));
    club.dobby.wait_until_heard(receipt);
    club.say(person, dm, "done");
    club.discord.wait_for_message(dm, "Total: $162,967.83");
    club.discord.wait_for_message(dm, "Shall I?")
}

/// Until Dobby asks for receipts.
fn answer_questions(club: &mut Simulation, person: UserId) {
    let dm = club.discord.dm(person);
    let answers = [
        ("Who pays", "1"),
        ("What do you want to buy", "Zanzibar pizza"),
        ("Which shop", "Quokka House"),
        ("How many", "3"),
        ("What does one cost", "54321.09"),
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
