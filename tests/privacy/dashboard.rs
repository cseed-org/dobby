//! Money and requests on the officer dashboard stay between the dashboard and the person who asked.

use dobby_testkit::purchase;
use serde_json::{Value, json};

/// Some words of the request, its amounts as typed, as shown and in cents, and the comment of whoever
/// decided. A time in the log has two digits before its point and six after it, so none of the
/// amounts can be part of one.
const PRIVATE: [&str; 11] = [
    "Zanzibar",
    "Quokka House",
    "54321.09",
    "54,321.09",
    "5432109",
    "162967.83",
    "162,967.83",
    "16296783",
    "Ocelot",
    "narwhal",
    "wombats",
];

#[test]
fn a_purchase_never_reaches_the_model_a_channel_or_the_log() {
    let (dashboard, mut club, [sam, robin]) = purchase::club(env!("CARGO_BIN_EXE_dobby"));
    let (channel, dm) = (club.discord.channel("general"), club.discord.dm(sam));
    let card = purchase::fill_in(&mut club, sam);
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
    assert_eq!(dashboard.purchases().len(), 1, "nothing later sent it again");
    let robins = club.discord.seen_by(robin, club.discord.dm(robin));
    assert!(robins.is_empty(), "it is none of Robin's business: {robins:?}");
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
