//! Folders in Google Drive: the card shows where a file goes, and nothing else happens.
#![allow(clippy::unwrap_used, clippy::panic)]

use dobby_app::{
    actions::Proposed,
    connectors::{self, actions::drive},
    tool::ToolOutput,
};
use dobby_core::{
    ErrorKind, Result,
    access::AccessLevel,
    action::ActionState,
    ids::UserId,
    ports::connectors::{ConnectionStatus, Service},
};
use dobby_store::Approval;
use dobby_testkit::TestApp;
use serde_json::{Value, json};

const FOLDER: &str = "application/vnd.google-apps.folder";

async fn world(answers: impl IntoIterator<Item = Value>) -> TestApp {
    let test = TestApp::new(&connectors::features()).await;
    test.connectors.edit(|state| {
        for service in [Service::Notion, Service::GoogleDrive, Service::GoogleDocs] {
            state.statuses.insert(service, ConnectionStatus::Connected);
        }
        state.answers.extend(answers);
    });
    test
}

fn calls(test: &TestApp) -> Vec<(&'static str, Value)> {
    test.connectors
        .edit(|state| state.calls.iter().map(|c| (c.action, c.arguments.clone())).collect())
}

async fn propose(test: &TestApp, tool: &str, arguments: Value) -> Result<Proposed> {
    test.app.propose(tool, TestApp::caller(AccessLevel::Officer), arguments).await
}

/// Approved by the asker, and by a second officer if it needs one.
async fn confirm(test: &TestApp, proposed: Proposed) -> (ActionState, Result<ToolOutput>) {
    let action = proposed.action;
    let (actions, now) = (test.app.services.store.actions(), test.app.now());
    let approve = async |by| {
        actions.approve(action.id, action.nonce.clone(), by, AccessLevel::Officer, now).await
    };
    let mut approval = approve(TestApp::OFFICER).await.unwrap();
    if matches!(approval, Approval::NeedsSecond) {
        approval = approve(UserId::new(3)).await.unwrap();
    }
    let Approval::Claimed(claimed) = approval else { panic!() };
    test.app.execute(claimed).await
}

fn item(id: &str, name: &str, kind: &str, parent: &str) -> Value {
    json!({"id": id, "name": name, "mimeType": kind, "ownedByMe": true, "parents": [parent]})
}

fn found(items: &[Value]) -> Value {
    json!({"files": items})
}

fn plan(parent: &str) -> Value {
    item("f1", "Plan", "application/pdf", parent)
}

fn events() -> Value {
    item("d2", "Events", FOLDER, "root1")
}

/// Nobody but the club can open the folder, so the asker is enough.
fn only_ours() -> Value {
    json!({"permissions": [{"type": "user", "role": "owner"}]})
}

const MOVE: &str = "move_file";

fn to_events() -> Value {
    json!({"title": "Plan", "folder": "events"})
}

#[tokio::test]
async fn a_file_moves_from_and_to_the_folders_on_the_card() {
    let old = item("d1", "Old things", FOLDER, "root1");
    let card = [found(&[plan("d1")]), found(&[events()]), old, only_ours()];
    let answers = [&card[..], &[plan("d1"), events(), only_ours(), json!({"id": "f1"})]].concat();
    let test = world(answers).await;
    let proposed = propose(&test, MOVE, to_events()).await.unwrap();
    let card = proposed.card.text();
    let at = |text: &str| card.find(text).unwrap_or_else(|| panic!("{text}: {card}"));
    assert!(at("Plan") < at("From:") && at("From:") < at("Old things"), "{card}");
    assert!(at("Old things") < at("To:") && at("To:") < at("Events"), "{card}");
    assert!(card.contains("open or edit that folder"), "{card}");
    assert!(card.contains("only through the old folder lose it"), "{card}");
    // A file named like the folder is not asked for.
    let query = calls(&test)[1].1["q"].as_str().unwrap().to_owned();
    assert!(query.contains(FOLDER) && query.contains("name = 'events'"), "{query}");
    assert!(calls(&test).iter().all(|(action, _)| *action != drive::MOVE));

    assert_eq!(confirm(&test, proposed).await.0, ActionState::Done);
    let sent = json!({
        "file_id": "f1", "add_parents": "d2", "remove_parents": "d1", "supports_all_drives": true,
    });
    assert_eq!(calls(&test).last().unwrap(), &(drive::MOVE, sent));
}

#[tokio::test]
async fn the_card_says_what_dobby_cannot_tell_about_the_folders() {
    let mut hidden = plan("d1");
    hidden.as_object_mut().unwrap().remove("parents");
    let mut theirs = events();
    theirs["ownedByMe"] = json!(false);
    let test = world([found(&[hidden]), found(&[theirs])]).await;
    let card = propose(&test, MOVE, to_events()).await.unwrap().card.text();
    assert!(card.contains("couldn't open") && card.contains("Careful"), "{card}");
}

#[tokio::test]
async fn a_move_that_is_not_certain_is_refused() {
    let folder = item("d3", "Plan", FOLDER, "root1");
    let mut twin = events();
    twin["id"] = json!("d4");
    for (answers, told) in [
        (vec![found(&[folder])], "That is a folder"),
        (vec![found(&[plan("d1")]), found(&[])], "found no document"),
        (vec![found(&[plan("d1")]), found(&[events(), twin])], "Several"),
        (vec![found(&[plan("d2")]), found(&[events()])], "already in that folder"),
    ] {
        let test = world(answers).await;
        let error = propose(&test, MOVE, to_events()).await.err().unwrap();
        assert!(error.user_text().contains(told), "{}", error.user_text());
    }
    // A link to something that is no folder.
    let file = item("1synthetic-File_ID", "Notes", "application/pdf", "d1");
    let test = world([found(&[plan("d1")]), file]).await;
    let link = "https://drive.google.com/file/d/1synthetic-File_ID/view";
    let arguments = json!({"title": "Plan", "folder": link});
    let error = propose(&test, MOVE, arguments).await.err().unwrap();
    assert!(error.user_text().contains("not a folder"), "{}", error.user_text());
    let member = TestApp::caller(AccessLevel::Member);
    for (tool, arguments) in
        [(MOVE, to_events()), ("create_folder", json!({"title": "Picnic", "parent": null}))]
    {
        let refused = test.app.propose(tool, member, arguments).await;
        assert_eq!(refused.err().unwrap().kind(), ErrorKind::NotAllowed);
    }
}

#[tokio::test]
async fn a_file_stays_where_it_is_if_anything_changed_since_the_card() {
    let mut trashed = events();
    trashed["trashed"] = json!(true);
    let no_folder = item("d2", "Events", "application/pdf", "root1");
    for (later, state, writes) in [
        (vec![plan("d1"), trashed], ActionState::Failed, 0),
        (vec![plan("d1"), no_folder], ActionState::Failed, 0),
        (vec![plan("d1")], ActionState::Failed, 0),
        (vec![plan("d9")], ActionState::Failed, 0),
        (vec![], ActionState::Failed, 0),
        // The answer to the move itself is lost: nobody knows.
        (vec![plan("d1"), events(), only_ours()], ActionState::Unknown, 1),
    ] {
        let old = item("d1", "Old things", FOLDER, "root1");
        let test = world([found(&[plan("d1")]), found(&[events()]), old, only_ours()]).await;
        let proposed = propose(&test, MOVE, to_events()).await.unwrap();
        test.connectors.edit(|state| state.answers.extend(later));
        assert_eq!(confirm(&test, proposed).await.0, state);
        let asked = calls(&test).iter().filter(|(action, _)| *action == drive::MOVE).count();
        assert_eq!(asked, writes);
    }
}

#[tokio::test]
async fn a_folder_is_made_where_the_card_says() {
    let test = world([found(&[events()]), found(&[]), events(), json!({"id": "d5"})]).await;
    let arguments = json!({"title": "Picnic", "parent": "Events"});
    let proposed = propose(&test, "create_folder", arguments).await.unwrap();
    let card = proposed.card.text();
    assert!(card.contains("Picnic") && card.contains("Events"), "{card}");
    assert!(card.contains("takes that folder's sharing") && !card.contains("already"), "{card}");
    let (state, output) = confirm(&test, proposed).await;
    assert_eq!(state, ActionState::Done);
    assert!(output.unwrap().message.text().contains("open?id=d5"));
    // The parent by its ID: with a name, the service takes any folder that has it.
    let sent = json!({"name": "Picnic", "parent_id": "d2"});
    assert_eq!(calls(&test).last().unwrap(), &(drive::CREATE_FOLDER, sent));

    let test = world([found(&[]), json!({"id": "d5"})]).await;
    let arguments = json!({"title": "Picnic", "parent": null});
    let proposed = propose(&test, "create_folder", arguments).await.unwrap();
    assert!(proposed.card.text().contains("the top of the Drive"));
    assert_eq!(confirm(&test, proposed).await.0, ActionState::Done);
    let made = (drive::CREATE_FOLDER, json!({"name": "Picnic"}));
    assert_eq!(calls(&test).last().unwrap(), &made);
}

#[tokio::test]
async fn a_second_folder_with_the_same_name_is_told() {
    let twin = item("d5", "PICNIC", FOLDER, "root1");
    let test = world([found(&[twin])]).await;
    let arguments = json!({"title": "Picnic", "parent": null});
    let card = propose(&test, "create_folder", arguments).await.unwrap().card.text();
    assert!(card.contains("already a folder with this name"), "{card}");
}

#[tokio::test]
async fn no_folder_is_made_in_one_that_is_gone_since_the_card() {
    let mut trashed = events();
    trashed["trashed"] = json!(true);
    for later in [vec![trashed], vec![]] {
        let test = world([found(&[events()]), found(&[])]).await;
        let arguments = json!({"title": "Picnic", "parent": "Events"});
        let proposed = propose(&test, "create_folder", arguments).await.unwrap();
        test.connectors.edit(|state| state.answers.extend(later));
        assert_eq!(confirm(&test, proposed).await.0, ActionState::Failed);
        assert!(calls(&test).iter().all(|(action, _)| *action != drive::CREATE_FOLDER));
    }
}
