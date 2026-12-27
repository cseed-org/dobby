//! Documents named by their link, and a text changed inside a Google Doc.
#![allow(clippy::unwrap_used, clippy::panic)]

use dobby_app::{
    actions::Proposed,
    connectors::{
        self,
        actions::{docs, drive, notion},
    },
    tool::ToolOutput,
};
use dobby_core::{
    ErrorKind, Result,
    access::AccessLevel,
    action::ActionState,
    ids::UserId,
    ports::{
        connectors::{ConnectionStatus, Service},
        model::ModelReply,
    },
    redaction::FromModel,
};
use dobby_store::Approval;
use dobby_testkit::TestApp;
use serde_json::{Value, json};

const DOC: &str = "application/vnd.google-apps.document";
const FILE: &str = "1synthetic-File_ID";
const FILE_LINK: &str = "https://docs.google.com/document/d/1synthetic-File_ID/edit?tab=t.0";
const PAGE: &str = "59833787-2cf9-4fdf-8782-e53db20768a5";
const PAGE_LINK: &str = "https://www.notion.so/club/Plan-598337872cf94fdf8782e53db20768a5";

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

fn file(kind: &str) -> Value {
    json!({"id": FILE, "name": "Plan", "mimeType": kind, "ownedByMe": true, "trashed": false})
}

fn page() -> Value {
    let title = json!([{"plain_text": "Plan"}]);
    json!({"id": PAGE, "properties": {"title": {"type": "title", "title": title}}})
}

fn text(text: &str) -> Value {
    json!({"plain_text": text})
}

fn calls(test: &TestApp) -> Vec<(&'static str, Value)> {
    test.connectors
        .edit(|state| state.calls.iter().map(|c| (c.action, c.arguments.clone())).collect())
}

async fn use_tool(test: &TestApp, tool: &str, arguments: Value) -> Result<ToolOutput> {
    test.app.read_with_tool(tool, TestApp::caller(AccessLevel::Officer), arguments).await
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

#[tokio::test]
async fn a_link_shows_the_document_it_is_for() {
    for (link, answer, action, shown) in [
        (FILE_LINK, file(DOC), drive::FILE, "https://drive.google.com/open?id=1synthetic-File_ID"),
        (PAGE_LINK, page(), notion::PAGE, "https://www.notion.so/598337872cf94fdf8782e53db20768a5"),
    ] {
        let test = world([answer]).await;
        let found = use_tool(&test, "find_documents", json!({"words": link})).await.unwrap();
        assert!(found.for_model.is_none());
        let message = found.message.text();
        assert!(message.contains("Plan") && message.contains(shown), "{message}");
        // Only this document is asked about, by its ID. The address itself is not opened.
        let calls = calls(&test);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, action);
        assert!(!calls[0].1.to_string().contains("http"), "{calls:?}");
    }
}

#[tokio::test]
async fn a_document_is_read_by_its_link_wherever_the_model_says_it_is() {
    let test = world([file(DOC), text("The picnic is in May.")]).await;
    let reply = ModelReply {
        text: FromModel::received(json!({"answer": "In May."}).to_string()),
        ..ModelReply::default()
    };
    test.model.edit(|state| state.replies.push_back(reply));
    let arguments = json!({"place": "notion", "title": FILE_LINK, "question": "When is it?"});
    let output = use_tool(&test, "read_document", arguments).await.unwrap();
    assert!(output.for_model.is_none());
    assert!(output.message.text().contains("In May."));
    let asked: Vec<_> = calls(&test).into_iter().map(|(action, _)| action).collect();
    assert_eq!(asked, [drive::FILE, docs::READ]);
}

#[tokio::test]
async fn a_link_opens_only_what_the_account_may_open() {
    let mut trashed = file(DOC);
    trashed["trashed"] = json!(true);
    let mut another = file(DOC);
    another["id"] = json!("another-File_ID");
    for (answers, told) in [
        (vec![another], "the club's account can open it"),
        (vec![json!({"odd": 1})], "the club's account can open it"),
        (vec![trashed], "in the trash"),
    ] {
        let test = world(answers).await;
        let arguments = json!({"place": "google", "title": FILE_LINK, "question": "When?"});
        let error = use_tool(&test, "read_document", arguments).await.unwrap_err();
        assert!(error.user_text().contains(told), "{}", error.user_text());
        assert_eq!(calls(&test).len(), 1);
        assert_eq!(test.model.edit(|state| state.requests.len()), 0);
    }
    for refused in [ErrorKind::NotFound, ErrorKind::Unavailable] {
        let test = world([]).await;
        test.connectors.fail_next(refused);
        let found = use_tool(&test, "find_documents", json!({"words": FILE_LINK})).await;
        let error = found.unwrap_err();
        assert!(error.user_text().contains("the club's account can open it"));
        assert!(calls(&test).is_empty(), "nothing else is tried");
    }
    let test = world([]).await;
    let other = json!({"words": "https://evil.example/document/d/1synthetic-File_ID"});
    let error = use_tool(&test, "find_documents", other).await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidInput);
    assert!(calls(&test).is_empty());
}

#[tokio::test]
async fn a_linked_file_is_changed_by_the_same_rules() {
    let test = world([file(DOC), json!({})]).await;
    let proposed = propose(&test, "trash_document", json!({"title": FILE_LINK})).await.unwrap();
    assert!(proposed.card.text().contains("Plan"));
    assert_eq!(confirm(&test, proposed).await.0, ActionState::Done);
    assert_eq!(calls(&test).last().unwrap(), &(drive::TRASH, json!({"file_id": FILE})));

    let folder = "application/vnd.google-apps.folder";
    for (link, answer, told) in
        [(FILE_LINK, file(folder), "That is a folder"), (PAGE_LINK, page(), "a page in Notion")]
    {
        let test = world([answer]).await;
        let error = propose(&test, "trash_document", json!({"title": link})).await.unwrap_err();
        assert!(error.user_text().contains(told), "{}", error.user_text());
    }

    // The link says that it is in Notion, whatever the model says.
    let test = world([page(), json!({})]).await;
    let arguments = json!({"place": "google", "title": PAGE_LINK, "text": "More"});
    let proposed = propose(&test, "add_to_document", arguments).await.unwrap();
    assert_eq!(confirm(&test, proposed).await.0, ActionState::Done);
    assert_eq!(calls(&test).last().unwrap().0, notion::ADD_TO_PAGE);
}

fn change(old: &str, new: &str) -> Value {
    json!({"title": FILE_LINK, "old": old, "new": new})
}

#[tokio::test]
async fn a_text_is_changed_as_the_card_shows() {
    let content = || text("The picnic is on May 3.\nBring *cake*.");
    let replaced = json!({"replies": [{"replaceAllText": {"occurrencesChanged": 1}}]});
    let test = world([file(DOC), content(), content(), replaced]).await;
    let proposed = propose(&test, "change_document_text", change("on May 3", "on *May 4*")).await;
    let proposed = proposed.unwrap();
    let card = proposed.card.text();
    for shown in ["Plan", "Old text", "on May 3", "New text", "on *May 4*"] {
        assert!(card.contains(shown), "{card}");
    }
    assert!(calls(&test).iter().all(|(action, _)| *action != docs::REPLACE));
    assert_eq!(confirm(&test, proposed).await.0, ActionState::Done);
    let sent = json!({
        "document_id": FILE, "find_text": "on May 3", "replace_text": "on *May 4*",
        "match_case": true, "search_by_regex": false,
    });
    assert_eq!(calls(&test).last().unwrap(), &(docs::REPLACE, sent));
    // Every part of the document counts, because Google replaces in all of them.
    let read = &calls(&test)[1].1;
    for part in ["tabs_content", "tables", "headers", "footers", "footnotes"] {
        assert_eq!(read[format!("include_{part}")], true, "{part}");
    }

    let test = world([file(DOC), content()]).await;
    let proposed = propose(&test, "change_document_text", change("Bring *cake*.", "")).await;
    assert!(proposed.unwrap().card.text().contains("the text is removed"));
}

#[tokio::test]
async fn a_text_that_is_not_there_exactly_once_is_a_question() {
    let mut cut = text("May");
    cut["truncated"] = json!(true);
    for (content, told) in [
        (text("The picnic is in June."), "isn't in the document"),
        (text("may"), "isn't in the document"),
        (text("May or May"), "more than once"),
        (cut, "too long"),
        (json!({"odd": 1}), ""),
    ] {
        let test = world([file(DOC), content]).await;
        let proposed = propose(&test, "change_document_text", change("May", "June")).await;
        let error = proposed.err().unwrap();
        assert!(error.user_text().contains(told), "{}", error.user_text());
        assert!(calls(&test).iter().all(|(action, _)| *action != docs::REPLACE));
    }
    // Also where the two share a part.
    let test = world([file(DOC), text("ha ha ha")]).await;
    let error = propose(&test, "change_document_text", change("ha ha", "x")).await.err().unwrap();
    assert!(error.user_text().contains("more than once"));

    for (arguments, kind) in [
        (change("One\nTwo", "x"), DOC),
        (change("May", " May "), DOC),
        (change(" ", "x"), DOC),
        (change("May", "June"), "text/plain"),
    ] {
        let test = world([file(kind), text("One\nTwo May")]).await;
        let error = propose(&test, "change_document_text", arguments).await.err().unwrap();
        assert_eq!(error.kind(), ErrorKind::InvalidInput);
    }
    let member = TestApp::caller(AccessLevel::Member);
    let refused = test.app.propose("change_document_text", member, change("ha", "x")).await;
    assert_eq!(refused.err().unwrap().kind(), ErrorKind::NotAllowed);
}

#[tokio::test]
async fn nothing_is_changed_if_the_document_is_another_one_by_then() {
    let nothing = json!({"replies": [{"replaceAllText": {}}]});
    for (later, writes) in [
        // Changed since the card was shown; not to be read any more; not found by Google itself.
        (vec![text("May, and May again")], 0),
        (vec![], 0),
        (vec![text("May"), nothing], 1),
    ] {
        let test = world([file(DOC), text("May")]).await;
        let proposed = propose(&test, "change_document_text", change("May", "June")).await.unwrap();
        test.connectors.edit(|state| state.answers.extend(later));
        assert_eq!(confirm(&test, proposed).await.0, ActionState::Failed);
        let asked = calls(&test).iter().filter(|(action, _)| *action == docs::REPLACE).count();
        assert_eq!(asked, writes);
    }
    // Neither does anyone know when the answer to the change is lost, or is not what Google documents.
    for odd in [
        json!({"replies": [{}]}),
        json!({"replies": []}),
        json!({"documentId": FILE}),
        json!({"replies": [{"replaceAllText": {"occurrencesChanged": "one"}}]}),
    ] {
        let test = world([file(DOC), text("May"), text("May"), odd]).await;
        let proposed = propose(&test, "change_document_text", change("May", "June")).await.unwrap();
        assert_eq!(confirm(&test, proposed).await.0, ActionState::Unknown);
    }
    let test = world([file(DOC), text("May"), text("May")]).await;
    let proposed = propose(&test, "change_document_text", change("May", "June")).await.unwrap();
    assert_eq!(confirm(&test, proposed).await.0, ActionState::Unknown);
}

#[tokio::test]
async fn a_text_changed_in_more_places_than_expected_is_told() {
    let twice = json!({"replies": [{"replaceAllText": {"occurrencesChanged": 2}}]});
    let test = world([file(DOC), text("May"), text("May"), twice]).await;
    let proposed = propose(&test, "change_document_text", change("May", "June")).await.unwrap();
    let (state, output) = confirm(&test, proposed).await;
    assert_eq!(state, ActionState::Done);
    let told = output.unwrap().message.text();
    assert!(told.contains("there 2 times") && told.contains("Check the document"), "{told}");
}

#[tokio::test]
async fn a_change_that_cannot_be_right_is_refused() {
    let long = "a".repeat(2001);
    let without = |name: &str| {
        let mut arguments = change("May", "June");
        arguments[name].take();
        arguments
    };
    let notion = json!({"title": PAGE_LINK, "old": "May", "new": "June"});
    for (arguments, answer) in [
        (change(&long, "x"), file(DOC)),
        (change("May", &"a".repeat(20_001)), file(DOC)),
        (without("new"), file(DOC)),
        (without("title"), file(DOC)),
        (notion, page()),
    ] {
        let test = world([answer]).await;
        let error = propose(&test, "change_document_text", arguments).await.err().unwrap();
        assert_eq!(error.kind(), ErrorKind::InvalidInput);
    }
}

#[tokio::test]
async fn the_list_says_what_is_not_the_clubs() {
    for (owner, told) in [
        (json!({"ownedByMe": true}), None),
        (json!({"ownedByMe": false}), Some("(not the club's)")),
        (json!({"driveId": "0AB"}), Some("(in a shared drive)")),
        (json!({}), Some("(perhaps not the club's)")),
    ] {
        let mut found = file(DOC);
        let fields = found.as_object_mut().unwrap();
        fields.remove("ownedByMe");
        fields.extend(owner.as_object().unwrap().clone());
        let pages = json!({"results": []});
        let test = world([pages, json!({"files": [found]})]).await;
        let list = use_tool(&test, "find_documents", json!({"words": "plan"})).await.unwrap();
        let list = list.message.text();
        assert_eq!(
            list.contains("(not") || list.contains("(in") || list.contains("(perhaps"),
            told.is_some()
        );
        assert!(list.contains("Plan") && list.contains(told.unwrap_or_default()), "{list}");
    }
}

#[tokio::test]
async fn a_new_notion_page_goes_under_the_linked_one() {
    let note = |parent: &str| json!({"place": "notion", "title": "Picnic", "text": "Hi", "parent": parent});
    let test = world([page(), json!({"id": "p9"})]).await;
    let proposed = propose(&test, "create_document", note(PAGE_LINK)).await.unwrap();
    assert!(proposed.card.text().contains("Plan"));
    assert_eq!(confirm(&test, proposed).await.0, ActionState::Done);
    assert_eq!(calls(&test).last().unwrap().1["parent_id"], PAGE);

    let test = world([file(DOC)]).await;
    let error = propose(&test, "create_document", note(FILE_LINK)).await.err().unwrap();
    assert!(error.user_text().contains("link to Google"));
}
