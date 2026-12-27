//! Public posts: two officers, exact cards, and never a second try.
#![allow(clippy::unwrap_used, clippy::panic)]

use dobby_app::{
    Caller,
    actions::Proposed,
    command::Answer,
    connectors::{self, actions},
    router::{Plan, Request, RequestKind},
    tool::ToolOutput,
};
use dobby_core::{
    ErrorKind, Result,
    access::AccessLevel,
    action::ActionState,
    ids::{ActionId, GuildId, RoleId, UserId},
    output::{File, Message},
    ports::{
        connectors::{ConnectionStatus, Service},
        discord::Attachment,
    },
};
use dobby_store::{Approval, ClaimedAction, Nonce, ProposedAction};
use dobby_testkit::{
    TestApp,
    fakes::{DiscordState, SentMessage},
};
use serde_json::{Value, json};
use std::time::Duration;
use twilight_model::{
    application::interaction::application_command::{CommandDataOption, CommandOptionValue},
    id::Id,
};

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
    test.close_channel();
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

const STORY: &str = "https://cdn.example.com/v.mp4";

#[tokio::test]
async fn a_story_of_our_post_is_published_as_shown_after_a_second_officer_agreed() {
    let answers = [posts(), instagram_account(), json!({"id": "55"}), json!({"id": "80"})];
    let test = world(answers).await;
    let proposed = propose(&test, "post_instagram_story", json!({"post_number": 2})).await.unwrap();
    let card = proposed.card.text();
    for shown in ["@example_club", STORY, "(no caption)"] {
        assert!(card.contains(shown), "{card}");
    }
    assert!(!card.contains("evil.example"), "{card}");
    let claimed = approve(&test, proposed).await;
    assert_eq!(claimed.action().target, "instagram:17841");
    assert_eq!(changes(&test), 0, "nothing happens before both agreed");
    let (state, output) = test.app.execute(claimed).await;
    assert_eq!(state, ActionState::Done);
    assert_eq!(output.unwrap().external_id.as_deref(), Some("80"));
    let calls = calls(&test);
    let draft = json!({"ig_user_id": "17841", "media_type": "STORIES", "video_url": STORY});
    assert_eq!(calls[2], (actions::instagram::PREPARE, draft));
    assert_eq!(calls[3].0, actions::instagram::PUBLISH);
    assert_eq!(calls[3].1["creation_id"], "55");

    // The second officer can open the post.
    let test = world([posts(), instagram_account()]).await;
    let proposed = propose(&test, "post_instagram_story", json!({"post_number": 1})).await.unwrap();
    assert!(proposed.card.text().contains("https://www.instagram.com/p/abc/"));

    for number in [0, 4, -1, /* an album */ 3] {
        let test = world([posts(), instagram_account()]).await;
        let arguments = json!({"post_number": number});
        let error = propose(&test, "post_instagram_story", arguments).await.unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidInput, "{number}");
    }
}

/// The smallest JPEG there is, 1024 high. Its few pixels are made up.
fn jpeg(width: u8) -> Vec<u8> {
    let header = [0xFF, 0xC0, 0, 11, 8, 4, 0, width, 0, 1, 1, 0x11, 0];
    let pixels = [0xFF, 0xDA, 0, 8, 1, 1, 0, 0, 63, 0, 7, 7, 0xFF, 0xD9];
    [&[0xFF, 0xD8][..], &header, &pixels].concat()
}

/// The same with a comment, as phones and programs add them.
fn photo(width: u8) -> Vec<u8> {
    let mut photo = jpeg(width);
    photo.splice(2..2, *b"\xFF\xFE\0\x10Taken at 47.6N");
    photo
}

/// A file that someone attached.
fn attached(test: &TestApp, bytes: Vec<u8>) -> Attachment {
    let url = "https://cdn.discordapp.com/synthetic.jpg";
    let file = Attachment {
        // It would cover the picture, and hide that it is one.
        name: "SPOILER_a.txt".into(),
        url: url.into(),
        content_type: Some("image/jpeg".into()),
        bytes: bytes.len() as u64,
    };
    test.discord.edit(|state| state.files.insert(url.into(), bytes));
    file
}

/// Asks in a channel, as chat and commands do.
async fn ask(
    test: &TestApp,
    tool: &str,
    arguments: Value,
    files: Vec<Attachment>,
) -> Result<Message> {
    let guild = Some(GuildId::new(9));
    let caller = Caller { guild, ..TestApp::caller(AccessLevel::Officer) };
    test.app.ask_approval(tool, caller, arguments, files).await
}

/// The card's last message, and the right to run what it shows.
async fn approve_card(test: &TestApp) -> (SentMessage, ClaimedAction) {
    let card = test.discord.edit(|state| state.sent.last().cloned().unwrap());
    let (id, nonce) = card.message.buttons()[0].id.argument.split_once(':').unwrap();
    let action =
        ProposedAction { id: ActionId::new(id.parse().unwrap()), nonce: Nonce::new(nonce) };
    let claimed = approve(test, Proposed { action, card: Message::default() }).await;
    (card, claimed)
}

#[tokio::test]
async fn the_picture_that_is_posted_is_the_one_on_the_card() {
    for (tool, arguments, media) in [
        (
            "post_to_instagram",
            json!({"caption": "Picnic! #example"}),
            json!({"caption": "Picnic! #example"}),
        ),
        ("post_instagram_story", json!({"post_number": null}), json!({"media_type": "STORIES"})),
    ] {
        let answers = [instagram_account(), json!({"id": "55"}), json!({"id": "77"}), posts()];
        let test = world(answers).await;
        let file = attached(&test, photo(4));
        ask(&test, tool, arguments, vec![file.clone()]).await.unwrap();
        let shown = test
            .discord
            .edit(|state| state.sent.iter().map(|sent| sent.message.text()).collect::<String>());
        assert!(shown.contains("@example_club") && !shown.contains("refuse its shape"), "{shown}");
        let (card, claimed) = approve_card(&test).await;
        let picture = &card.message.files()[0];
        assert_eq!((picture.name(), picture.bytes()), ("picture.jpg", &jpeg(4)[..]));
        assert_eq!(changes(&test), 0, "nothing happens before both agreed");
        let (state, output) = test.app.execute(claimed).await;
        assert_eq!(state, ActionState::Done);
        assert_eq!(output.unwrap().external_id.as_deref(), Some("77"));
        let mut draft = calls(&test)[1].1.clone();
        let url = draft["image_url"].take();
        let url = url.as_str().unwrap();
        // Not what the person attached: that is theirs to change.
        assert_ne!(url, file.url.expose());
        assert!(url.contains(&card.at.message.to_string()), "{url}");
        let mut expected = media;
        expected["ig_user_id"] = json!("17841");
        expected["image_url"] = Value::Null;
        assert_eq!(draft, expected);
    }
}

#[tokio::test]
async fn a_post_that_is_there_is_done_also_if_its_link_is_not_found() {
    let test = world([instagram_account(), json!({"id": "55"}), json!({"id": "77"})]).await;
    let file = attached(&test, jpeg(4));
    ask(&test, "post_to_instagram", json!({"caption": "Hi"}), vec![file]).await.unwrap();
    let (_, claimed) = approve_card(&test).await;
    test.connectors.edit(|state| state.hangs_on = Some("permalink".into()));
    let hangs = || calls(&test).iter().any(|call| call.0 == actions::instagram::POSTS);
    let pass_time = async {
        while !hangs() {
            tokio::task::yield_now().await;
        }
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(11)).await;
        tokio::time::resume();
    };
    let ((state, output), ()) = tokio::join!(test.app.execute(claimed), pass_time);
    assert_eq!(state, ActionState::Done);
    let output = output.unwrap();
    assert_eq!(output.external_id.as_deref(), Some("77"));
    assert!(output.message.text().contains("Posted on Instagram"));
}

#[tokio::test]
async fn without_its_picture_nothing_is_posted() {
    let changes_to_the_card: [fn(&mut DiscordState); 3] = [
        |state| state.sent.clear(),
        |state| state.fail_next_read = Some(ErrorKind::Unavailable),
        // Another file.
        |state| {
            let card = state.sent.last_mut().unwrap();
            card.message = Message::new("Card").file(File::new("synthetic.jpg", *b"other"));
        },
    ];
    for change in changes_to_the_card {
        for tool in ["post_to_instagram", "post_instagram_story"] {
            let test = world([instagram_account(), json!({"id": "55"}), json!({"id": "77"})]).await;
            let file = attached(&test, jpeg(4));
            ask(&test, tool, json!({"caption": "Hi"}), vec![file]).await.unwrap();
            let (_, claimed) = approve_card(&test).await;
            test.discord.edit(change);
            let (state, result) = test.app.execute(claimed).await;
            assert_eq!(state, ActionState::Failed);
            assert!(result.is_err());
            assert_eq!(changes(&test), 0);
        }
    }
}

#[tokio::test]
async fn a_picture_that_instagram_would_not_take_is_refused_before_anyone_is_asked() {
    let test = world([]).await;
    let good = attached(&test, jpeg(4));
    let large = Attachment { bytes: 8_000_001, ..good.clone() };
    let post = json!({"caption": "Hi"});
    let address = json!({"caption": "Hi", "image_url": IMAGE});
    for (tool, arguments, files, told) in [
        ("post_to_instagram", &address, vec![], "Attach the picture"),
        ("post_instagram_story", &address, vec![], "Attach the picture"),
        ("post_to_instagram", &post, vec![good.clone(), good.clone()], "one picture at a time"),
        ("post_to_instagram", &post, vec![large], "at most 8 MB"),
        ("post_to_instagram", &json!({"caption": "a".repeat(2201)}), vec![good.clone()], "2,200"),
        ("post_instagram_story", &json!({"post_number": 1}), vec![good], "either a picture"),
    ] {
        let error = ask(&test, tool, arguments.clone(), files).await.unwrap_err();
        assert!(error.user_text().contains(told), "{told}: {}", error.user_text());
    }
    // It says that it is a JPEG.
    let png = attached(&test, b"\x89PNG\r\n\x1a\n".to_vec());
    let error = ask(&test, "post_to_instagram", post.clone(), vec![png]).await.unwrap_err();
    assert!(error.user_text().contains("only JPEG"));
    // Larger than Discord said, and gone before Dobby could read it.
    let large = Attachment { bytes: 4, ..attached(&test, vec![0; 8_000_001]) };
    let error = ask(&test, "post_to_instagram", post.clone(), vec![large.clone()]).await;
    assert!(error.unwrap_err().user_text().contains("at most 8 MB"));
    test.discord.edit(|state| state.files.clear());
    let error = ask(&test, "post_to_instagram", post.clone(), vec![large]).await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::NotFound);
    assert_eq!((calls(&test).len(), test.discord.edit(|state| state.sent.len())), (0, 0));

    let test = world([instagram_account()]).await;
    let upright = attached(&test, jpeg(2));
    ask(&test, "post_to_instagram", post, vec![upright]).await.unwrap();
    let shown = test.discord.edit(|state| state.sent[0].message.text());
    assert!(shown.contains("may refuse its shape"), "{shown}");
}

#[tokio::test]
async fn a_draft_that_failed_posted_nothing_and_a_lost_post_is_unknown() {
    for (answers, expected, sent) in [
        (vec![], ActionState::Failed, 1),
        (vec![json!({"note": "no ID"})], ActionState::Failed, 1),
        (vec![json!({"id": "55"})], ActionState::Unknown, 2),
        (vec![json!({"id": "55"}), json!({})], ActionState::Unknown, 2),
    ] {
        let test = world([posts(), instagram_account()].into_iter().chain(answers)).await;
        let arguments = json!({"post_number": 1});
        let proposed = propose(&test, "post_instagram_story", arguments).await.unwrap();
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
    for (tool, arguments, answer) in [
        ("post_to_linkedin", json!({"text": " "}), None),
        ("post_to_linkedin", json!({"text": "a".repeat(3001)}), None),
        ("post_to_linkedin", json!({"text": "(".repeat(1501)}), None),
        // Dobby does not know as whom it would post.
        ("post_to_linkedin", json!({"text": "Hi"}), Some(json!({"sub": "a b"}))),
    ] {
        let test = world(answer).await;
        assert!(propose(&test, tool, arguments).await.is_err(), "{tool}");
        assert_eq!(changes(&test), 0);
    }
    let test = world([]).await;
    // The officers would believe that it is part of the post.
    let file = attached(&test, jpeg(4));
    let refused = ask(&test, "post_to_linkedin", json!({"text": "Hi"}), vec![file]).await;
    assert!(refused.unwrap_err().user_text().contains("only text on LinkedIn"));
    assert_eq!((calls(&test).len(), test.discord.edit(|state| state.sent.len())), (0, 0));
    let member = TestApp::caller(AccessLevel::Member);
    let refused = test.app.propose("post_to_linkedin", member, json!({"text": "Hi"})).await;
    assert_eq!(refused.unwrap_err().kind(), ErrorKind::NotAllowed);
}

fn option(name: &str, value: CommandOptionValue) -> CommandDataOption {
    CommandDataOption { name: name.into(), value }
}

/// Uses a slash command in a channel. Returns the reply.
async fn command(
    test: &TestApp,
    (name, part): (&str, &str),
    options: Vec<CommandDataOption>,
    roles: &[RoleId],
) -> String {
    let file = json!({
        "id": "77", "filename": "synthetic.jpg", "content_type": "image/jpeg", "size": 15,
        "url": "https://cdn.discordapp.com/synthetic.jpg", "ephemeral": true,
        "proxy_url": "https://media.discordapp.net/synthetic.jpg",
    });
    let request = Request {
        user: REQUESTER,
        roles: Some(roles.iter().copied().collect()),
        channel: TestApp::CHANNEL,
        parent: None,
        guild: Some(GuildId::new(9)),
        kind: RequestKind::Command {
            name: name.into(),
            options: vec![option(part, CommandOptionValue::SubCommand(options))],
            resolved: Some(serde_json::from_value(json!({"attachments": {"77": file}})).unwrap()),
        },
    };
    match test.app.plan(request).await {
        Plan::Reply(_, run) => match run.run(&test.app).await {
            Answer::Message(message) | Answer::Private(message) => message.text(),
            Answer::Handled => panic!(),
        },
        Plan::Refuse(message) => message.text(),
        Plan::Ask(_) | Plan::Update(_) => panic!(),
    }
}

#[tokio::test]
async fn commands_make_the_same_cards() {
    let officer = &[TestApp::OFFICER_ROLE];
    let text = |text: &str| CommandOptionValue::String(text.into());
    let picture = || option("picture", CommandOptionValue::Attachment(Id::new(77)));
    let linkedin = json!({"sub": "a1B2", "name": "Example Club"});
    for (name, options, answers, on_card) in [
        (
            ("instagram", "post"),
            vec![picture(), option("caption", text("Picnic!"))],
            vec![instagram_account()],
            "Picnic!",
        ),
        (("instagram", "story"), vec![picture()], vec![instagram_account()], "this story"),
        (
            ("instagram", "story"),
            vec![option("post", CommandOptionValue::Integer(1))],
            vec![posts(), instagram_account()],
            "https://www.instagram.com/p/abc/",
        ),
        (("linkedin", "post"), vec![option("text", text("Hello"))], vec![linkedin], "Hello"),
    ] {
        let test = world(answers).await;
        attached(&test, jpeg(4));
        let refused = command(&test, name, options.clone(), &[]).await;
        assert!(refused.contains("don't have access"), "{refused}");
        assert_eq!(test.discord.edit(|state| state.sent.len()), 0);

        let has_picture = options.iter().any(|option| option.name == "picture");
        command(&test, name, options, officer).await;
        let (texts, last) = test.discord.edit(|state| {
            let texts: String = state.sent.iter().map(|sent| sent.message.text()).collect();
            (texts, state.sent.last().unwrap().message.clone())
        });
        assert!(texts.contains(on_card), "{name:?}: {texts}");
        assert_eq!(!last.files().is_empty(), has_picture, "{name:?}");
        assert!(!last.buttons().is_empty());
        assert_eq!(changes(&test), 0);
    }
    let test = world([posts()]).await;
    let list = command(&test, ("instagram", "posts"), vec![], officer).await;
    assert!(list.contains("1. Picnic!"), "{list}");
}
