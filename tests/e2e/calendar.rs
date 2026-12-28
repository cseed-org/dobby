//! Meetings and events of the officer dashboard in the real program.

use dobby_app::features::countdown::LATE_EVENT_CHANNEL;
use dobby_core::ids::{ChannelId, UserId};
use dobby_store::Store;
use dobby_testkit::{Simulation, dashboard::Failure, purchase};
use jiff::Timestamp;
use serde_json::{Value, json};

/// Sam asks in the channel for something that the model turns into this call, and says yes to the
/// card in the DM. Returns what the card said, once `end` is there in its place.
fn ask_and_approve(
    club: &mut Simulation,
    (sam, channel): (UserId, ChannelId),
    (tool, arguments): (&str, &Value),
    meanwhile: impl FnOnce(),
    end: &str,
) -> String {
    let dm = club.discord.dm(sam);
    let before = club.discord.seen_by(sam, dm).len();
    club.will_call(tool, arguments);
    club.ask(sam, channel, "please do something about the meeting");
    let card = club.discord.wait_for_message(dm, "Shall I?");
    let shown = club.discord.seen_by(sam, dm).split_off(before);
    let shown = shown.iter().map(|message| message.text.as_str()).collect();
    meanwhile();
    club.discord.press(sam, card.at.message, "Approve");
    assert_eq!(club.discord.wait_for_message(dm, end).at, card.at);
    shown
}

#[test]
fn a_meeting_is_made_changed_and_deleted_as_its_card_says() {
    let (dashboard, mut club, [sam, _]) = purchase::club(env!("CARGO_BIN_EXE_dobby"));
    let place = (sam, club.discord.channel("general"));
    let new = json!({"title": "Narwhal night", "start": "2027-01-12T18:00", "end": null,
        "location": "Room 101", "description": null, "guests": null, "email_guests": null,
        "calendar": null});
    let nothing_yet = || assert_eq!(dashboard.meetings(), [""; 0], "not before Sam said yes");
    let made = "Dobby has created the meeting!";
    let card = ask_and_approve(&mut club, place, ("create_meeting", &new), nothing_yet, made);
    assert!(card.contains("Narwhal night") && card.contains("Room 101"), "{card}");
    let [meeting] = dashboard.meetings().try_into().unwrap();
    let start = || {
        let start = dashboard.record(&meeting).unwrap()["startsAt"].take();
        start.as_str().unwrap().parse::<Timestamp>().unwrap().to_string()
    };
    assert_eq!(start(), "2027-01-13T02:00:00Z", "18:00 for the club");

    // `/events` shows it next to an event of that day.
    dashboard.event(
        "Quokka mixer",
        &json!({"startsAt": "2027-01-13T04:00:00Z", "endsAt": "2027-01-13T05:00:00Z"}),
    );
    let asked = club.discord.command(sam, place.1, "events", &json!({"when": "Jan 12"}));
    let answer = club.discord.answer(asked);
    assert_eq!(answer.private_to, Some(sam));
    let [narwhal, quokka] =
        ["6:00 PM to 7:00 PM · **Narwhal night**", "8:00 PM to 9:00 PM · **Quokka mixer**"]
            .map(|line| answer.text.find(line).unwrap_or_else(|| panic!("{}", answer.text)));
    assert!(narwhal < quokka);

    let change = json!({"meeting": "narwhal night", "day": null, "title": null,
        "start": "2027-01-12T19:00", "end": null, "location": null, "description": null,
        "add_guests": ["robin"], "remove_guests": null, "email_guests": true});
    let changed = "Dobby has changed the meeting!";
    let card = ask_and_approve(&mut club, place, ("change_meeting", &change), || {}, changed);
    assert!(card.contains("New guests: Robin\nEmails: This emails the one guest."), "{card}");
    assert_eq!(start(), "2027-01-13T03:00:00Z");
    let saved = dashboard.record(&meeting).unwrap();
    assert_eq!(saved["invitees"][0]["kind"], "user");
    assert_eq!(saved["sendInvites"], true);

    // Someone moves it on the dashboard while the card waits. Their change stays.
    let mut again = change.clone();
    again["start"] = "2027-01-12T20:00".into();
    (again["add_guests"], again["email_guests"]) = (Value::Null, Value::Null);
    let theirs = json!({"location": "Room 202"});
    let someone = || dashboard.edit(&meeting, &theirs);
    let left = "Someone changed that meeting since you asked";
    ask_and_approve(&mut club, place, ("change_meeting", &again), someone, left);
    let saved = dashboard.record(&meeting).unwrap();
    assert_eq!(saved["location"], "Room 202");
    assert_eq!(start(), "2027-01-13T03:00:00Z");

    // The answer to the last one is lost: Dobby says that it can't tell, and doesn't repeat it.
    dashboard.fail_when("DELETE meetings", Failure::Lost);
    let delete = json!({"meeting": "Narwhal night", "day": null});
    let unsure = "Dobby can't tell whether that worked.";
    let card = ask_and_approve(&mut club, place, ("delete_meeting", &delete), || {}, unsure);
    assert!(card.contains("Narwhal night"), "{card}");
    assert_eq!(dashboard.meetings(), [""; 0]);
    let writes: Vec<_> = dashboard.writes().iter().map(|write| write.method.clone()).collect();
    assert_eq!(writes, ["POST", "PATCH", "PATCH", "DELETE"]);
    assert_eq!(dashboard.unexpected(), [""; 0]);
    club.end();
}

#[test]
fn an_event_is_shown_and_what_is_late_is_said_once_and_only_to_officers() {
    let (dashboard, mut club, [sam, _]) = purchase::club(env!("CARGO_BIN_EXE_dobby"));
    let general = club.discord.channel("general");
    let officers = club.officers_channel("officers");
    let late = json!({"startsAt": "2027-01-20T02:00:00Z",
        "design": {"indicator": "requested", "open": 1, "dueDate": "2026-12-24"}});
    dashboard.event("Narwhal gala", &late);
    let mut draft = late.clone();
    draft["status"] = "draft".into();
    dashboard.event("Quokka brunch", &draft);

    let asked = club.discord.command(sam, general, "event", &json!({"name": "narwhal"}));
    let answer = club.discord.answer(asked);
    assert_eq!(answer.private_to, Some(sam));
    assert!(answer.text.contains("**Late:** the design was due Dec 24"), "{}", answer.text);

    let choose = |club: &mut Simulation, channel: ChannelId| {
        club.dobby.kill();
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let store = Store::open(&club.dobby.database()).unwrap();
            let now = Simulation::START.parse().unwrap();
            store.settings().set(&LATE_EVENT_CHANNEL, &channel, None, now).await.unwrap();
        });
        club.start();
    };
    let later = |club: &mut Simulation, time: &str| {
        dashboard.set_time(time);
        club.set_time(time);
    };
    let said = |club: &Simulation, channel: ChannelId| {
        let all = club.discord.written_by_dobby();
        let here = all.into_iter().filter(|said| said.at.channel == channel);
        here.map(|said| said.text).filter(|text| text.contains("is late")).collect::<Vec<_>>()
    };
    // Members read this one, so Dobby keeps it to itself.
    choose(&mut club, general);
    later(&mut club, "2026-12-26T21:00:00Z");
    assert_eq!(said(&club, general), [""; 0]);

    choose(&mut club, officers);
    later(&mut club, "2026-12-26T22:00:00Z");
    club.dobby.kill();
    club.start();
    later(&mut club, "2026-12-27T21:00:00Z");
    let [news] = said(&club, officers).try_into().unwrap();
    assert!(news.contains("**Narwhal gala**: the design was due Dec 24"), "{news}");
    assert!(!news.contains("Quokka"), "a draft is not named: {news}");
    assert_eq!(said(&club, general), [""; 0]);
    assert_eq!(dashboard.unexpected(), [""; 0]);
    club.end();
}
