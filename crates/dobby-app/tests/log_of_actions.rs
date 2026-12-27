//! The log of actions says who did what and when, and never what it was about.
#![allow(clippy::unwrap_used, clippy::panic)]

use dobby_app::memory;
use dobby_core::{
    access::AccessLevel,
    action::{ActionOutcome, ApprovalRule, NewAction, Parameters},
    ids::{ChannelId, GuildId, UserId},
    ports::discord::{ChannelInfo, DiscordEvent, MessageRef},
};
use dobby_store::{
    Approval, Setting,
    tasks::{NewTask, TaskKey},
};
use dobby_testkit::TestApp;
use jiff::SignedDuration;
use serde_json::json;
use std::collections::BTreeSet;

const ROBIN: UserId = UserId::new(2);
const NOTE: Setting<String> = Setting::new("synthetic.note");
/// In everything that people wrote, and in every name.
const WORD: &str = "zanzibar";

/// Everything that Dobby logs, each with the word in it.
async fn do_everything(test: &TestApp) {
    let (app, store, sam) = (&test.app, &test.app.services.store, TestApp::OFFICER);
    let today = "2026-12-26".parse().unwrap();
    test.discord.edit(|state| {
        let info = ChannelInfo { id: TestApp::CHANNEL, name: WORD.into(), category: None };
        state.channels.push(info);
    });
    memory::turn_on(app, GuildId::new(9), TestApp::CHANNEL, sam).await.unwrap();
    app.receive(DiscordEvent::Posted(TestApp::posted(1, WORD))).await;
    memory::turn_off(app, TestApp::CHANNEL, sam).await.unwrap();
    store.settings().set(&NOTE, &WORD.into(), Some(sam), app.now()).await.unwrap();

    let add = async |owner| -> TaskKey {
        let task = NewTask {
            title: WORD.into(),
            by: sam,
            owner,
            due: Some(today),
            event: None,
            place: None,
            meeting: None,
            sources: vec![],
            remembered_since: None,
        };
        store.tasks().add(task, today, app.now()).await.unwrap().unwrap()
    };
    let (own, offered, declined) = (add(sam).await, add(ROBIN).await, add(ROBIN).await);
    store.tasks().hand_over(own, sam, ROBIN, app.now()).await.unwrap();
    store.tasks().answer(offered, ROBIN, true, today, app.now()).await.unwrap();
    store.tasks().answer(declined, ROBIN, false, today, app.now()).await.unwrap();
    store.tasks().finish(offered, ROBIN, app.now()).await.unwrap();
    store.tasks().remove(own.id, sam, app.now()).await.unwrap();

    let actions = store.actions();
    let propose = async || {
        let action = NewAction {
            requester: sam,
            tool: "post".into(),
            target: format!("channel:{WORD}"),
            parameters: Parameters::new(&json!({"text": WORD})),
            approval: ApprovalRule::Requester,
            files: 0,
            expires_at: app.now() + SignedDuration::from_hours(24),
        };
        actions.propose(action, app.now()).await.unwrap()
    };
    let approved = propose().await;
    let level = AccessLevel::Officer;
    let approval = actions.approve(approved.id, approved.nonce, sam, level, app.now()).await;
    let Approval::Claimed(claimed) = approval.unwrap() else { panic!() };
    let id = Some(WORD.to_owned());
    actions.finish(claimed, ActionOutcome::Done, id, app.now()).await.unwrap();
    let skipped = propose().await;
    actions.cancel(skipped.id, skipped.nonce, sam, app.now()).await.unwrap();
    let late = propose().await;
    let at = MessageRef { channel: ChannelId::new(7), ..TestApp::posted(9, "").at };
    actions.sent(late.id, at).await.unwrap();
    actions.expire(app.now() + SignedDuration::from_hours(25)).await.unwrap();
}

#[tokio::test]
async fn it_has_ids_and_settings_names_and_no_words() {
    let test = TestApp::new(&memory::features()).await;
    do_everything(&test).await;
    let log = test.app.services.store.audit().latest(100).await.unwrap();
    let logged: BTreeSet<&str> = log.iter().map(|entry| &*entry.action).collect();
    // A new kind has no room for words either: see `audit::insert`.
    let expected = [
        "action.approve",
        "action.cancel",
        "action.close",
        "action.execute",
        "action.propose",
        "memory.off",
        "memory.on",
        "setting.change",
        "task.accept",
        "task.add",
        "task.decline",
        "task.done",
        "task.hand_over",
        "task.remove",
    ];
    assert_eq!(logged, expected.into());
    let is_name = |text: &str| text.chars().all(|c| c.is_ascii_lowercase() || "._".contains(c));
    for entry in &log {
        assert!(!format!("{entry:?}").contains(WORD), "{entry:?}");
        // Whatever it is about, there is no room for words.
        let is_plain = match entry.subject.split_once(':') {
            Some((kind, id)) => is_name(kind) && id.parse::<u64>().is_ok(),
            None => entry.action == "setting.change" && is_name(&entry.subject),
        };
        assert!(is_plain && is_name(&entry.outcome), "{entry:?}");
    }
}
