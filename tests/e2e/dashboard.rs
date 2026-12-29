//! Requests to the officer dashboard, and what Dobby does by itself when something changes there.

use dobby_core::ids::UserId;
use dobby_testkit::{
    Simulation,
    dashboard::{Failure, Request, SimulatedDashboard},
    discord::Seen,
    purchase,
};
use serde_json::json;

#[test]
fn a_new_officer_is_welcomed_once_also_after_a_crash() {
    let dashboard = SimulatedDashboard::start();
    let mut club = Simulation::with(env!("CARGO_BIN_EXE_dobby"), &dashboard.settings());
    club.dobby.secret("DASHBOARD_TOKEN_FILE", SimulatedDashboard::TOKEN);
    let (sam, ada) = (club.officer("Sam"), club.officer("Ada"));
    dashboard.set_time(Simulation::START);
    dashboard.officer(sam, "Sam");
    club.start();
    let set_time = |club: &mut Simulation, time: &str| {
        dashboard.set_time(time);
        club.set_time(time);
    };
    set_time(&mut club, "2026-12-26T20:06:00Z");
    assert!(club.discord.written_by_dobby().is_empty(), "Sam was there already");

    // She joins while Dobby is off.
    club.dobby.kill();
    dashboard.officer(ada, "Ada");
    set_time(&mut club, "2026-12-26T21:30:00Z");
    club.start();
    let welcome = club.discord.wait_for_message(club.discord.dm(ada), "Welcome to the officers");
    assert!(welcome.text.contains("Ada") && welcome.pings.is_empty(), "{welcome:?}");

    club.dobby.kill();
    club.start();
    set_time(&mut club, "2026-12-26T23:30:00Z");
    assert_eq!(club.discord.written_by_dobby().len(), 1, "once, and only to her");
    assert_eq!(dashboard.unexpected(), [""; 0]);
    club.end();
}

/// The request to the dashboard went wrong after it was saved there. A day passes with all Dobby's jobs.
fn a_day_later(
    dashboard: &SimulatedDashboard,
    club: &mut Simulation,
    sam: UserId,
    card: &Seen,
) -> Vec<Seen> {
    for time in ["2026-12-26T20:06:00Z", "2026-12-26T23:00:00Z", "2026-12-27T21:00:00Z"] {
        dashboard.set_time(time);
        club.set_time(time);
    }
    assert_eq!(dashboard.purchases().len(), 1, "a purchase is never sent again");
    let writes = dashboard.writes();
    assert_eq!(writes.iter().filter(|it| it.path == "purchase-requests").count(), 1, "{writes:?}");
    assert_eq!(dashboard.unexpected(), [""; 0]);

    let seen = club.discord.seen_by(sam, club.discord.dm(sam));
    let card = seen.iter().find(|message| message.at == card.at).unwrap();
    assert!(card.text.contains(UNSURE) && card.buttons.is_empty(), "{card:?}");
    seen
}

const UNSURE: &str = "Dobby can't tell whether that worked. Check before you ask for it again.";

fn count(seen: &[Seen], words: &str) -> usize {
    seen.iter().filter(|message| message.text.contains(words)).count()
}

#[test]
fn a_purchase_whose_answer_was_lost_is_sent_once_and_the_person_told() {
    let (dashboard, mut club, [sam, _]) = purchase::club(env!("CARGO_BIN_EXE_dobby"));
    let card = purchase::fill_in(&mut club, sam);
    dashboard.fail_when("POST purchase-requests", Failure::Lost);
    let told = "doesn't know whether your request **Zanzibar pizza** arrived";
    club.discord.press(sam, card.at.message, "Approve");
    club.discord.wait_for_message(club.discord.dm(sam), told);
    club.discord.wait_for_message(club.discord.dm(sam), UNSURE);
    // Until Dobby also noted that Sam knows. A crash before that tells it once more.
    club.set_time("2026-12-26T20:00:30Z");

    club.dobby.kill();
    club.start();
    let seen = a_day_later(&dashboard, &mut club, sam, &card);
    assert_eq!((count(&seen, told), count(&seen, UNSURE)), (1, 1), "{seen:?}");
    club.end();
}

#[test]
fn a_purchase_that_a_crash_interrupted_is_sent_once_and_the_person_told() {
    let (dashboard, mut club, [sam, _]) = purchase::club(env!("CARGO_BIN_EXE_dobby"));
    let card = purchase::fill_in(&mut club, sam);
    // It is saved, and Dobby still waits for the answer.
    dashboard.fail_when("POST purchase-requests", Failure::Hangs);
    club.discord.press(sam, card.at.message, "Approve");
    dashboard.wait_for_request("POST purchase-requests");
    let shown = club.discord.seen_by(sam, club.discord.dm(sam));
    let working = shown.iter().find(|message| message.at == card.at).unwrap();
    assert!(working.buttons.is_empty(), "nobody can approve it again: {working:?}");
    club.dobby.kill();
    club.start();

    let seen = a_day_later(&dashboard, &mut club, sam, &card);
    // On the card, and in a message of its own, because an edit notifies nobody.
    assert_eq!((count(&seen, UNSURE), count(&seen, "About request")), (2, 1), "{seen:?}");
    club.end();
}

/// Asks for a poster for the first event. Returns the card in Sam's DMs.
fn design_card(club: &mut Simulation, sam: UserId) -> Seen {
    let (channel, dm) = (club.discord.channel("general"), club.discord.dm(sam));
    let asked = club.discord.command(sam, channel, "request", &json!({"kind": "design"}));
    assert_eq!(club.discord.answer(asked).private_to, Some(sam));
    for (question, answer) in [
        ("What kind of design", "1"),
        ("What is it?", "Narwhal poster"),
        ("What should it show", "Big letters"),
        ("Which sizes", "11x17"),
        ("When do you need it", "Jan 12"),
        ("one of these events", "1"),
        ("How urgent", "2"),
    ] {
        let asked = club.discord.seen_by(sam, dm).pop().unwrap().text;
        assert!(asked.contains(question), "{asked}");
        club.say(sam, dm, answer);
    }
    club.discord.wait_for_message(dm, "Shall I?")
}

#[test]
fn a_request_that_was_edited_in_the_form_goes_out_as_the_new_card_says() {
    let (dashboard, mut club, [sam, _]) = purchase::club(env!("CARGO_BIN_EXE_dobby"));
    dashboard.event("Gala", &json!({"startsAt": "2027-01-20T02:00:00Z"}));
    let old = design_card(&mut club, sam);
    let dm = club.discord.dm(sam);

    let pressed = club.discord.press(sam, old.at.message, "Edit");
    let fields = json!({"title": "Walrus poster", "formats": "11x17", "brief": "Small letters"});
    let sent = club.discord.fill_in(pressed, &fields);
    let closed = club.discord.answer(sent);
    assert!(closed.text.contains("The new card is below."), "{closed:?}");
    assert!(closed.at == old.at && closed.buttons.is_empty(), "{closed:?}");
    club.discord.wait_for_message(dm, "Title: Walrus poster");
    let card = club.discord.wait_for_message(dm, "Shall I?");
    assert_ne!(card.at, old.at);
    assert_eq!(dashboard.designs(), [""; 0], "an edit approves nothing");

    club.discord.press(sam, card.at.message, "Approve");
    club.discord.wait_for_message(dm, "The designers have your request!");
    assert_eq!(dashboard.designs().len(), 1);
    // The dashboard doesn't give the text back, so this is what Dobby sent.
    let requests = dashboard.requests();
    let is_design =
        |request: &&Request| request.method == "POST" && request.path == "design-requests";
    let sent = &requests.iter().find(is_design).unwrap().body;
    assert_eq!((&sent["title"], &sent["brief"]), (&fields["title"], &fields["brief"]));
    assert_eq!(dashboard.unexpected(), [""; 0]);
    club.end();
}

#[test]
fn a_design_request_is_sent_and_its_news_come_once() {
    let (dashboard, mut club, [sam, _]) = purchase::club(env!("CARGO_BIN_EXE_dobby"));
    let gala = dashboard.event("Gala", &json!({"startsAt": "2027-01-20T02:00:00Z"}));
    let dm = club.discord.dm(sam);
    let card = design_card(&mut club, sam);
    assert_eq!(dashboard.designs(), [""; 0], "not before Sam said yes");
    club.discord.press(sam, card.at.message, "Approve");
    club.discord.wait_for_message(dm, "The designers have your request!");
    let [design] = dashboard.designs().try_into().unwrap();
    let saved = dashboard.record(&design).unwrap();
    let expected = json!({"title": "Narwhal poster", "type": "poster", "dueDate": "2027-01-12",
        "urgency": "high", "eventId": gala});
    for (field, value) in expected.as_object().unwrap() {
        assert_eq!(&saved[field], value, "{field}");
    }

    let later = |club: &mut Simulation, time: &str| {
        dashboard.set_time(time);
        club.set_time(time);
    };
    later(&mut club, "2026-12-26T20:06:00Z");
    // It changes while Dobby is off.
    club.dobby.kill();
    dashboard.edit(&design, &json!({"stage": "accepted"}));
    club.start();
    let news = "Your design request **Narwhal poster** was accepted!";
    later(&mut club, "2026-12-26T20:12:00Z");
    assert_eq!(count(&club.discord.seen_by(sam, dm), news), 1);
    // A designer changes it, but it is no further.
    dashboard.edit(&design, &json!({"urgency": "normal"}));
    later(&mut club, "2026-12-26T20:18:00Z");
    assert_eq!(count(&club.discord.seen_by(sam, dm), news), 1);
    dashboard.edit(&design, &json!({"stage": "delivered"}));
    later(&mut club, "2026-12-26T20:24:00Z");
    let done = "Your design request **Narwhal poster** is done!";
    assert_eq!(count(&club.discord.seen_by(sam, dm), done), 1);
    assert_eq!((dashboard.designs().len(), dashboard.unexpected()), (1, vec![]));
    club.end();
}

/// Whoever made the key left. An admin makes another one, gives it to `dobby setup dashboard` and
/// starts Dobby again.
#[test]
fn after_a_new_key_dobby_goes_on_where_the_refused_one_stopped_it() {
    let (dashboard, mut club, [sam, _]) = purchase::club(env!("CARGO_BIN_EXE_dobby"));
    let status = dashboard.wait_for_status(1);
    assert_eq!(status["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(status["startedAt"], Simulation::START);
    let dm = club.discord.dm(sam);
    let card = purchase::fill_in(&mut club, sam);
    club.discord.press(sam, card.at.message, "Approve");
    club.discord.wait_for_message(dm, "is on its way!");
    let [request] = dashboard.purchases().try_into().unwrap();
    let later = |club: &mut Simulation, time: &str| {
        dashboard.set_time(time);
        club.set_time(time);
    };
    later(&mut club, "2026-12-26T20:06:00Z");

    dashboard.revoke_token();
    dashboard.edit(&request, &json!({"status": "approved"}));
    later(&mut club, "2026-12-26T21:00:00Z");
    let channel = club.discord.channel("general");
    let asked = club.discord.command(sam, channel, "events", &json!({}));
    let answer = club.discord.answer(asked).text;
    assert!(answer.contains("no longer accepts Dobby's token"), "{answer}");
    let news = |club: &Simulation| {
        let seen = club.discord.seen_by(sam, dm);
        seen.iter().filter(|it| it.text.contains("was approved")).count()
    };
    assert_eq!(news(&club), 0);

    club.dobby.kill();
    dashboard.set_token("synthetic-second-token");
    club.dobby.secret("DASHBOARD_TOKEN_FILE", "synthetic-second-token");
    club.start();
    later(&mut club, "2026-12-26T21:06:00Z");
    assert_eq!(news(&club), 1, "{:?}", club.discord.seen_by(sam, dm));
    dashboard.wait_for_status(2);
    let asked = club.discord.command(sam, channel, "events", &json!({}));
    let answer = club.discord.answer(asked).text;
    assert!(!answer.contains("no longer accepts"), "{answer}");
    assert_eq!(dashboard.unexpected(), [""; 0]);
    club.end();
}
