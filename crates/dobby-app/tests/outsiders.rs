//! Sharing with someone who isn't an active officer, and the trash, need a second officer.
#![allow(clippy::unwrap_used, clippy::panic)]

use dobby_app::{
    actions::Proposed,
    connectors::{self, actions::drive},
};
use dobby_core::{
    ErrorKind,
    access::AccessLevel,
    action::{ActionState, ApprovalRule, NewAction, Parameters},
    ids::UserId,
    output::Message,
    ports::connectors::{ConnectionStatus, Service},
};
use dobby_store::Approval;
use dobby_testkit::{TestApp, fakes::FakeDashboard};
use serde_json::{Value, json};

const SECOND: UserId = UserId::new(3);
const ONE: ApprovalRule = ApprovalRule::Requester;
const TWO: ApprovalRule = ApprovalRule::RequesterAndSecond(AccessLevel::Officer);
const FOLDER: &str = "application/vnd.google-apps.folder";
/// An active officer, one who left, and nobody the dashboard knows.
const ADA: &str = "ada@example.org";
const LEFT: &str = "left@example.org";
const GUEST: &str = "guest@example.com";
const CLUB: &str = "club@example.org";

async fn world(answers: impl IntoIterator<Item = Value>) -> TestApp {
    let test = TestApp::new(&connectors::features()).await;
    test.dashboard.edit(|state| {
        let mut left = FakeDashboard::officer("u2", UserId::new(5));
        left.active = false;
        let ada = FakeDashboard::officer("u1", UserId::new(4));
        // The dashboard answers only for an active officer.
        state.officers = vec![ada, left, FakeDashboard::officer("u3", TestApp::OFFICER)];
        state.addresses =
            [(ADA, "u1"), (LEFT, "u2")].map(|(it, id)| (it.to_owned(), id.to_owned())).into();
        state.addresses.extend((0..99).map(|n| (format!("ada{n}@example.org"), "u1".to_owned())));
    });
    test.connectors.edit(|state| {
        state.statuses.insert(Service::GoogleDrive, ConnectionStatus::Connected);
        state.answers.extend(answers);
    });
    test
}

fn item(id: &str, name: &str, kind: &str) -> Value {
    json!({"id": id, "name": name, "mimeType": kind, "ownedByMe": true, "parents": ["d1"]})
}

fn plan() -> Value {
    item("f1", "Plan", "application/pdf")
}

fn events() -> Value {
    item("d2", "Events", FOLDER)
}

fn found(item: Value) -> Value {
    json!({"files": [item]})
}

/// Who can open a folder: the club, and these.
fn opened_by(others: &[Value]) -> Value {
    let club = json!({"type": "user", "role": "owner", "emailAddress": CLUB});
    let people = [&[club], others].concat();
    json!({"permissions": people})
}

fn person(email: &str) -> Value {
    json!({"type": "user", "role": "writer", "emailAddress": email})
}

async fn propose(test: &TestApp, tool: &str, arguments: Value) -> (Proposed, ApprovalRule) {
    let caller = TestApp::caller(AccessLevel::Officer);
    let proposed = test.app.propose(tool, caller, arguments).await.unwrap();
    let action = test.app.services.store.actions().get(proposed.action.id).await.unwrap();
    (proposed, action.unwrap().approval)
}

async fn share(test: &TestApp, email: &str, role: &str) -> (Proposed, ApprovalRule) {
    let arguments = json!({"title": "Plan", "email": email, "role": role});
    propose(test, "share_document", arguments).await
}

async fn move_it(test: &TestApp) -> (Proposed, ApprovalRule) {
    propose(test, "move_file", json!({"title": "Plan", "folder": "Events"})).await
}

/// Approves it as these people, one after the other. `None` while someone else has to.
async fn approve(test: &TestApp, proposed: &Proposed, by: &[UserId]) -> Option<ActionState> {
    let (action, now) = (&proposed.action, test.app.now());
    let mut state = None;
    for person in by {
        let actions = test.app.services.store.actions();
        let nonce = action.nonce.clone();
        let approval = actions.approve(action.id, nonce, *person, AccessLevel::Officer, now).await;
        if let Approval::Claimed(claimed) = approval.unwrap() {
            state = Some(test.app.execute(claimed).await.0);
        }
    }
    state
}

fn count(test: &TestApp, action: &str) -> usize {
    test.connectors.edit(|state| state.calls.iter().filter(|call| call.action == action).count())
}

#[tokio::test]
async fn only_with_an_active_officer_the_asker_shares_alone() {
    for role in ["reader", "writer"] {
        for (email, rule) in
            [(ADA, ONE), ("Ada@Example.org", ONE), (LEFT, TWO), (GUEST, TWO), (CLUB, TWO)]
        {
            let test = world([found(plan()), json!({})]).await;
            let (proposed, needed) = share(&test, email, role).await;
            assert_eq!(needed, rule, "{email}");
            let card = proposed.card.text();
            assert!(card.contains(email) && card.contains("Plan"), "{card}");
            assert_eq!(card.contains("A second officer"), rule == TWO, "{card}");
            assert_eq!(card.contains("no active officer signs in"), rule == TWO, "{card}");
            let alone = approve(&test, &proposed, &[TestApp::OFFICER]).await;
            assert_eq!(alone, (rule == ONE).then_some(ActionState::Done), "{email}");
            assert_eq!(count(&test, drive::SHARE), usize::from(rule == ONE));
            if rule == TWO {
                assert_eq!(approve(&test, &proposed, &[SECOND]).await, Some(ActionState::Done));
                assert_eq!(count(&test, drive::SHARE), 1);
            }
        }
    }
}

#[tokio::test]
async fn while_the_dashboard_cannot_say_everyone_counts_as_outside() {
    for kind in [ErrorKind::NotFound, ErrorKind::Unavailable, ErrorKind::NotConfigured] {
        let test = world([found(plan())]).await;
        test.dashboard.fail_next(kind);
        let (proposed, rule) = share(&test, ADA, "reader").await;
        assert_eq!(rule, TWO);
        assert!(proposed.card.text().contains("Dobby can't tell right now"));
    }
}

#[tokio::test]
async fn an_officer_who_left_since_the_card_gets_nothing() {
    let test = world([found(plan()), json!({})]).await;
    let (proposed, _) = share(&test, ADA, "reader").await;
    test.dashboard.edit(|state| state.officers[0].active = false);
    let state = approve(&test, &proposed, &[TestApp::OFFICER]).await;
    assert_eq!((state, count(&test, drive::SHARE)), (Some(ActionState::Failed), 0));

    let test = world([found(plan()), json!({})]).await;
    let (proposed, _) = share(&test, ADA, "reader").await;
    test.dashboard.fail_next(ErrorKind::Timeout);
    let state = approve(&test, &proposed, &[TestApp::OFFICER]).await;
    assert_eq!((state, count(&test, drive::SHARE)), (Some(ActionState::Failed), 0));
}

#[tokio::test]
async fn the_trash_always_needs_a_second_officer() {
    let test = world([found(plan()), json!({})]).await;
    let (proposed, rule) = propose(&test, "trash_document", json!({"title": "Plan"})).await;
    assert_eq!(rule, TWO);
    assert_eq!(approve(&test, &proposed, &[TestApp::OFFICER]).await, None);
    assert_eq!(count(&test, drive::TRASH), 0);
    assert_eq!(approve(&test, &proposed, &[SECOND]).await, Some(ActionState::Done));
    assert_eq!(count(&test, drive::TRASH), 1);
}

/// Answers of Google to who can open the folder, and whether the asker is enough.
fn folders() -> Vec<(Value, ApprovalRule)> {
    let link = json!({"type": "anyone", "role": "reader"});
    let group = json!({"type": "group", "role": "reader", "emailAddress": ADA});
    let domain = json!({"type": "domain", "role": "reader", "domain": "example.org"});
    let mut cut = opened_by(&[person(ADA)]);
    cut["nextPageToken"] = json!("two");
    let people = |count| {
        let all: Vec<_> = (0..count).map(|n| person(&format!("ada{n}@example.org"))).collect();
        opened_by(&all)
    };
    vec![
        // As many as Dobby asks about, one more, and with the club a page that is full.
        (people(15), ONE),
        (people(16), TWO),
        (people(99), TWO),
        (opened_by(&[]), ONE),
        (opened_by(&[person(ADA)]), ONE),
        (opened_by(&[person(ADA), person(GUEST)]), TWO),
        (opened_by(&[person(LEFT)]), TWO),
        (opened_by(&[link]), TWO),
        (opened_by(&[group]), TWO),
        (opened_by(&[domain]), TWO),
        (opened_by(&[json!({"type": "user", "role": "reader"})]), TWO),
        (cut, TWO),
        (json!({"permissions": []}), TWO),
        (json!({"odd": 1}), TWO),
    ]
}

#[tokio::test]
async fn moving_is_no_way_around_the_second_officer() {
    for (opens, rule) in folders() {
        let old = item("d1", "Old", FOLDER);
        let test = world([found(plan()), found(events()), old, opens.clone()]).await;
        let (proposed, needed) = move_it(&test).await;
        assert_eq!(needed, rule, "{opens}");
        assert_eq!(proposed.card.text().contains("A second officer"), rule == TWO, "{opens}");
        test.connectors.edit(|state| state.answers.extend([plan(), events()]));
        if rule == ONE {
            test.connectors.edit(|state| state.answers.push_back(opens));
        } else {
            assert_eq!(approve(&test, &proposed, &[TestApp::OFFICER]).await, None);
            assert_eq!(count(&test, drive::MOVE), 0);
        }
        test.connectors.edit(|state| state.answers.push_back(json!({"id": "f1"})));
        let last = if rule == ONE { TestApp::OFFICER } else { SECOND };
        assert_eq!(approve(&test, &proposed, &[last]).await, Some(ActionState::Done));
        assert_eq!(count(&test, drive::MOVE), 1);
    }
    // Somebody else's folder: its owner counts like everyone.
    let mut theirs = events();
    theirs["ownedByMe"] = json!(false);
    let old = item("d1", "Old", FOLDER);
    let test = world([found(plan()), found(theirs), old, opened_by(&[])]).await;
    assert_eq!(move_it(&test).await.1, TWO);
    // Google doesn't answer.
    let test = world([found(plan()), found(events()), item("d1", "Old", FOLDER)]).await;
    assert_eq!(move_it(&test).await.1, TWO);
}

#[tokio::test]
async fn a_folder_opened_up_since_the_card_gets_nothing() {
    for (opens, rule) in folders() {
        let old = item("d1", "Old", FOLDER);
        let answers = [found(plan()), found(events()), old, opened_by(&[]), plan(), events()];
        let test = world(answers).await;
        let (proposed, _) = move_it(&test).await;
        test.connectors.edit(|state| state.answers.extend([opens.clone(), json!({"id": "f1"})]));
        let state = approve(&test, &proposed, &[TestApp::OFFICER]).await;
        let expected = if rule == ONE { (ActionState::Done, 1) } else { (ActionState::Failed, 0) };
        assert_eq!((state.unwrap(), count(&test, drive::MOVE)), expected, "{opens}");
    }
}

#[tokio::test]
async fn a_new_folder_needs_only_the_asker() {
    let test = world([json!({"files": []}), json!({"id": "d5"})]).await;
    let arguments = json!({"title": "Picnic", "parent": null});
    assert_eq!(propose(&test, "create_folder", arguments).await.1, ONE);
}

/// A card from before this rule, or one whose parameters don't say.
#[tokio::test]
async fn one_approval_is_not_enough_for_what_needs_two() {
    let test = world([json!({}), json!({})]).await;
    let share = json!({"document": "f1", "email": GUEST, "role": "reader"});
    for (tool, parameters) in
        [("trash_document", json!({"document": "f1"})), ("share_document", share)]
    {
        let action = NewAction {
            requester: TestApp::OFFICER,
            tool: tool.into(),
            target: "document:f1".into(),
            parameters: Parameters::new(&parameters),
            approval: ONE,
            files: 0,
            expires_at: test.app.now() + jiff::SignedDuration::from_mins(10),
        };
        let action = test.app.services.store.actions().propose(action, test.app.now()).await;
        let proposed = Proposed { action: action.unwrap(), card: Message::default() };
        let state = approve(&test, &proposed, &[TestApp::OFFICER]).await;
        assert_eq!(state, Some(ActionState::Failed), "{tool}");
    }
    assert!(test.connectors.edit(|state| state.calls.is_empty()));
}

#[tokio::test]
async fn the_card_says_whether_others_can_open_the_folder_or_nobody_knows() {
    let link = json!({"type": "anyone", "role": "reader"});
    let group = json!({"type": "group", "role": "reader", "emailAddress": ADA});
    for (who, reason) in [
        (person(GUEST), "others than active officers can open"),
        (link, "others than active officers can open"),
        (group, "Dobby can't tell whether"),
    ] {
        let old = item("d1", "Old", FOLDER);
        let test = world([found(plan()), found(events()), old, opened_by(&[who])]).await;
        let card = move_it(&test).await.0.card.text();
        assert!(card.contains(reason), "{card}");
    }
}
