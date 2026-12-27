//! Luma: who comes, and invitations that go to exactly the people on the card.
#![allow(clippy::unwrap_used, clippy::panic)]

use dobby_app::{
    connectors::{self, actions::luma},
    tool::ToolOutput,
};
use dobby_core::{
    ErrorKind, Result,
    access::AccessLevel,
    action::ActionState,
    ports::connectors::{ConnectionStatus, Service},
};
use dobby_store::Approval;
use dobby_testkit::TestApp;
use serde_json::{Value, json};

async fn world(answers: impl IntoIterator<Item = Value>) -> TestApp {
    let test = TestApp::new(&connectors::features()).await;
    test.connectors.edit(|state| {
        state.statuses.insert(Service::Luma, ConnectionStatus::Connected);
        state.answers.extend(answers);
    });
    test
}

fn events(names: &[&str]) -> Value {
    let events = names.iter().enumerate().map(|(number, name)| {
        json!({"id": format!("evt-{number}"), "name": name, "start_at": "2027-01-10T02:00:00Z"})
    });
    json!({"entries": events.collect::<Vec<_>>(), "has_more": false})
}

fn guest(name: Option<&str>, status: &str) -> Value {
    json!({"user_name": name, "user_email": "ada@example.org", "approval_status": status})
}

async fn guests(test: &TestApp, event: &str) -> Result<ToolOutput> {
    let officer = TestApp::caller(AccessLevel::Officer);
    test.app.read_with_tool("list_luma_guests", officer, json!({"event": event})).await
}

fn calls(test: &TestApp) -> Vec<(&'static str, Value)> {
    test.connectors
        .edit(|state| state.calls.iter().map(|c| (c.action, c.arguments.clone())).collect())
}

#[tokio::test]
async fn guests_of_every_page_are_listed_by_answer_without_their_addresses() {
    let first = json!({
        "entries": [guest(Some("Ada"), "approved"), guest(None, "waitlist")],
        "has_more": true, "next_cursor": "two",
    });
    let second = json!({"entries": [guest(Some("Grace"), "approved"), guest(Some("Lin"), "session")], "has_more": false});
    let test = world([events(&["Winter Picnic", "Demo Night"]), first, second]).await;
    let output = guests(&test, "picnic").await.unwrap();
    assert!(output.for_model.is_none());
    let text = output.message.text();
    for shown in [
        "Winter Picnic",
        "Going (2): Ada, Grace",
        "On the waitlist (1): (no name)",
        "Other (1): Lin",
    ] {
        assert!(text.contains(shown), "{text}");
    }
    assert!(!text.contains("example.org") && !text.contains("Not going"), "{text}");
    let calls = calls(&test);
    assert_eq!(calls[0].1["after"], "2026-11-26T12:00:00Z");
    assert_eq!(calls[2].1["pagination_cursor"], "two");
    assert_eq!(calls[2].1["event_id"], "evt-0");
}

#[tokio::test]
async fn several_events_are_a_question_unless_the_title_is_whole() {
    let empty = || json!({"entries": [], "has_more": false});
    let names = ["Picnic", "Picnic for mentors"];
    let test = world([events(&names), events(&names), empty(), events(&[])]).await;
    let text = guests(&test, "pic").await.unwrap().message.text();
    assert!(text.contains("Which one?") && text.contains("Picnic for mentors"), "{text}");
    let text = guests(&test, "PICNIC").await.unwrap().message.text();
    assert!(text.contains("Nobody has registered"), "{text}");
    assert_eq!(guests(&test, "picnic").await.unwrap_err().kind(), ErrorKind::NotFound);
    assert_eq!(guests(&test, " ").await.unwrap_err().kind(), ErrorKind::InvalidInput);
}

#[tokio::test]
async fn a_list_that_never_ends_is_not_shown_as_if_it_were_whole() {
    let page = json!({"entries": [], "has_more": true, "next_cursor": "again"});
    let test = world(vec![page; 25]).await;
    let error = guests(&test, "picnic").await.unwrap_err();
    assert!(error.user_text().contains("too long"));
    assert_eq!(calls(&test).len(), 20);
}

#[tokio::test]
async fn an_invitation_goes_to_the_people_on_the_card_once_confirmed() {
    let officer = TestApp::caller(AccessLevel::Officer);
    let arguments = json!({
        "event": "picnic", "note": "Bring cake",
        "emails": ["ada@example.org", "ADA@example.org", "grace@example.org"],
    });
    let skipped = json!({"skipped": [{"email": "grace@example.org"}]});
    for (answer, expected) in [(Some(skipped), ActionState::Done), (None, ActionState::Unknown)] {
        let test = world([events(&["Picnic"])].into_iter().chain(answer)).await;
        let proposed = test.app.propose("invite_on_luma", officer, arguments.clone()).await;
        let proposed = proposed.unwrap();
        let card = proposed.card.text();
        for shown in ["Picnic", "To 2:", "ada@example.org\ngrace@example.org", "Bring cake"] {
            assert!(card.contains(shown), "{card}");
        }
        assert_eq!(calls(&test).len(), 1);
        let (action, now) = (proposed.action, test.app.now());
        let actions = test.app.services.store.actions();
        let approval = actions
            .approve(action.id, action.nonce, TestApp::OFFICER, AccessLevel::Officer, now)
            .await;
        let Approval::Claimed(claimed) = approval.unwrap() else { panic!() };
        let (state, output) = test.app.execute(claimed).await;
        assert_eq!(state, expected);
        let sent = json!({
            "event_id": "evt-0", "message": "Bring cake",
            "guests": [{"email": "ada@example.org"}, {"email": "grace@example.org"}],
        });
        assert_eq!(calls(&test)[1..], [(luma::INVITE, sent)]);
        if expected == ActionState::Done {
            let text = output.unwrap().message.text();
            assert!(text.contains("leaves these out") && text.contains("grace@"), "{text}");
        }
    }
}

#[tokio::test]
async fn an_invitation_that_cannot_be_right_is_refused() {
    let officer = TestApp::caller(AccessLevel::Officer);
    let ada = json!(["ada@example.org"]);
    let many: Vec<String> = (0..51).map(|number| format!("a{number}@example.org")).collect();
    for (names, arguments, kind) in [
        (vec!["Picnic"], json!({"event": "Picnic", "emails": []}), ErrorKind::InvalidInput),
        (vec!["Picnic"], json!({"event": "Picnic", "emails": many}), ErrorKind::InvalidInput),
        (vec!["Picnic"], json!({"event": "Picnic", "emails": ["ada"]}), ErrorKind::InvalidInput),
        (
            vec!["Picnic"],
            json!({"event": "Picnic", "emails": ada, "note": "a".repeat(201)}),
            ErrorKind::InvalidInput,
        ),
        (
            vec!["Picnic", "picnic"],
            json!({"event": "Picnic", "emails": ada}),
            ErrorKind::InvalidInput,
        ),
        (vec!["Picnic 2"], json!({"event": "Picnic", "emails": ada}), ErrorKind::NotFound),
    ] {
        let test = world([events(&names)]).await;
        let error = test.app.propose("invite_on_luma", officer, arguments).await.unwrap_err();
        assert_eq!(error.kind(), kind);
    }
    let test = world([]).await;
    let member = TestApp::caller(AccessLevel::Member);
    let arguments = json!({"event": "Picnic", "emails": ada});
    let refused = test.app.propose("invite_on_luma", member, arguments).await.unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::NotAllowed);
}

#[tokio::test]
async fn an_invitation_without_a_note_has_none() {
    let test = world([events(&["Picnic"]), json!({})]).await;
    let arguments = json!({"event": "picnic", "emails": ["ada@example.org"], "note": null});
    let officer = TestApp::caller(AccessLevel::Officer);
    let proposed = test.app.propose("invite_on_luma", officer, arguments).await.unwrap();
    assert!(!proposed.card.text().contains("note"), "{}", proposed.card.text());
    let (action, actions) = (proposed.action, test.app.services.store.actions());
    let approval = actions
        .approve(action.id, action.nonce, TestApp::OFFICER, AccessLevel::Officer, test.app.now())
        .await;
    let Approval::Claimed(claimed) = approval.unwrap() else { panic!() };
    assert_eq!(test.app.execute(claimed).await.0, ActionState::Done);
    let sent = json!({"event_id": "evt-0", "guests": [{"email": "ada@example.org"}]});
    assert_eq!(calls(&test)[1], (luma::INVITE, sent));
}

fn registered(id: &str, name: &str, email: &str, status: &str) -> Value {
    json!({"id": id, "user_name": name, "user_email": email, "approval_status": status})
}

fn list(guests: &[Value]) -> Value {
    json!({"entries": guests, "has_more": false})
}

async fn decide(
    test: &TestApp,
    guest: &str,
    decision: &str,
) -> Result<dobby_app::actions::Proposed> {
    let arguments = json!({"event": "picnic", "guest": guest, "decision": decision});
    test.app.propose("decide_luma_guest", TestApp::caller(AccessLevel::Officer), arguments).await
}

async fn confirm(test: &TestApp, proposed: dobby_app::actions::Proposed) -> ActionState {
    let (action, actions) = (proposed.action, test.app.services.store.actions());
    let approval = actions
        .approve(action.id, action.nonce, TestApp::OFFICER, AccessLevel::Officer, test.app.now())
        .await;
    let Approval::Claimed(claimed) = approval.unwrap() else { panic!() };
    test.app.execute(claimed).await.0
}

#[tokio::test]
async fn a_guest_is_approved_or_declined_as_the_card_says() {
    let ada = || registered("gst-1", "Ada", "ada@example.org", "pending_approval");
    let grace = registered("gst-2", "Grace", "grace@example.org", "approved");
    for (named, decision, status) in
        [("ada", "approve", "approved"), ("Ada@example.org", "decline", "declined")]
    {
        let answers = [events(&["Picnic"]), list(&[grace.clone(), ada()]), ada(), json!({})];
        let test = world(answers).await;
        let proposed = decide(&test, named, decision).await.unwrap();
        let card = proposed.card.text();
        assert!(card.contains("Ada") && card.contains("Picnic"), "{card}");
        assert!(card.contains("Waiting for approval") && !card.contains("Grace"), "{card}");
        // Guests type their name themselves: the address tells who it is.
        assert!(card.contains("ada@example.org"), "{card}");
        assert_eq!(card.contains("Luma charges them now"), decision == "approve", "{card}");
        assert_eq!(card.contains("no refund"), decision == "decline", "{card}");
        assert!(calls(&test).iter().all(|(action, _)| *action != luma::DECIDE));
        assert_eq!(confirm(&test, proposed).await, ActionState::Done);
        let sent = json!({"event_id": "evt-0", "guest_id": "gst-1", "status": status});
        assert_eq!(calls(&test).last().unwrap(), &(luma::DECIDE, sent));
    }
}

#[tokio::test]
async fn a_guest_who_is_not_certain_is_a_question() {
    let guests = [
        registered("gst-1", "Ada", "ada@example.org", "pending_approval"),
        registered("gst-2", "ADA", "ada2@example.org", "waitlist"),
        registered("gst-3", "Grace", "grace@example.org", "approved"),
    ];
    for (guest, decision, kind) in [
        ("Ada", "approve", ErrorKind::InvalidInput),
        ("Lin", "approve", ErrorKind::NotFound),
        ("Gra", "decline", ErrorKind::NotFound),
        ("Grace", "approve", ErrorKind::InvalidInput),
        ("Grace", "waitlist", ErrorKind::InvalidInput),
        (" ", "approve", ErrorKind::InvalidInput),
    ] {
        let test = world([events(&["Picnic"]), list(&guests)]).await;
        assert_eq!(decide(&test, guest, decision).await.err().unwrap().kind(), kind, "{guest}");
    }
    let member = TestApp::caller(AccessLevel::Member);
    let arguments = json!({"event": "picnic", "guest": "Grace", "decision": "decline"});
    let test = world([]).await;
    let refused = test.app.propose("decide_luma_guest", member, arguments).await;
    assert_eq!(refused.err().unwrap().kind(), ErrorKind::NotAllowed);
}

#[tokio::test]
async fn a_guest_who_answered_in_the_meantime_is_left_alone() {
    let ada = |status| registered("gst-1", "Ada", "ada@example.org", status);
    for (later, state, writes) in [
        (vec![ada("declined")], ActionState::Failed, 0),
        (vec![json!({"odd": 1})], ActionState::Failed, 0),
        (vec![], ActionState::Failed, 0),
        // The answer to the change itself is lost: nobody knows.
        (vec![ada("pending_approval")], ActionState::Unknown, 1),
    ] {
        let test = world([events(&["Picnic"]), list(&[ada("pending_approval")])]).await;
        let proposed = decide(&test, "Ada", "approve").await.unwrap();
        test.connectors.edit(|state| state.answers.extend(later));
        assert_eq!(confirm(&test, proposed).await, state);
        let asked = calls(&test).iter().filter(|(action, _)| *action == luma::DECIDE).count();
        assert_eq!(asked, writes);
    }
}

#[tokio::test]
async fn the_card_says_when_the_guest_never_said_yes() {
    for (status, decision, told) in [
        ("invited", "approve", Some("never answered")),
        ("declined", "approve", Some("not going")),
        ("waitlist", "approve", None),
        ("invited", "decline", None),
    ] {
        let ada = registered("gst-1", "Ada", "ada@example.org", status);
        let test = world([events(&["Picnic"]), list(&[ada])]).await;
        let card = decide(&test, "Ada", decision).await.unwrap().card.text();
        assert_eq!(card.contains("Careful"), told.is_some(), "{card}");
        assert!(card.contains(told.unwrap_or_default()), "{card}");
    }
}
