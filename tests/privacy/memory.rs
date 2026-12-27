//! Dobby remembers only what it may, and forgets when people delete.

use dobby_app::{
    jobs::{JobRunner, Runner},
    memory,
};
use dobby_core::{
    ids::{ChannelId, GuildId, MessageId},
    ports::discord::{ChannelInfo, DiscordEvent, MessageRef, PostedMessage},
};
use dobby_testkit::TestApp;
use jiff::SignedDuration;
use std::time::Duration;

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
