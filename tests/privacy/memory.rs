//! Dobby remembers only what it may, and forgets when people delete.

use async_trait::async_trait;
use dobby_app::{
    App, Caller, Registry, Services,
    command::Answer,
    jobs::{JobRunner, Runner},
    memory,
    router::{Plan, Request, RequestKind},
};
use dobby_core::{
    Result,
    access::AccessLevel,
    ids::{ChannelId, GuildId, MessageId, UserId},
    output::Visibility,
    ports::{
        discord::{ChannelInfo, DiscordEvent, MessageRef, PostedMessage},
        model::{Model, ModelReply, ModelRequest},
    },
    visibility::{ChannelAccess, Place},
};
use dobby_store::{DecisionStatus, Fingerprint, NewClaim, NewDecision, NewTopic};
use dobby_testkit::TestApp;
use jiff::SignedDuration;
use serde_json::json;
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use twilight_model::{
    application::interaction::application_command::{CommandDataOption, CommandOptionValue},
    id::Id,
};

const WORDS: &str = "zanzibar";

async fn world() -> TestApp {
    let test = TestApp::new(&memory::features()).await;
    test.discord.edit(|state| {
        let info = ChannelInfo { id: TestApp::CHANNEL, name: "general".into(), category: None };
        state.channels.push(info);
    });
    memory::turn_on(&test.app, GuildId::new(9), TestApp::CHANNEL, TestApp::OFFICER).await.unwrap();
    test
}

async fn stored(test: &TestApp, channel: ChannelId) -> usize {
    let messages = test.app.services.store.messages();
    messages.known(channel, MessageId::new(0), 100).await.unwrap().len()
}

#[tokio::test]
async fn nothing_is_kept_from_a_channel_nobody_chose_or_from_a_dm() {
    let test = world().await;
    let elsewhere = ChannelId::new(8);
    let at = MessageRef { channel: elsewhere, message: MessageId::new(1) };
    let posted = PostedMessage { at, ..TestApp::posted(1, WORDS) };
    let dm = PostedMessage { guild: None, author_roles: None, ..posted.clone() };
    for message in [posted, dm] {
        test.app.receive(DiscordEvent::Posted(message.clone())).await;
        test.app.receive(DiscordEvent::Edited(message)).await;
    }
    test.app.receive(DiscordEvent::Posted(TestApp::posted(2, WORDS))).await;
    assert_eq!(stored(&test, elsewhere).await, 0);
    assert_eq!(stored(&test, TestApp::CHANNEL).await, 1, "the chosen one works");
}

#[tokio::test]
async fn a_deleted_message_stays_gone_whatever_arrives_late() {
    let test = world().await;
    let message = TestApp::posted(1, WORDS);
    test.app.receive(DiscordEvent::Posted(message.clone())).await;
    let gone =
        DiscordEvent::Deleted { channel: TestApp::CHANNEL, messages: vec![message.at.message] };
    test.app.receive(gone).await;
    assert_eq!(stored(&test, TestApp::CHANNEL).await, 0);
    let late = PostedMessage { edited_at: Some(test.app.now()), ..message.clone() };
    test.app.receive(DiscordEvent::Edited(late)).await;
    test.app.receive(DiscordEvent::Posted(message)).await;
    let runners = [Runner::Everyday, Runner::Reading];
    let runners = runners.map(|one| JobRunner::new(one, Duration::ZERO).unwrap());
    for _ in 0..3 {
        for runner in &runners {
            while runner.tick(&test.app).await.unwrap() {}
        }
        test.clock.advance(SignedDuration::from_hours(1));
    }
    assert_eq!(stored(&test, TestApp::CHANNEL).await, 0);
}

/// The board's channel is remembered and the officer can't see it, or the summary of it.
async fn with_a_hidden_channel() -> TestApp {
    let test = world().await;
    test.discord.edit(|state| {
        state.channels.push(ChannelInfo { id: BOARD, name: "board".into(), category: None });
        state.access.insert((TestApp::OFFICER, TestApp::CHANNEL), OPEN);
        state.access.insert((READER, BOARD), OPEN);
    });
    memory::turn_on(&test.app, GuildId::new(9), BOARD, READER).await.unwrap();
    let store = &test.app.services.store;
    let mut read = Vec::new();
    for (id, text) in [(11, "The zanzibar budget is 900 dollars"), (12, "zanzibar again")] {
        let at = MessageRef { channel: BOARD, message: MessageId::new(id) };
        let message = PostedMessage { at, ..TestApp::posted(id, text) };
        read.push((at.message, Fingerprint::of(&message)));
        test.app.receive(DiscordEvent::Posted(message)).await;
    }
    let sources = vec![MessageId::new(11)];
    let decision = NewDecision {
        subject: "zanzibar budget".into(),
        value: "900 dollars".into(),
        status: DecisionStatus::Decided,
        sources: sources.clone(),
    };
    let topic = NewTopic {
        title: "zanzibar".into(),
        claims: vec![NewClaim { text: "The zanzibar budget is 900.".into(), sources }],
        decisions: vec![decision],
    };
    read.truncate(1);
    let later = test.app.now() + SignedDuration::from_hours(1);
    let quiet = store.messages().to_summarize(later, later, later).await.unwrap()[0];
    assert_eq!(quiet.channel, BOARD);
    store.topics().add(quiet, read, vec![topic], test.app.now()).await.unwrap().unwrap();
    test
}

const BOARD: ChannelId = ChannelId::new(8);
const READER: UserId = UserId::new(3);
const OPEN: ChannelAccess =
    ChannelAccess { view_channel: true, read_message_history: true, place: Place::Channel };

async fn reply(test: &TestApp, name: &str, options: Vec<(&str, CommandOptionValue)>) -> String {
    let options = options
        .into_iter()
        .map(|(name, value)| CommandDataOption { name: name.into(), value })
        .collect();
    let request = Request {
        user: TestApp::OFFICER,
        roles: Some([TestApp::OFFICER_ROLE].into()),
        channel: TestApp::CHANNEL,
        parent: None,
        guild: Some(GuildId::new(9)),
        kind: RequestKind::Command { name: name.into(), options, resolved: None },
    };
    let Plan::Reply(Visibility::Private, run) = test.app.plan(request).await else {
        panic!("the reply is not private")
    };
    let Answer::Message(message) = run.run(&test.app).await else { panic!() };
    message.text()
}

async fn ask(test: &TestApp, question: &str) -> String {
    reply(test, "ask", vec![("question", CommandOptionValue::String(question.into()))]).await
}

#[tokio::test]
async fn a_channel_the_asker_cannot_see_leaves_no_trace() {
    let test = with_a_hidden_channel().await;
    let channel = |id: u64| vec![("channel", CommandOptionValue::Channel(Id::new(id)))];
    // The same answers as for something that does not exist, so not even that shows.
    let hidden = ask(&test, "What is the zanzibar budget?").await;
    assert_eq!(hidden, ask(&test, "What is the unicorn budget?").await);
    let hidden = reply(&test, "catchup", channel(BOARD.get())).await;
    assert_eq!(hidden, reply(&test, "catchup", channel(404)).await);
    assert_eq!(hidden, reply(&test, "catchup", vec![]).await, "no count either");
    assert_eq!(test.model.edit(|state| state.requests.len()), 0, "the model saw none of it");

    // It was there all along.
    test.discord.edit(|state| state.access.insert((TestApp::OFFICER, BOARD), OPEN));
    assert!(ask(&test, "What is the zanzibar budget?").await.contains("900"));
    assert!(reply(&test, "catchup", vec![]).await.contains("zanzibar"));
}

#[tokio::test]
async fn an_answer_in_a_channel_uses_only_what_everyone_there_can_see() {
    let test = with_a_hidden_channel().await;
    let caller = |guild| Caller {
        user: READER,
        level: AccessLevel::Officer,
        channel: TestApp::CHANNEL,
        thread: None,
        parent: None,
        guild,
    };
    // Now both read the answer, and only one of them can see the board's channel.
    test.discord.edit(|state| state.access.insert((READER, TestApp::CHANNEL), OPEN));
    let question = json!({"question": "What is the zanzibar budget?"});
    let ask = async |guild| {
        let output = test.app.read_with_tool(memory::ASK_TOOL, caller(guild), question.clone());
        output.await.unwrap().message.text()
    };
    let public = ask(Some(GuildId::new(9))).await;
    assert!(public.starts_with("I don't know.") && public.contains("everyone here"), "{public}");
    assert_eq!(test.model.edit(|state| state.requests.len()), 0);
    assert!(ask(None).await.contains("900"), "alone in a DM they get it");
}

/// Answers like a model, but first something happens in Discord.
struct Meanwhile {
    test: Arc<TestApp>,
    event: Mutex<Option<DiscordEvent>>,
}

#[async_trait]
impl Model for Meanwhile {
    async fn complete(&self, request: &ModelRequest) -> Result<ModelReply> {
        let event = self.event.lock().unwrap().take();
        match event {
            Some(event) => drop(self.test.app.receive(event).await),
            None => self.test.discord.edit(|state| state.access.clear()),
        }
        self.test.model.complete(request).await
    }
}

#[tokio::test]
async fn what_is_deleted_or_hidden_while_the_model_writes_is_not_shown() {
    let id = MessageId::new(1);
    let gone = DiscordEvent::Deleted { channel: TestApp::CHANNEL, messages: vec![id] };
    let text = "The zanzibar party is on Friday";
    let edited = PostedMessage {
        edited_at: Some("2026-12-26T13:00:00Z".parse().unwrap()),
        ..TestApp::posted(1, "The zanzibar party is off")
    };
    for event in [Some(gone), Some(DiscordEvent::Edited(edited)), None] {
        for is_useful in [true, false] {
            let test = Arc::new(world().await);
            test.discord
                .edit(|state| state.access.insert((TestApp::OFFICER, TestApp::CHANNEL), OPEN));
            test.app.receive(DiscordEvent::Posted(TestApp::posted(1, text))).await;
            let quote = json!([{"source": 1, "quote": "party is on Friday"}]);
            let said = json!({"sentences": [{"text": "On Friday.", "sources": quote}]});
            test.model.will_say(if is_useful { said.to_string() } else { "nonsense".into() });
            let model = Meanwhile { test: test.clone(), event: Mutex::new(event.clone()) };
            let services = Services { model: Arc::new(model), ..test.app.services.clone() };
            let app = App::new(services, Registry::new(&memory::features()).unwrap());
            let caller = TestApp::caller(AccessLevel::Officer);
            let question = json!({"question": "When is the zanzibar party?"});
            match app.read_with_tool(memory::ASK_TOOL, caller, question).await {
                Ok(output) => assert!(!output.message.text().contains("Friday")),
                Err(error) => assert!(error.user_text().contains("changed while I was reading")),
            }
        }
    }
}

#[tokio::test]
async fn an_answer_rests_on_everything_the_model_read_not_only_on_what_it_cites() {
    let test = Arc::new(world().await);
    test.discord.edit(|state| state.access.insert((TestApp::OFFICER, TestApp::CHANNEL), OPEN));
    let place = "The zanzibar party will be held at the place of Dana, who has room for all of us";
    for (id, text) in [(1, "The zanzibar party is on Friday"), (2, place)] {
        test.app.receive(DiscordEvent::Posted(TestApp::posted(id, text))).await;
    }
    // The model mixes in the other message, and cites only the first.
    let quote = json!([{"source": 1, "quote": "party is on Friday"}]);
    let said = json!({"sentences": [{"text": "On Friday, at Dana's.", "sources": quote}]});
    let question = json!({"question": "When is the zanzibar party?"});
    let caller = TestApp::caller(AccessLevel::Officer);
    test.model.will_say(said.to_string());
    let output = test.app.read_with_tool(memory::ASK_TOOL, caller, question.clone()).await.unwrap();
    assert!(output.message.text().contains("Dana"), "while both are there");

    test.model.will_say(said.to_string());
    let messages = vec![MessageId::new(2)];
    let gone = DiscordEvent::Deleted { channel: TestApp::CHANNEL, messages };
    let model = Meanwhile { test: test.clone(), event: Mutex::new(Some(gone)) };
    let services = Services { model: Arc::new(model), ..test.app.services.clone() };
    let app = App::new(services, Registry::new(&memory::features()).unwrap());
    let error = app.read_with_tool(memory::ASK_TOOL, caller, question).await.unwrap_err();
    assert!(error.user_text().contains("changed while I was reading"));
}
