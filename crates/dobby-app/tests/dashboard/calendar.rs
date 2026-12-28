use super::{DM, OFFICER, World, all_features};
use dobby_app::{
    App, Caller, Registry, Services,
    agent::{self, PatternRedactor},
};
use dobby_core::{
    access::AccessLevel,
    ids::{ChannelId, UserId},
    output::Message,
    ports::{
        dashboard::{Guests, Meeting, MeetingKind, Moment, Officer, Ref, Revision},
        discord::{Destination, DiscordEvent, MessageRef, PostedMessage},
        model::{ModelMessage, ModelReply, ModelToolCall},
    },
    redaction::FromModel,
};
use dobby_testkit::{TestApp, fakes::FakeDashboard};
use serde_json::{Value, json};
use std::sync::Arc;

pub fn caller() -> Caller {
    Caller {
        user: OFFICER,
        level: AccessLevel::Officer,
        channel: DM,
        thread: None,
        parent: None,
        guild: None,
    }
}

/// Asks for a change. The card is the last message with buttons; an error is its text for people.
pub async fn ask(world: &World, tool: &str, arguments: Value) -> Result<String, String> {
    let before = world.sent().len();
    match world.test.app.ask_approval(tool, caller(), arguments, vec![]).await {
        Ok(_) => Ok(world.sent()[before..].iter().map(|sent| sent.message.text()).collect()),
        Err(error) => Err(Message::error(&error).text()),
    }
}

/// On 12 January at 18:00 for the club. The officer of the tests is its only guest.
pub fn meeting(id: &str, title: &str) -> Meeting {
    Meeting {
        id: id.into(),
        calendar_key: "internal".into(),
        title: title.into(),
        starts_at: Some(Moment::At("2027-01-13T02:00:00Z".parse().unwrap())),
        ends_at: Some(Moment::At("2027-01-13T02:30:00Z".parse().unwrap())),
        all_day: false,
        tentative_from: None,
        tentative_to: None,
        location: "Hall".into(),
        kind: MeetingKind::Meeting,
        done: false,
        source_kind: "manual".into(),
        source_id: None,
        send_invites: true,
        guests: Some(Guests {
            officers: vec![Ref { id: "u1".into(), name: "Sam".into() }],
            ..Guests::default()
        }),
        editable: true,
        updated_at: Revision::new("2026-12-01T00:00:00.000Z"),
    }
}

pub async fn with(meetings: Vec<Meeting>) -> World {
    let world = World::new().await;
    world.test.dashboard.edit(|state| state.meetings = meetings);
    world
}

#[tokio::test]
async fn help_says_that_meetings_are_made_in_chat() {
    let world = World::new().await;
    let help = |level| {
        let entries = world.test.app.registry.help(level);
        let in_chat = entries.filter(|entry| entry.usage == "@Dobby, or a DM");
        in_chat.filter(|entry| entry.description.contains("meeting")).count()
    };
    assert_eq!((help(AccessLevel::Officer), help(AccessLevel::Member)), (1, 0));
}

#[tokio::test]
async fn a_meeting_is_created_as_the_card_says() {
    let world = World::new().await;
    world.test.dashboard.edit(|state| {
        let teams = vec![Ref { id: "t1".into(), name: "Design".into() }];
        state.officers[0].teams = teams;
    });
    let arguments = json!({
        "title": "Planning", "start": "2027-01-12T18:00", "location": "Room 9",
        "description": "Bring https://plan.example", "guests": ["sam", "<@1>", "design"]
    });
    let card = ask(&world, "create_meeting", arguments).await.unwrap();
    let expected = "Title: Planning\nWhen: Tue, Jan 12, 2027, 6:00 PM to 7:00 PM (UTC-08:00)\n\
                    Calendar: internal\nLocation: Room 9\nGuests: Sam, Design (team)\n\
                    Guests get an email: yes\nDescription: Bring https://plan.example";
    assert!(card.contains(expected), "{card}");
    assert!(world.test.dashboard.edit(|state| state.meetings.is_empty()));
    assert!(world.approve().await.contains("Dobby has created the meeting!"));
    let made = world.test.dashboard.edit(|state| state.meetings.clone());
    assert_eq!(made.len(), 1);
    assert_eq!(made[0].starts_at, Some(Moment::At("2027-01-13T02:00:00Z".parse().unwrap())));
    assert!(made[0].send_invites);
}

#[tokio::test]
async fn unclear_or_impossible_meetings_are_refused() {
    let world = World::new().await;
    world.test.dashboard.edit(|state| {
        let twin = |id: &str| Officer {
            discord_id: None,
            name: "Kim".into(),
            id: id.into(),
            ..state.officers[0].clone()
        };
        let twins = [twin("u2"), twin("u3")];
        state.officers.extend(twins);
    });
    let new = |start: &str| json!({"title": "Planning", "start": start});
    let with = |name: &str, value: Value| {
        let mut arguments = new("2027-01-12T18:00");
        arguments[name] = value;
        arguments
    };
    for (arguments, told) in [
        (new("2026-12-25T18:00"), "over already"),
        // The clocks go forward, and back.
        (new("2027-03-14T02:30"), "clocks change"),
        (new("2027-11-07T01:30"), "clocks change"),
        (with("end", json!("2027-01-12T17:00")), "end after it starts"),
        (with("title", json!(" ")), "needs a title"),
        (with("title", json!("é".repeat(201))), "too long"),
        (with("guests", json!(["Kim"])), "Which “Kim” do you mean: Kim or Kim?"),
        (with("guests", json!(["ada@club.example"])), "found no officer or team"),
        (with("start", json!("tomorrow")), "couldn't read that"),
        (with("recurrence", json!("weekly")), "couldn't read that"),
    ] {
        let refusal = ask(&world, "create_meeting", arguments).await.unwrap_err();
        assert!(refusal.contains(told), "{refusal}");
    }
    assert_eq!(world.sent().len(), 0);
}

#[tokio::test]
async fn a_change_shows_old_and_new_and_keeps_the_length() {
    let world = with(vec![meeting("m1", "Planning"), meeting("m2", "Planning two")]).await;
    let arguments = json!({
        "meeting": "planning", "title": "Big planning", "start": "2027-01-13T10:00",
        "location": "Room 9"
    });
    let card = ask(&world, "change_meeting", arguments).await.unwrap();
    let expected = "Meeting: Planning\nWhen: Tue, Jan 12, 2027, 6:00 PM to 6:30 PM (UTC-08:00)\n\
                    New title: Big planning\n\
                    New time: Wed, Jan 13, 2027, 10:00 AM to 10:30 AM (UTC-08:00)\n\
                    Location now: Hall\nNew location: Room 9\nEmails: This emails the one guest.";
    assert!(card.contains(expected), "{card}");
    assert!(world.approve().await.contains("changed the meeting"));
    let changed = world.test.dashboard.edit(|state| state.meetings[0].clone());
    assert_eq!((changed.title.expose(), changed.location.expose()), ("Big planning", "Room 9"));
    assert_eq!(changed.ends_at, Some(Moment::At("2027-01-13T18:30:00Z".parse().unwrap())));
}

#[tokio::test]
async fn a_meeting_that_changed_after_the_card_stays_as_it_is() {
    let world = with(vec![meeting("m1", "Planning")]).await;
    ask(&world, "delete_meeting", json!({"meeting": "Planning"})).await.unwrap();
    world.test.dashboard.edit(|state| {
        state.meetings[0].updated_at = Revision::new("2026-12-26T00:00:00.000Z");
    });
    assert!(world.approve().await.contains("changed that meeting since you asked"));
    assert_eq!(world.test.dashboard.edit(|state| state.meetings.len()), 1);

    let card = ask(&world, "delete_meeting", json!({"meeting": "Planning"})).await.unwrap();
    assert!(card.contains("Location: Hall\nEmails: This emails the one guest."), "{card}");
    assert!(world.approve().await.contains("deleted the meeting"));
    assert_eq!(world.test.dashboard.edit(|state| state.meetings.len()), 0);
}

#[tokio::test]
async fn the_meeting_is_never_guessed() {
    let program = Meeting { editable: false, ..meeting("m3", "Workshop") };
    let other = Meeting {
        starts_at: Some(Moment::At("2027-01-20T02:00:00Z".parse().unwrap())),
        ..meeting("m2", "Planning")
    };
    let world = with(vec![meeting("m1", "Planning"), other, program]).await;
    for (arguments, told) in [
        (json!({"meeting": "Planning"}), "More than one"),
        (json!({"meeting": "Party"}), "no such meeting"),
        (json!({"meeting": ""}), "no such meeting"),
        (json!({"meeting": "Workshop"}), "Change this one on the dashboard"),
    ] {
        let refusal = ask(&world, "delete_meeting", arguments).await.unwrap_err();
        assert!(refusal.contains(told), "{refusal}");
    }
    let same = json!({"meeting": "Workshop", "title": "Workshop"});
    assert!(ask(&world, "change_meeting", same).await.is_err());
    let chosen = json!({"meeting": "Planning", "day": "2027-01-19"});
    assert!(ask(&world, "delete_meeting", chosen).await.unwrap().contains("Jan 19, 2027"));
}

#[tokio::test]
async fn a_change_that_changes_nothing_is_not_asked() {
    let world = with(vec![meeting("m1", "Planning")]).await;
    let same = json!({"meeting": "Planning", "title": "Planning", "location": "Hall"});
    let refusal = ask(&world, "change_meeting", same).await.unwrap_err();
    assert!(refusal.contains("changes nothing"));
}

/// The model gives every field, and `null` for what nobody said.
#[tokio::test]
async fn null_is_the_same_as_not_said() {
    let world = with(vec![meeting("m1", "Planning")]).await;
    let new = json!({
        "title": "Retro", "start": "2027-01-12T18:00", "end": null, "location": null,
        "description": null, "guests": null, "email_guests": null, "calendar": null
    });
    let card = ask(&world, "create_meeting", new).await.unwrap();
    let expected = "Title: Retro\nWhen: Tue, Jan 12, 2027, 6:00 PM to 7:00 PM (UTC-08:00)\n\
                    Calendar: internal";
    assert!(card.contains(expected) && !card.contains("Location"), "{card}");
    let change = json!({
        "meeting": "Planning", "day": null, "title": "Retro", "start": null, "end": null,
        "location": null, "description": null, "email_guests": null
    });
    let card = ask(&world, "change_meeting", change).await.unwrap();
    assert!(card.contains("New title: Retro"), "{card}");
    assert!(!card.contains("New time") && !card.contains("New location"), "{card}");
    let gone = json!({"meeting": "Planning", "day": null});
    assert!(ask(&world, "delete_meeting", gone).await.unwrap().contains("Meeting: Planning"));
}

#[tokio::test]
async fn an_event_with_the_same_title_is_not_meant() {
    let event = |id| Meeting {
        source_kind: "event".into(),
        editable: false,
        ..meeting(id, "Synthetic mixer")
    };
    let world = with(vec![event("event-1"), meeting("m1", "Synthetic mixer")]).await;
    let which = json!({"meeting": "Synthetic mixer"});
    ask(&world, "delete_meeting", which.clone()).await.unwrap();
    assert!(world.approve().await.contains("deleted the meeting"));
    let left = world.test.dashboard.edit(|state| state.meetings.clone());
    assert!(left.len() == 1 && left[0].id == "event-1");
    // Only the event is left.
    let refusal = ask(&world, "delete_meeting", which).await.unwrap_err();
    assert!(refusal.contains("Change this one on the dashboard"), "{refusal}");
}

#[tokio::test]
async fn the_card_says_that_a_description_will_be_removed() {
    let world = with(vec![meeting("m1", "Planning")]).await;
    let change = |text| json!({"meeting": "Planning", "description": text});
    let card = ask(&world, "change_meeting", change(" ")).await.unwrap();
    assert!(card.contains("Description: will be removed"), "{card}");
    let card = ask(&world, "change_meeting", change("Bring ideas")).await.unwrap();
    assert!(card.contains("in place of any there is: Bring ideas"), "{card}");
}

/// Two officers called Sam, one called Maya, and one who left.
pub async fn club() -> World {
    let world = World::new().await;
    world.test.dashboard.edit(|state| {
        let officer = |id: &str, discord, name: &str| Officer {
            name: name.into(),
            teams: vec![Ref { id: "t1".into(), name: "Design".into() }],
            ..FakeDashboard::officer(id, UserId::new(discord))
        };
        state.officers[0].name = "Sam Example".into();
        state.officers.extend([
            officer("u2", 502, "Sam Sample"),
            officer("u3", 503, "Maya Synthetic"),
            Officer { active: false, ..officer("u4", 504, "Maya Gone") },
        ]);
    });
    world
}

fn planning(guests: &[&str]) -> Value {
    json!({"title": "Planning", "start": "2027-01-12T18:00", "guests": guests})
}

#[tokio::test]
async fn a_guest_is_found_by_first_name_and_the_card_says_who_it_is() {
    let world = club().await;
    let card = ask(&world, "create_meeting", planning(&["maya", "SAM  sample", "@Maya"])).await;
    let card = card.unwrap();
    assert!(card.contains("\nGuests: Maya Synthetic, Sam Sample\n"), "{card}");
    // Nobody is invited twice, and the last name alone is no match.
    let refused = ask(&world, "create_meeting", planning(&["Synthetic"])).await.unwrap_err();
    assert!(refused.contains("no officer or team called “Synthetic”"), "{refused}");
}

#[tokio::test]
async fn dobby_asks_with_the_names_when_a_guest_is_not_clear() {
    let world = club().await;
    let guests = planning(&["sam", "maya", "Zed", "<@504>", "design"]);
    let question = ask(&world, "create_meeting", guests).await.unwrap_err();
    assert_eq!(
        question,
        "Which “sam” do you mean: Sam Example or Sam Sample?\n\
         Dobby found no officer or team called “Zed” on the dashboard.\n\
         Someone you mentioned has no active account on the dashboard.\n\
         Say the full name, or @mention them. Nothing is on the calendar yet."
    );
    // A team can have someone's name.
    world.test.dashboard.edit(|state| state.officers[1].teams[0].name = "Maya".into());
    let question = ask(&world, "create_meeting", planning(&["maya"])).await.unwrap_err();
    assert!(question.contains("Maya Synthetic or Maya (team)?"), "{question}");
    world.test.dashboard.edit(|state| {
        let sams = (10..20).map(|id| Officer {
            name: format!("Sam {id}").into(),
            ..FakeDashboard::officer(&format!("u{id}"), UserId::new(id))
        });
        state.officers.extend(sams.collect::<Vec<_>>());
    });
    let question = ask(&world, "create_meeting", planning(&["sam"])).await.unwrap_err();
    assert!(question.contains("Sam 17 or 2 more?"), "{question}");
    assert_eq!(world.sent().len(), 0);
}

/// Asked in a channel: the names go to the DM, and so does the talk about them.
#[tokio::test]
async fn the_answer_to_the_question_leads_to_the_card() {
    let world = club().await;
    let features: Vec<_> = all_features().into_iter().chain(agent::features()).collect();
    let redactor = Arc::new(PatternRedactor::new().unwrap());
    let services = Services { redactor, ..world.test.app.services.clone() };
    let app = Arc::new(App::new(services, Registry::new(&features).unwrap()));
    let hear = async |message: PostedMessage| {
        world.test.discord.edit(|state| state.posted.push(message.clone()));
        app.receive(DiscordEvent::Posted(message)).await.unwrap().await.unwrap();
    };
    let says = |text: &str| ModelReply { text: FromModel::received(text), ..ModelReply::default() };
    let will_invite = |guest: &str| {
        let arguments = json!({
            "title": "Planning", "start": "2027-01-12T18:00", "end": null, "location": null,
            "description": null, "guests": [guest], "email_guests": null, "calendar": null
        });
        let call = ModelToolCall {
            id: "call-1".into(),
            name: "create_meeting".into(),
            arguments: FromModel::received(arguments.to_string()),
        };
        world.test.model.edit(|state| {
            state.replies.push_back(says(r#"{"lane": "change", "tools": ["create_meeting"]}"#));
            state.replies.push_back(ModelReply { tool_calls: vec![call], ..ModelReply::default() });
        });
    };
    will_invite("sam");
    let mention = TestApp::posted(1, "<@999> planning on January 12 at 6pm with sam");
    hear(PostedMessage { mentions_dobby: true, ..mention }).await;
    let sent = world.sent();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0].to, Destination::Person(OFFICER));
    assert!(sent[0].message.text().contains("Sam Example or Sam Sample?"));
    assert_eq!(sent[1].message.text(), "I sent you a DM.");

    // They can answer in the DM, or in the thread where they asked.
    let in_thread = TestApp::posted(10, "<@999> i meant sam sample");
    let at = MessageRef { channel: ChannelId::new(1), ..in_thread.at };
    let in_thread =
        PostedMessage { at, parent: Some(TestApp::CHANNEL), mentions_dobby: true, ..in_thread };
    for answer in [World::dm(10, "i meant sam sample"), in_thread] {
        let before = world.sent().len();
        will_invite("Sam Sample");
        hear(answer).await;
        let request = world.test.model.edit(|state| state.requests.last().cloned().unwrap());
        let saw = request.messages.iter().map(|message| match message {
            ModelMessage::System(text) | ModelMessage::User(text) => text.as_str(),
            _ => "",
        });
        let saw = saw.collect::<Vec<_>>().join("\n");
        assert!(saw.contains("planning on January 12 at 6pm with sam"), "{saw}");
        assert!(saw.contains("Nothing is done yet") && !saw.contains("Sam Example"), "{saw}");
        let sent = world.sent().split_off(before);
        let card = sent.iter().map(|sent| sent.message.text()).collect::<String>();
        assert!(card.contains("Guests: Sam Sample"), "{card}");
    }
}
