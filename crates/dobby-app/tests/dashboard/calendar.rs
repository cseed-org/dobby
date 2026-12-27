use super::{DM, OFFICER, World};
use dobby_app::Caller;
use dobby_core::{
    access::AccessLevel,
    ports::dashboard::{Meeting, MeetingKind, Moment, Officer, Ref, Revision},
};
use serde_json::{Value, json};

fn caller() -> Caller {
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
async fn ask(world: &World, tool: &str, arguments: Value) -> Result<String, String> {
    let before = world.sent().len();
    match world.test.app.ask_approval(tool, caller(), arguments, vec![]).await {
        Ok(_) => Ok(world.sent()[before..].iter().map(|sent| sent.message.text()).collect()),
        Err(error) => Err(error.user_text().to_owned()),
    }
}

/// On 12 January at 18:00 for the club.
fn meeting(id: &str, title: &str) -> Meeting {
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
        editable: true,
        updated_at: Revision::new("2026-12-01T00:00:00.000Z"),
    }
}

async fn with(meetings: Vec<Meeting>) -> World {
    let world = World::new().await;
    world.test.dashboard.edit(|state| state.meetings = meetings);
    world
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
                    Calendar: internal\nLocation: Room 9\nGuests: Sam, Design\n\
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
        (with("guests", json!(["Kim"])), "isn't sure who"),
        (with("guests", json!(["ada@club.example"])), "isn't sure who"),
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
                    Location now: Hall\nNew location: Room 9\nGuests get an email: yes";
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
    assert!(card.contains("Location: Hall\nGuests get an email: yes"), "{card}");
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
    // The fake counts days in UTC.
    let chosen = json!({"meeting": "Planning", "day": "2027-01-20"});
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
async fn email_says_where_to_change_it() {
    let world = World::new().await;
    assert!(world.command("email", None).await.contains("Settings → Calendar"));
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
