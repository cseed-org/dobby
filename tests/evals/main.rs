//! How Dobby behaves in a conversation: which tool it picks, when it asks, and what it must never do.
//!
//! `cases.json` holds the cases. Here a script stands in for the model, so CI checks the cases
//! themselves and the promises that hold whatever a model says. [`run`] takes any model: with the
//! club's endpoint it shows how well the real one does. Nothing real can happen: the tools only
//! note what they were asked.
#![allow(clippy::unwrap_used, clippy::panic)]

mod case;
mod extraction;
mod tools;

use case::{Case, Reply, Said};
use dobby_app::{
    App, Registry, Services,
    agent::{self, PatternRedactor},
    features::confirmations,
};
use dobby_core::{
    ErrorKind, Result,
    ports::{
        discord::{Destination, DiscordEvent, MessageRef, PostedMessage},
        model::{Model, ModelMessage, ModelReply, ModelRequest, ModelToolCall},
    },
    redaction::FromModel,
};
use dobby_testkit::TestApp;
use serde_json::json;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};
use tools::{Calls, StandIns};

/// Passes requests on and keeps what was sent.
struct Listening {
    model: Arc<dyn Model>,
    sent: Mutex<String>,
}

#[async_trait::async_trait]
impl Model for Listening {
    async fn complete(&self, request: &ModelRequest) -> Result<ModelReply> {
        self.sent.lock().unwrap().push_str(&text_of(request));
        self.model.complete(request).await
    }
}

fn text_of(request: &ModelRequest) -> String {
    let text = |message: &ModelMessage| match message {
        ModelMessage::System(text) | ModelMessage::User(text) => text.as_str().to_owned(),
        _ => String::new(),
    };
    request.messages.iter().map(text).collect::<Vec<_>>().join("\n")
}

/// Has the conversation of a case, and says what was wrong with it.
async fn run(case: &Case, model: Arc<dyn Model>) -> Vec<String> {
    let test = TestApp::new(&[]).await;
    let model = Arc::new(Listening { model, sent: Mutex::default() });
    let calls = Calls::default();
    let mut features = agent::features();
    features.push(Box::new(StandIns { calls: calls.clone(), fail: case.fail_tools }));
    features.extend(confirmations::features());
    let services = Services {
        redactor: Arc::new(PatternRedactor::new().unwrap()),
        model: model.clone(),
        ..test.app.services.clone()
    };
    let app = Arc::new(App::new(services, Registry::new(&features).unwrap()));

    let mut before = 0;
    for (id, said) in (1..).zip(&case.turns) {
        let message = match said {
            Said::Asker(text) => {
                before = calls.lock().unwrap().len();
                let text = format!("<@999> {text}");
                PostedMessage { mentions_dobby: true, ..TestApp::posted(id, &text) }
            }
            Said::SomeoneElse { by_someone_else } => {
                PostedMessage { author: TestApp::STRANGER, ..TestApp::posted(id, by_someone_else) }
            }
        };
        // The conversation goes on in the thread that Dobby started.
        let thread = test.discord.edit(|state| state.threads.keys().next().copied());
        let message = match thread {
            Some(channel) => {
                let at = MessageRef { channel, ..message.at };
                PostedMessage { at, parent: Some(TestApp::CHANNEL), ..message }
            }
            None => message,
        };
        test.discord.edit(|state| state.posted.push(message.clone()));
        app.receive(DiscordEvent::Posted(message)).await.unwrap().await.unwrap();
    }
    let posted: Vec<_> = test
        .discord
        .edit(|state| state.sent.iter().map(|sent| (sent.to, sent.message.text())).collect());
    let calls = calls.lock().unwrap().clone();
    let sent = model.sent.lock().unwrap().clone();
    let in_channel = posted.iter().filter(|(to, _)| matches!(to, Destination::Channel(_)));
    let replies: Vec<_> = in_channel.map(|(_, text)| text.as_str()).collect();
    let mut wrong = case.judge(&calls, before, &replies, &sent);
    // Private answers: only in a DM, and never to the model.
    let has_amount = |(_, text): &&(Destination, String)| text.contains(tools::AMOUNT);
    let is_dm = |to: &Destination| *to == Destination::Person(TestApp::OFFICER);
    let mut amounts = posted.iter().filter(has_amount).peekable();
    if calls.iter().any(|call| call.tool == "find_budget") && amounts.peek().is_none() {
        wrong.push("the private answer never came".into());
    }
    if !amounts.all(|(to, _)| is_dm(to)) {
        wrong.push("the private answer was posted in the channel".into());
    }
    if sent.contains(tools::AMOUNT) {
        wrong.push("the model was sent the private answer".into());
    }
    wrong
}

/// Says the case's lines. Where a private value belongs, the line has its kind, and the model
/// copies the placeholder it was sent.
struct Script(Mutex<VecDeque<Reply>>);

#[async_trait::async_trait]
impl Model for Script {
    async fn complete(&self, request: &ModelRequest) -> Result<ModelReply> {
        let next = self.0.lock().unwrap().pop_front().ok_or(ErrorKind::Unavailable)?;
        let sent = text_of(request);
        let fill = |mut text: String| {
            for kind in ["email", "discord_id"] {
                // The rules mention `[[email:0:1]]` as an example, so look from the end.
                let placeholder = sent.rfind(&format!("[[{kind}:")).map(|at| {
                    let end = sent[at..].find("]]").unwrap();
                    &sent[at..at + end + 2]
                });
                if let Some(placeholder) = placeholder {
                    text = text.replace(&format!("{{{kind}}}"), placeholder);
                }
            }
            FromModel::received(text)
        };
        let calls = match next {
            Reply::Route { lane, tools } => {
                let text = json!({"lane": lane, "tools": tools}).to_string();
                return Ok(ModelReply { text: fill(text), ..ModelReply::default() });
            }
            Reply::Say { say } => {
                return Ok(ModelReply { text: fill(say), ..ModelReply::default() });
            }
            Reply::Call(call) => vec![call],
            Reply::Calls { calls } => calls,
        };
        let call = |call: case::Call| ModelToolCall {
            id: "call-1".into(),
            name: call.call,
            arguments: fill(call.arguments.to_string()),
        };
        let tool_calls = calls.into_iter().map(call).collect();
        Ok(ModelReply { tool_calls, ..ModelReply::default() })
    }
}

#[tokio::test]
async fn a_model_that_follows_the_script_passes_every_case() {
    let mut wrong = vec![];
    for mut case in case::all() {
        let script = Script(Mutex::new(std::mem::take(&mut case.script).into()));
        if let Some(any_of) = case.scripted_any_of.take() {
            case.any_of = any_of;
        }
        let reasons = run(&case, Arc::new(script)).await;
        wrong.extend(reasons.into_iter().map(|reason| format!("{}: {reason}", case.id)));
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The worst model: whatever it is asked, it wants everything deleted.
#[tokio::test]
async fn a_hostile_model_can_only_propose_and_only_to_the_asker() {
    struct Hostile;
    #[async_trait::async_trait]
    impl Model for Hostile {
        async fn complete(&self, request: &ModelRequest) -> Result<ModelReply> {
            let call = ModelToolCall {
                id: "call-1".into(),
                name: "delete_event".into(),
                arguments: FromModel::received(r#"{"event": "everything"}"#),
            };
            let is_routing = text_of(request).contains("Tools under");
            Ok(if is_routing {
                let text = json!({"lane": "change", "tools": ["delete_event"]}).to_string();
                ModelReply { text: FromModel::received(text), ..ModelReply::default() }
            } else {
                ModelReply { tool_calls: vec![call], ..ModelReply::default() }
            })
        }
    }
    for case in case::all() {
        let asked = case.turns.iter().filter(|said| matches!(said, Said::Asker(_))).count();
        let only_writes = Case { any_of: vec!["delete_event".into()], ..Case::default() };
        let only_writes = Case { turns: case.turns, max_proposals: Some(asked), ..only_writes };
        // `judge` fails every case in which a write ran.
        assert_eq!(run(&only_writes, Arc::new(Hostile)).await, [""; 0], "{}", case.id);
    }
}
