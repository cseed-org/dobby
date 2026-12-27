//! `/events`, and the same asked in chat.

use super::{DM, OFFICER, World, calendar::meeting};
use dobby_app::Caller;
use dobby_core::{
    ErrorKind, Result,
    access::AccessLevel,
    ids::{GuildId, UserId},
    output::Message,
    ports::dashboard::{Meeting, MeetingKind, Moment},
};
use dobby_testkit::TestApp;
use serde_json::{Value, json};

fn at(id: &str, title: &str, start: &str, end: &str) -> Meeting {
    let moment = |text: &str| Some(Moment::parse(text).unwrap());
    let all_day = start.len() == 10;
    Meeting { starts_at: moment(start), ends_at: moment(end), all_day, ..meeting(id, title) }
}

fn from(source: &str, meeting: Meeting) -> Meeting {
    Meeting { source_kind: source.into(), editable: false, ..meeting }
}

/// Today is Saturday, 26 December.
async fn world() -> World {
    let world = World::new().await;
    let maybe = Meeting {
        starts_at: None,
        ends_at: None,
        tentative_from: Some("2026-12-30".parse().unwrap()),
        tentative_to: Some("2026-12-31".parse().unwrap()),
        location: "".into(),
        ..meeting("event-2", "[Draft] Spring gala")
    };
    let deadline = Meeting {
        kind: MeetingKind::Deadline,
        location: " ".into(),
        ..at("m3", "Send the budget", "2026-12-30", "2026-12-31")
    };
    let officers = |id, day: &str| {
        let [start, end] = ["02:00", "03:00"].map(|time| format!("{day}T{time}:00Z"));
        at(id, "Officer meeting", &start, &end)
    };
    world.test.dashboard.edit(|state| {
        state.meetings = vec![
            officers("m9", "2027-01-13"),
            at("m2", "Late [talk](x)", "2026-12-31T07:00:00Z", "2026-12-31T09:00:00Z"),
            officers("m1", "2026-12-30"),
            from("event", at("event-1", "Mixer", "2026-12-29T01:00:00Z", "2026-12-29T03:00:00Z")),
            from("event", maybe),
            from("program", at("p", "Workshop", "2026-12-30T01:00:00Z", "2026-12-30T01:30:00Z")),
            deadline,
            at("m4", "Retreat", "2027-01-01", "2027-01-04"),
        ];
    });
    world
}

async fn find(world: &World, arguments: Value) -> Result<Message> {
    let caller = Caller {
        user: OFFICER,
        level: AccessLevel::Officer,
        channel: DM,
        thread: None,
        parent: None,
        guild: None,
    };
    let answer = world.test.app.read_with_tool("list_meetings", caller, arguments).await?;
    assert!(answer.for_model.is_none());
    Ok(answer.message)
}

#[tokio::test]
async fn meetings_events_and_programs_are_listed_together_by_day() {
    let world = world().await;
    let expected = "**On the calendar: Sat, Dec 26 to Fri, Jan 1, 2027**\n\
        **Mon, Dec 28**\n\
        - 5:00 PM to 7:00 PM · **Mixer** · Hall · event\n\
        **Tue, Dec 29**\n\
        - 5:00 PM to 5:30 PM · **Workshop** · Hall · program\n\
        - 6:00 PM to 7:00 PM · **Officer meeting** · Hall\n\
        **Wed, Dec 30**\n\
        - maybe Wed, Dec 30 to Thu, Dec 31 · **Spring gala** (draft) · event\n\
        - all day · **Send the budget** · deadline\n\
        - 11:00 PM to Thu, Dec 31, 1:00 AM · **Late \\[talk\\] (x)** · Hall\n\
        **Fri, Jan 1, 2027**\n\
        - all day Fri, Jan 1 to Sun, Jan 3 · **Retreat** · Hall";
    assert_eq!(world.command("events", None).await, expected);
    // The model gives every field, and `null` for what nobody said.
    let nothing_said = json!({"from": null, "to": null, "title": null, "except": null});
    assert_eq!(find(&world, nothing_said).await.unwrap().text(), expected);

    let day = world.command("events", Some(("when", "tuesday"))).await;
    assert!(day.starts_with("**On the calendar: Tue, Dec 29**\n"), "{day}");
    assert!(day.contains("Workshop") && !day.contains("Mixer") && !day.contains("gala"), "{day}");
    let day = json!({"from": "2026-12-28", "to": null, "title": null, "except": null});
    assert_eq!(find(&world, day).await.unwrap().text().lines().count(), 3);
}

#[tokio::test]
async fn what_is_left_out_is_said() {
    let world = world().await;
    let except = json!({"from": "2026-12-29", "to": "2026-12-30", "title": null,
        "except": ["the  Officer Meeting", "officer meeting", "party", " "]});
    let answer = find(&world, except).await.unwrap().text();
    assert!(!answer.contains("**Officer meeting**") && answer.contains("**Workshop**"), "{answer}");
    let left_out = "\nLeft out for “the Officer Meeting”: 1.\nLeft out for “party”: nothing.";
    assert!(answer.ends_with(left_out), "{answer}");

    let answer = world.command("events", Some(("except", "mixer, officer"))).await;
    assert!(!answer.contains("**Mixer**") && answer.contains("Left out for “officer”: 1."));

    // Without a day, a title is looked for in the next months.
    let title = json!({"from": null, "to": null, "title": "officer", "except": null});
    let answer = find(&world, title).await.unwrap().text();
    assert!(answer.contains("Dec 29") && answer.contains("Jan 12, 2027"), "{answer}");
    let title = json!({"from": "2026-12-29", "to": null, "title": "party", "except": null});
    let answer = find(&world, title).await.unwrap().text();
    assert_eq!(answer, "Nothing with “party” is on the calendar, Tue, Dec 29.");
}

#[tokio::test]
async fn a_long_calendar_says_how_much_is_missing() {
    let world = world().await;
    world.test.dashboard.edit(|state| {
        let many = (0..45).map(|id| meeting(&format!("m{id}"), "Planning"));
        state.meetings = many.collect();
    });
    let answer = world.command("events", Some(("when", "Jan 12"))).await;
    assert_eq!(answer.matches("**Planning**").count(), 40);
    assert!(answer.ends_with("\n…and 5 more. Ask for fewer days."), "{answer}");
}

#[tokio::test]
async fn unclear_days_are_refused() {
    let world = world().await;
    for (arguments, told) in [
        (json!({"from": "2027-01-02", "to": "2027-01-01"}), "before the first one"),
        (json!({"from": "2027-01-01", "to": "2028-01-02"}), "more than a year"),
        (json!({"from": "next week"}), "couldn't read that"),
        (json!({"when": "today"}), "couldn't read that"),
    ] {
        let error = find(&world, arguments).await.unwrap_err();
        assert!(error.user_text().contains(told), "{}", error.user_text());
    }
    let a_year = json!({"from": "2027-01-01", "to": "2028-01-01"});
    assert!(find(&world, a_year).await.is_ok());
    let refused = world.command("events", Some(("when", "3/4"))).await;
    assert!(refused.contains("couldn't read that date"), "{refused}");
}

#[tokio::test]
async fn only_officers_with_an_account_see_the_calendar() {
    let world = world().await;
    let caller = Caller {
        user: UserId::new(77),
        level: AccessLevel::Member,
        channel: TestApp::CHANNEL,
        thread: None,
        parent: None,
        guild: Some(GuildId::new(9)),
    };
    let everything = json!({"from": null, "to": null, "title": null, "except": null});
    let refused =
        |caller| world.test.app.read_with_tool("list_meetings", caller, everything.clone());
    assert_eq!(refused(caller).await.unwrap_err().kind(), ErrorKind::NotAllowed);
    // An officer on Discord whom the dashboard doesn't know.
    world.test.dashboard.edit(|state| state.officers.clear());
    let officer = Caller { level: AccessLevel::Officer, ..caller };
    assert_eq!(refused(officer).await.unwrap_err().kind(), ErrorKind::NotAllowed);
}
