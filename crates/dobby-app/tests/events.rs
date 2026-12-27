//! Messages from Discord: who answers, who listens, and what happens when a listener fails.
#![allow(clippy::unwrap_used)]

use async_trait::async_trait;
use dobby_app::{
    App, Feature, Registry,
    app::ACCESS_POLICY,
    conversation::{
        Conversation, ConversationCall, ConversationHandler, ConversationSpec, OpenConversation,
    },
    events::changes,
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
use dobby_store::{MessageChange, Setting};
use dobby_testkit::TestApp;
use jiff::SignedDuration;
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::Barrier;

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

#[tokio::test]
async fn a_writer_hears_that_their_message_was_not_handled_when_access_cannot_be_checked() {
    let features: [Box<dyn Feature>; 2] =
        [Box::new(Talker("chat", true)), Box::new(Talker("relay", false))];
    let test = TestApp::new(&features).await;
    let posted = |text| PostedMessage { author_roles: None, ..TestApp::posted(1, text) };
    // Nobody addressed Dobby, but the thread is the relay's.
    test.discord.fail_next(ErrorKind::Unavailable);
    let told = answers(&test, posted("my form")).await;
    assert!(told.len() == 1 && told[0].contains("did nothing with your message"), "{told:?}");
    assert_eq!(answers(&test, posted("my form")).await, ["relay"], "it works again");

    // The settings can't be read, so the roles that came with the message don't help.
    let broken: Setting<String> = Setting::new(ACCESS_POLICY.key);
    let settings = test.app.services.store.settings();
    settings.set(&broken, &"not a policy".to_owned(), None, test.app.now()).await.unwrap();
    let told = answers(&test, TestApp::posted(2, "my form")).await;
    assert!(told.len() == 1 && told[0].contains("did nothing with your message"), "{told:?}");
    assert_eq!(answers(&test, TestApp::posted(3, "hello all")).await, [""; 0], "not for Dobby");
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
            DiscordEvent::Posted(_) => "posted".into(),
            DiscordEvent::Reconnected => "compare".into(),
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

/// Fails at the first edit, and handles the next only when a deletion was heard or a second passed.
#[derive(Clone, Default)]
struct SlowMemory(Arc<Mutex<(Vec<&'static str>, bool)>>, Arc<tokio::sync::Notify>);

impl Feature for SlowMemory {
    fn name(&self) -> &'static str {
        "memory"
    }

    fn listener(&self) -> Option<Box<dyn EventListener>> {
        Some(Box::new(self.clone()))
    }
}

#[async_trait]
impl EventListener for SlowMemory {
    async fn hear(&self, _: &App, event: &DiscordEvent) -> Result<()> {
        match event {
            DiscordEvent::Edited(_) => {
                if !std::mem::replace(&mut self.0.lock().unwrap().1, true) {
                    return Err(ErrorKind::Internal.into());
                }
                let _ = tokio::time::timeout(Duration::from_secs(1), self.1.notified()).await;
                self.0.lock().unwrap().0.push("stored the edited text");
            }
            DiscordEvent::Deleted { .. } => {
                self.0.lock().unwrap().0.push("removed the message");
                self.1.notify_one();
            }
            _ => {}
        }
        Ok(())
    }
}

#[tokio::test]
async fn a_retry_does_not_overlap_a_newer_event() {
    let memory = SlowMemory::default();
    let test = TestApp::new(&[Box::new(memory.clone())]).await;
    let posted = TestApp::posted(1, "text");
    test.discord.edit(|state| state.posted.push(posted.clone()));
    let at = posted.at;
    test.app.receive(DiscordEvent::Edited(posted)).await;
    test.clock.advance(SignedDuration::from_mins(1));
    let runner = JobRunner::new(Runner::Everyday, Duration::ZERO).unwrap();
    let newer = async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        let deleted = DiscordEvent::Deleted { channel: at.channel, messages: vec![at.message] };
        test.app.receive(deleted).await;
    };
    let (ticked, ()) = tokio::join!(runner.tick(&test.app), newer);
    ticked.unwrap();
    assert_eq!(memory.0.lock().unwrap().0, ["stored the edited text", "removed the message"]);
    let later = test.app.now() + SignedDuration::from_hours(9);
    assert_eq!(test.app.services.store.changes().retry(later).await.unwrap(), None);
}

#[tokio::test]
async fn a_round_of_retries_ends_at_the_first_failure() {
    let memory = Memory::default();
    let test = TestApp::new(&[Box::new(memory.clone())]).await;
    let messages = (1..=3).map(MessageId::new).collect();
    memory.0.lock().unwrap().1 = 2;
    test.app.receive(DiscordEvent::Deleted { channel: TestApp::CHANNEL, messages }).await;
    test.clock.advance(SignedDuration::from_mins(1));
    let runner = JobRunner::new(Runner::Everyday, Duration::ZERO).unwrap();
    runner.tick(&test.app).await.unwrap();
    assert!(memory.0.lock().unwrap().0.is_empty(), "the others wait for the next round");
    runner.tick(&test.app).await.unwrap();
    assert_eq!(memory.0.lock().unwrap().0.len(), 2);
    test.clock.advance(SignedDuration::from_mins(1));
    runner.tick(&test.app).await.unwrap();
    assert_eq!(memory.0.lock().unwrap().0.len(), 3);
}

#[tokio::test]
async fn a_change_that_cannot_be_stored_is_tried_again_and_then_compared() {
    let memory = Memory::default();
    let test = TestApp::new(&[Box::new(memory.clone())]).await;
    let runner = JobRunner::new(Runner::Everyday, Duration::ZERO).unwrap();
    let heard = || std::mem::take(&mut memory.0.lock().unwrap().0);
    let deleted =
        || DiscordEvent::Deleted { channel: TestApp::CHANNEL, messages: vec![MessageId::new(1)] };
    let store = &test.app.services.store;
    // The pauses between the tries pass at once.
    tokio::time::pause();

    // The disk is full for a moment: the change is listed after all, and so it is heard later.
    store.fail_writes(2);
    memory.0.lock().unwrap().1 = 1;
    test.app.receive(deleted()).await;
    test.clock.advance(SignedDuration::from_mins(1));
    runner.tick(&test.app).await.unwrap();
    assert_eq!(heard(), ["deleted: 1"]);

    // It stays full: listed nowhere, so everything is compared, again until that works.
    store.fail_writes(3);
    memory.0.lock().unwrap().1 = 2;
    test.app.receive(deleted()).await;
    runner.tick(&test.app).await.unwrap();
    test.clock.advance(SignedDuration::from_mins(1));
    runner.tick(&test.app).await.unwrap();
    assert!(heard().is_empty());
    for expected in [&["compare"][..], &[]] {
        test.clock.advance(SignedDuration::from_mins(1));
        runner.tick(&test.app).await.unwrap();
        assert_eq!(heard(), expected);
    }

    // Heard at once although it was not listed: nothing is left to do.
    store.fail_writes(3);
    test.app.receive(deleted()).await;
    assert_eq!(heard(), ["deleted: 1"]);
    test.clock.advance(SignedDuration::from_mins(1));
    runner.tick(&test.app).await.unwrap();
    assert!(heard().is_empty());
}

#[tokio::test]
async fn a_reconnection_that_a_listener_missed_is_heard_again() {
    let memory = Memory::default();
    let test = TestApp::new(&[Box::new(memory.clone())]).await;
    memory.0.lock().unwrap().1 = 1;
    test.app.receive(DiscordEvent::Reconnected).await;
    test.clock.advance(SignedDuration::from_mins(1));
    let runner = JobRunner::new(Runner::Everyday, Duration::ZERO).unwrap();
    runner.tick(&test.app).await.unwrap();
    assert_eq!(memory.0.lock().unwrap().0, ["compare"]);
}

/// An edit that the listener missed, whose next read waits for the test.
async fn missed_edit(memory: &Memory) -> (TestApp, MessageRef, Arc<Barrier>) {
    let test = TestApp::new(&[Box::new(memory.clone())]).await;
    let posted = TestApp::posted(1, "old text");
    let (at, hold) = (posted.at, Arc::new(Barrier::new(2)));
    test.discord.edit(|state| {
        state.posted.push(posted.clone());
        state.hold_next_read = Some(Arc::clone(&hold));
    });
    memory.0.lock().unwrap().1 = 1;
    test.app.receive(DiscordEvent::Edited(posted)).await;
    test.clock.advance(SignedDuration::from_mins(1));
    (test, at, hold)
}

#[tokio::test]
async fn a_deletion_waits_for_a_retry_that_already_read_the_message() {
    let memory = Memory::default();
    let (test, at, hold) = missed_edit(&memory).await;
    let runner = JobRunner::new(Runner::Everyday, Duration::ZERO).unwrap();
    let newer = async {
        hold.wait().await;
        let deleted = DiscordEvent::Deleted { channel: at.channel, messages: vec![at.message] };
        let deletion = test.app.receive(deleted);
        tokio::pin!(deletion);
        let early = tokio::time::timeout(Duration::from_millis(300), &mut deletion).await;
        assert!(early.is_err(), "the deletion overtook the older text");
        hold.wait().await;
        deletion.await;
    };
    let (ticked, ()) = tokio::join!(runner.tick(&test.app), newer);
    ticked.unwrap();
    assert_eq!(memory.0.lock().unwrap().0, ["edited: old text", "deleted: 1"]);
}

#[tokio::test]
async fn a_read_that_never_ends_does_not_hold_up_everything() {
    let memory = Memory::default();
    let (test, _, hold) = missed_edit(&memory).await;
    let runner = JobRunner::new(Runner::Everyday, Duration::ZERO).unwrap();
    let wait = async {
        hold.wait().await;
        // Only the read is under way, so its time passes at once.
        tokio::time::pause();
        tokio::time::sleep(Duration::from_secs(11)).await;
        tokio::time::resume();
    };
    let both = async { tokio::join!(runner.tick(&test.app), wait).0 };
    tokio::time::timeout(Duration::from_secs(30), both).await.unwrap().unwrap();
    test.app.receive(DiscordEvent::Posted(TestApp::posted(2, "next"))).await;
    assert_eq!(memory.0.lock().unwrap().0, ["posted"]);
}

#[tokio::test]
async fn a_posted_message_that_a_listener_missed_leads_to_a_comparison() {
    let memory = Memory::default();
    let test = TestApp::new(&[Box::new(memory.clone())]).await;
    let runner = JobRunner::new(Runner::Everyday, Duration::ZERO).unwrap();
    // The second failure, 40 seconds later, doesn't put the comparison off.
    for id in [1, 2] {
        memory.0.lock().unwrap().1 = 1;
        test.app.receive(DiscordEvent::Posted(TestApp::posted(id, "text"))).await;
        runner.tick(&test.app).await.unwrap();
        assert!(memory.0.lock().unwrap().0.is_empty());
        test.clock.advance(SignedDuration::from_secs(40));
    }
    for _ in 0..2 {
        runner.tick(&test.app).await.unwrap();
        assert_eq!(memory.0.lock().unwrap().0, ["compare"], "once");
    }
}

/// Panics at every edit.
struct Broken;

impl Feature for Broken {
    fn name(&self) -> &'static str {
        "broken"
    }

    fn listener(&self) -> Option<Box<dyn EventListener>> {
        Some(Box::new(Self))
    }
}

#[async_trait]
impl EventListener for Broken {
    async fn hear(&self, _: &App, event: &DiscordEvent) -> Result<()> {
        assert!(!matches!(event, DiscordEvent::Edited(_)), "synthetic");
        Ok(())
    }
}

#[tokio::test]
async fn a_retry_that_breaks_a_listener_leaves_the_runner_and_the_others_alone() {
    let memory = Memory::default();
    let test = TestApp::new(&[Box::new(Broken), Box::new(memory.clone())]).await;
    let posted = TestApp::posted(1, "text");
    test.discord.edit(|state| state.posted.push(posted.clone()));
    test.app.receive(DiscordEvent::Edited(posted)).await;
    test.clock.advance(SignedDuration::from_mins(1));
    let runner = JobRunner::new(Runner::Everyday, Duration::ZERO).unwrap();
    runner.tick(&test.app).await.unwrap();
    assert_eq!(memory.0.lock().unwrap().0, ["edited: text", "edited: text"]);
}

#[tokio::test]
async fn what_the_connection_could_not_look_up_is_caught_up_without_a_flood() {
    let memory = Memory::default();
    let test = TestApp::new(&[Box::new(memory.clone())]).await;
    let runner = JobRunner::new(Runner::Everyday, Duration::ZERO).unwrap();
    let heard = || std::mem::take(&mut memory.0.lock().unwrap().0);
    // An edit is read again later, with everything known about it.
    let posted = TestApp::posted(1, "newest");
    test.discord.edit(|state| state.posted.push(posted.clone()));
    test.app.try_later(test.app.hide(vec![MessageChange::Edited(posted.at)])).await;
    runner.tick(&test.app).await.unwrap();
    assert!(heard().is_empty());
    test.clock.advance(SignedDuration::from_mins(1));
    runner.tick(&test.app).await.unwrap();
    assert_eq!(heard(), ["edited: newest"]);
    // Many missed messages lead to one comparison.
    for _ in 0..5 {
        test.app.compare_soon().await;
    }
    test.clock.advance(SignedDuration::from_mins(1));
    runner.tick(&test.app).await.unwrap();
    runner.tick(&test.app).await.unwrap();
    assert_eq!(heard(), ["compare"]);
}

#[tokio::test]
async fn nobody_answers_what_discord_wrote_itself() {
    let test = TestApp::new(&[Box::new(Talker("chat", true))]).await;
    let joined = PostedMessage { is_system: true, mentions_dobby: true, ..TestApp::posted(1, "") };
    assert_eq!(answers(&test, joined).await, [""; 0]);
}

#[tokio::test]
async fn a_deletion_is_hidden_while_earlier_events_wait_and_heard_in_its_turn() {
    let memory = Memory::default();
    let test = TestApp::new(&[Box::new(memory.clone())]).await;
    let runner = JobRunner::new(Runner::Everyday, Duration::ZERO).unwrap();
    let posted = TestApp::posted(1, "text");
    let deleted =
        DiscordEvent::Deleted { channel: posted.at.channel, messages: vec![posted.at.message] };
    // The deletion arrived, but its message still waits to be heard.
    let hiding = test.app.hide(changes(&deleted));
    let store = &test.app.services.store;
    let listed = async {
        let later = test.app.now() + SignedDuration::from_mins(1);
        while store.changes().retry(later).await.unwrap().is_none() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(20), listed).await.unwrap();
    // Even an hour later no retry overtakes the message.
    test.clock.advance(SignedDuration::from_hours(1));
    runner.tick(&test.app).await.unwrap();
    test.app.receive(DiscordEvent::Posted(posted)).await;
    assert_eq!(memory.0.lock().unwrap().0, ["posted"]);
    test.app.receive_hidden(deleted, hiding).await;
    assert_eq!(memory.0.lock().unwrap().0, ["posted", "deleted: 1"]);
    test.clock.advance(SignedDuration::from_hours(2));
    runner.tick(&test.app).await.unwrap();
    assert_eq!(memory.0.lock().unwrap().0.len(), 2, "it was handled");
}
