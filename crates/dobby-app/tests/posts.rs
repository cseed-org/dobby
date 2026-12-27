//! Public posts: two officers, exact cards, and never a second try.
#![allow(clippy::unwrap_used, clippy::panic)]

use dobby_app::{actions::Proposed, connectors, connectors::actions, tool::ToolOutput};
use dobby_core::{
    ErrorKind, Result,
    access::AccessLevel,
    action::ActionState,
    ids::UserId,
    ports::connectors::{ConnectionStatus, Service},
};
use dobby_store::{Approval, ClaimedAction};
use dobby_testkit::TestApp;
use serde_json::{Value, json};

const REQUESTER: UserId = TestApp::OFFICER;
const SECOND: UserId = UserId::new(3);
const IMAGE: &str = "https://cdn.example.com/picnic.jpg";

async fn world(answers: impl IntoIterator<Item = Value>) -> TestApp {
    let test = TestApp::new(&connectors::features()).await;
    test.connectors.edit(|state| {
        state.statuses.insert(Service::Instagram, ConnectionStatus::Connected);
        state.statuses.insert(Service::LinkedIn, ConnectionStatus::Connected);
        state.answers.extend(answers);
    });
    test
}

fn instagram_account() -> Value {
    json!({"id": "900", "user_id": "17841", "username": "example_club"})
}

fn posts() -> Value {
    json!({"data": [
        {"id": "77", "caption": "Picnic!\nCome by", "media_type": "IMAGE", "media_url": IMAGE,
         "permalink": "https://www.instagram.com/p/abc/"},
        {"id": "78", "media_type": "VIDEO", "media_url": "https://cdn.example.com/v.mp4",
         "permalink": "https://evil.example/p/abc/"},
        {"id": "79", "caption": "Album", "media_type": "CAROUSEL_ALBUM", "media_url": IMAGE},
    ]})
}

async fn propose(test: &TestApp, tool: &str, arguments: Value) -> Result<Proposed> {
    test.app.propose(tool, TestApp::caller(AccessLevel::Officer), arguments).await
}

/// Both approvals.
async fn approve(test: &TestApp, proposed: Proposed) -> ClaimedAction {
    let actions = test.app.services.store.actions();
    let (id, nonce) = (proposed.action.id, proposed.action.nonce);
    let approve =
        |user| actions.approve(id, nonce.clone(), user, AccessLevel::Officer, test.app.now());
    assert!(!matches!(approve(REQUESTER).await.unwrap(), Approval::Claimed(_)));
    // The same person again does not count.
    assert!(!matches!(approve(REQUESTER).await, Ok(Approval::Claimed(_))));
    let Approval::Claimed(claimed) = approve(SECOND).await.unwrap() else { panic!() };
    claimed
}

async fn publish(test: &TestApp, proposed: Proposed) -> (ActionState, Result<ToolOutput>) {
    let claimed = approve(test, proposed).await;
    test.app.execute(claimed).await
}

/// The calls so far, as names and arguments.
fn calls(test: &TestApp) -> Vec<(&'static str, Value)> {
    test.connectors
        .edit(|state| state.calls.iter().map(|c| (c.action, c.arguments.clone())).collect())
}

fn changes(test: &TestApp) -> usize {
    let changing =
        [actions::instagram::PREPARE, actions::instagram::PUBLISH, actions::linkedin::POST];
    calls(test).iter().filter(|(action, _)| changing.contains(action)).count()
}

#[tokio::test]
async fn a_photo_is_posted_as_shown_after_a_second_officer_agreed() {
    let answers = [instagram_account(), json!({"id": "55"}), json!({"id": "77"}), posts()];
    let test = world(answers).await;
    let arguments = json!({"image_url": IMAGE, "caption": "Picnic! #example"});
    let proposed = propose(&test, "post_to_instagram", arguments).await.unwrap();
    let card = proposed.card.text();
    for shown in ["@example_club", IMAGE, "Picnic! #example"] {
        assert!(card.contains(shown), "{card}");
    }
    assert_eq!(changes(&test), 0, "nothing happens before both agreed");

    let claimed = approve(&test, proposed).await;
    assert_eq!(claimed.action().target, "instagram:17841");
    assert_eq!(changes(&test), 0);
    let (state, output) = test.app.execute(claimed).await;
    assert_eq!(state, ActionState::Done);
    let output = output.unwrap();
    assert_eq!(output.external_id.as_deref(), Some("77"));
    assert!(output.message.text().contains("https://www.instagram.com/p/abc/"));
    let calls = calls(&test);
    let draft = json!({"ig_user_id": "17841", "image_url": IMAGE, "caption": "Picnic! #example"});
    assert_eq!(calls[1], (actions::instagram::PREPARE, draft));
    assert_eq!(calls[2].0, actions::instagram::PUBLISH);
    assert_eq!(calls[2].1["creation_id"], "55");
}

#[tokio::test]
async fn a_draft_that_failed_posted_nothing_and_a_lost_post_is_unknown() {
    let arguments = json!({"image_url": IMAGE, "caption": ""});
    for (answers, expected, sent) in [
        (vec![instagram_account()], ActionState::Failed, 1),
        (vec![instagram_account(), json!({"note": "no ID"})], ActionState::Failed, 1),
        (vec![instagram_account(), json!({"id": "55"})], ActionState::Unknown, 2),
        (vec![instagram_account(), json!({"id": "55"}), json!({})], ActionState::Unknown, 2),
    ] {
        let test = world(answers).await;
        let proposed = propose(&test, "post_to_instagram", arguments.clone()).await.unwrap();
        assert!(proposed.card.text().contains("no caption"));
        let (id, nonce) = (proposed.action.id, proposed.action.nonce.clone());
        let (state, result) = publish(&test, proposed).await;
        assert_eq!(state, expected);
        let told = result.unwrap_err().user_text();
        assert_eq!(told.contains("nothing was posted"), expected == ActionState::Failed, "{told}");
        assert_eq!(changes(&test), sent);
        // It can't be started again.
        let again = test.app.services.store.actions();
        let again = again.approve(id, nonce, SECOND, AccessLevel::Officer, test.app.now()).await;
        assert!(!matches!(again, Ok(Approval::Claimed(_))));
        assert_eq!(changes(&test), sent);
    }
}

#[tokio::test]
async fn a_story_shows_an_image_or_one_of_our_posts() {
    let test =
        world([posts(), instagram_account(), json!({"id": "55"}), json!({"id": "80"})]).await;
    let proposed = propose(&test, "post_instagram_story", json!({"post_number": 2})).await.unwrap();
    assert!(proposed.card.text().contains("https://cdn.example.com/v.mp4"));
    assert_eq!(publish(&test, proposed).await.0, ActionState::Done);
    let story = json!({
        "ig_user_id": "17841", "media_type": "STORIES", "video_url": "https://cdn.example.com/v.mp4",
    });
    assert_eq!(calls(&test)[2].1, story);

    let test = world([instagram_account(), json!({"id": "55"}), json!({"id": "80"})]).await;
    let proposed =
        propose(&test, "post_instagram_story", json!({"image_url": IMAGE})).await.unwrap();
    assert_eq!(publish(&test, proposed).await.0, ActionState::Done);
    assert_eq!(calls(&test)[1].1["image_url"], IMAGE);

    for arguments in [
        json!({}),
        json!({"image_url": IMAGE, "post_number": 1}),
        json!({"image_url": "https://10.0.0.1/a.jpg"}),
        json!({"post_number": 0}),
        json!({"post_number": 4}),
        json!({"post_number": -1}),
        // An album.
        json!({"post_number": 3}),
    ] {
        let test = world([posts(), instagram_account()]).await;
        let error = propose(&test, "post_instagram_story", arguments.clone()).await.unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidInput, "{arguments}");
    }
}

#[tokio::test]
async fn the_latest_posts_are_numbered_and_linked_only_to_instagram() {
    let test = world([posts(), json!({"data": []}), json!({"message": "odd"})]).await;
    let officer = TestApp::caller(AccessLevel::Officer);
    let list = || test.app.read_with_tool("list_instagram_posts", officer, json!({}));
    let text = list().await.unwrap().message.text();
    assert!(text.contains("1. Picnic!") && text.contains("2. (no caption)"), "{text}");
    assert!(!text.contains("Come by") && !text.contains("evil.example"), "{text}");
    assert!(list().await.unwrap().message.text().contains("no Instagram posts"));
    assert_eq!(list().await.unwrap_err().kind(), ErrorKind::Unavailable);
}

#[tokio::test]
async fn linkedin_gets_the_text_that_was_shown() {
    let account = json!({"sub": "a1B2", "name": "Example Club"});
    let test = world([account, json!({"share_id": "urn:li:share:71"})]).await;
    let text = "Join us (free) at example.com #picnic";
    let proposed = propose(&test, "post_to_linkedin", json!({"text": text})).await.unwrap();
    let card = proposed.card.text();
    assert!(card.contains("Example Club") && card.contains(text), "{card}");
    let (state, output) = publish(&test, proposed).await;
    assert_eq!(state, ActionState::Done);
    let link = "https://www.linkedin.com/feed/update/urn:li:share:71";
    assert!(output.unwrap().message.text().contains(link));
    let sent = json!({
        "author": "urn:li:person:a1B2", "commentary": r"Join us \(free\) at example.com #picnic",
        "visibility": "PUBLIC", "lifecycleState": "PUBLISHED",
    });
    assert_eq!(calls(&test)[1], (actions::linkedin::POST, sent));

    let test = world([json!({"sub": "a1B2"})]).await;
    let proposed = propose(&test, "post_to_linkedin", json!({"text": text})).await.unwrap();
    assert_eq!(publish(&test, proposed).await.0, ActionState::Unknown);
    assert_eq!(changes(&test), 1);
}

#[tokio::test]
async fn what_cannot_be_posted_is_refused_before_anyone_is_asked() {
    let long = "a".repeat(2201);
    for (tool, arguments, answer) in [
        ("post_to_instagram", json!({"image_url": IMAGE, "caption": long}), None),
        ("post_to_instagram", json!({"image_url": "a picnic", "caption": "Hi"}), None),
        ("post_to_linkedin", json!({"text": " "}), None),
        ("post_to_linkedin", json!({"text": "a".repeat(3001)}), None),
        ("post_to_linkedin", json!({"text": "(".repeat(1501)}), None),
        // Dobby does not know as whom it would post.
        ("post_to_linkedin", json!({"text": "Hi"}), Some(json!({"sub": "a b"}))),
        ("post_to_instagram", json!({"image_url": IMAGE, "caption": "Hi"}), Some(json!({}))),
    ] {
        let test = world(answer).await;
        assert!(propose(&test, tool, arguments).await.is_err(), "{tool}");
        assert_eq!(changes(&test), 0);
    }
    let test = world([]).await;
    let member = TestApp::caller(AccessLevel::Member);
    let refused = test.app.propose("post_to_linkedin", member, json!({"text": "Hi"})).await;
    assert_eq!(refused.unwrap_err().kind(), ErrorKind::NotAllowed);
}
