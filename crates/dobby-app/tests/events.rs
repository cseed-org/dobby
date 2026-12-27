//! Messages from Discord: who answers, who listens, and what happens when a listener fails.
#![allow(clippy::unwrap_used)]

use async_trait::async_trait;
use dobby_app::{
    App, Feature, Registry,
    conversation::{
        Conversation, ConversationCall, ConversationHandler, ConversationSpec, OpenConversation,
    },
    feature::EventListener,
    jobs::{JobRunner, Runner},
};
use dobby_core::{
    ErrorKind, Result,
    access::AccessLevel,
    ids::{MessageId, UserId},
    output::Message,
    ports::discord::{DiscordEvent, MessageRef, PostedMessage},
};
use dobby_testkit::TestApp;
use jiff::SignedDuration;
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

/// Answers with its name: every chat, or only messages with "form" in them.
struct Talker(&'static str, bool);

impl Feature for Talker {
    fn name(&self) -> &'static str {
        self.0
    }

    fn conversation(&self) -> Option<ConversationSpec> {
        let talker = Box::new(Talker(self.0, self.1));
        let handler = if self.1 {
            ConversationHandler::Chat(talker)
        } else {
            ConversationHandler::Open(talker)
        };
        Some(ConversationSpec { access: AccessLevel::Officer, handler })
    }
}

#[async_trait]
impl Conversation for Talker {
    async fn run(&self, _: &App, _: ConversationCall) -> Result<Option<Message>> {
        Ok(Some(Message::new(self.0)))
    }
}

#[async_trait]
impl OpenConversation for Talker {
    async fn owns(&self, _: &App, message: &PostedMessage) -> Result<bool> {
        Ok(message.content.expose().contains("form"))
    }
}

/// What one message gets back.
async fn answers(test: &TestApp, message: PostedMessage) -> Vec<String> {
    let before = test.messages_sent();
    if let Some(answering) = test.app.receive(DiscordEvent::Posted(message)).await {
        answering.await.unwrap();
    }
    test.discord.edit(|state| state.sent[before..].iter().map(|sent| sent.message.text()).collect())
}

#[tokio::test]
async fn exactly_one_feature_answers_a_message() {
    // The chat comes first, and still answers only what nobody else does.
    let features: [Box<dyn Feature>; 3] = [
        Box::new(Talker("chat", true)),
        Box::new(Talker("requests", false)),
        Box::new(Talker("relay", false)),
    ];
    let test = TestApp::new(&features).await;
    let posted = |text| TestApp::posted(1, text);
    let dm = |text| PostedMessage { guild: None, author_roles: None, ..posted(text) };
    let mention = |text| PostedMessage { mentions_dobby: true, ..posted(text) };
    assert_eq!(answers(&test, posted("hello all")).await, [""; 0]);
    assert_eq!(answers(&test, mention("hello")).await, ["chat"]);
    assert_eq!(answers(&test, dm("hello")).await, ["chat"]);
    assert_eq!(answers(&test, dm("my form")).await, ["requests"]);
    assert_eq!(answers(&test, posted("my form")).await, ["requests"]);
    let by_bot = PostedMessage { author_is_bot: true, ..mention("form") };
    assert_eq!(answers(&test, by_bot).await, [""; 0]);

    let stranger = |message| PostedMessage {
        author: UserId::new(2),
        author_roles: Some([].into()),
        ..message
    };
    let refusal = ["You don't have access to that."];
    assert_eq!(answers(&test, stranger(mention("hello"))).await, refusal);
    assert_eq!(answers(&test, stranger(posted("form"))).await, [""; 0], "nobody asked Dobby");
}

#[test]
fn only_one_feature_can_have_every_chat() {
    let two: [Box<dyn Feature>; 2] = [Box::new(Talker("a", true)), Box::new(Talker("b", true))];
    assert!(Registry::new(&two).is_err());
}

/// Notes what it hears, and fails as often as told.
#[derive(Clone, Default)]
struct Memory(Arc<Mutex<(Vec<String>, u32)>>);

impl Feature for Memory {
    fn name(&self) -> &'static str {
        "memory"
    }

    fn listener(&self) -> Option<Box<dyn EventListener>> {
        Some(Box::new(self.clone()))
    }
}

#[async_trait]
impl EventListener for Memory {
    async fn hear(&self, _: &App, event: &DiscordEvent) -> Result<()> {
        let mut state = self.0.lock().unwrap();
        if state.1 > 0 {
            state.1 -= 1;
            return Err(ErrorKind::Internal.into());
        }
        state.0.push(match event {
            DiscordEvent::Edited(message) => format!("edited: {}", message.content.expose()),
            DiscordEvent::Deleted { messages, .. } => format!("deleted: {}", messages.len()),
            DiscordEvent::ChannelDeleted { .. } => "channel deleted".into(),
            DiscordEvent::Posted(_) | DiscordEvent::Reconnected => "other".into(),
        });
        Ok(())
    }
}

#[tokio::test]
async fn a_change_that_a_listener_missed_is_heard_again() {
    let memory = Memory::default();
    let test = TestApp::new(&[Box::new(memory.clone())]).await;
    let runner = JobRunner::new(Runner::Everyday, Duration::ZERO).unwrap();
    let heard = || std::mem::take(&mut memory.0.lock().unwrap().0);
    let at = |id| MessageRef { channel: TestApp::CHANNEL, message: MessageId::new(id) };
    // Discord still has the first message, with newer text; the second is gone by now.
    test.discord.edit(|state| state.posted.push(TestApp::posted(1, "newest")));

    let deleted = DiscordEvent::Deleted {
        channel: TestApp::CHANNEL,
        messages: vec![at(3).message, at(4).message],
    };
    for (event, later) in [
        (DiscordEvent::Edited(TestApp::posted(1, "old")), vec!["edited: newest"]),
        (DiscordEvent::Edited(TestApp::posted(2, "old")), vec!["deleted: 1"]),
        (deleted, vec!["deleted: 1", "deleted: 1"]),
        (DiscordEvent::ChannelDeleted { channel: TestApp::CHANNEL }, vec!["channel deleted"]),
    ] {
        memory.0.lock().unwrap().1 = 1;
        assert!(test.app.receive(event.clone()).await.is_none());
        assert!(heard().is_empty());
        runner.tick(&test.app).await.unwrap();
        assert!(heard().is_empty(), "it waits a minute");
        test.clock.advance(SignedDuration::from_mins(1));
        runner.tick(&test.app).await.unwrap();
        assert_eq!(heard(), later);
        test.clock.advance(SignedDuration::from_hours(2));
        runner.tick(&test.app).await.unwrap();
        assert!(heard().is_empty(), "handled once is enough");
        // Without a failure it is heard at once, and only then.
        test.app.receive(event).await;
        assert_eq!(heard().len(), 1);
        test.clock.advance(SignedDuration::from_hours(2));
        runner.tick(&test.app).await.unwrap();
        assert!(heard().is_empty());
    }
}
