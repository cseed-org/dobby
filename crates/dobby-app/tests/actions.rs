//! What binds an approval to what runs, and how an execution ends when something breaks.
#![allow(clippy::unwrap_used, clippy::panic)]

use async_trait::async_trait;
use dobby_app::{
    App, Feature,
    app::ACCESS_POLICY,
    tool::{ApprovedCall, Effect, Proposal, ReadTool, ToolCall, ToolOutput, ToolSpec, WriteTool},
};
use dobby_core::{
    ErrorKind, Result,
    access::AccessLevel,
    action::{ActionState, ApprovalRule, NewAction, Parameters},
    ids::{ActionId, UserId},
    output::Message,
    ports::model::ToolDefinition,
};
use dobby_store::{Approval, ClaimedAction, Setting};
use dobby_testkit::TestApp;
use jiff::SignedDuration;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

/// Changes an event, or does what its `how` says.
#[derive(Clone, Default)]
struct Change(Arc<Mutex<Vec<String>>>);

impl Feature for Change {
    fn name(&self) -> &'static str {
        "change"
    }

    fn tools(&self) -> Vec<ToolSpec> {
        let definition =
            ToolDefinition { name: "change", description: "Changes", parameters: json!({}) };
        let effect = Effect::Write(ApprovalRule::Requester, Box::new(self.clone()));
        let look = ToolDefinition { name: "look", description: "Looks", parameters: json!({}) };
        let read = Effect::Read(Box::new(self.clone()));
        vec![
            ToolSpec { definition, access: AccessLevel::Officer, effect },
            ToolSpec { definition: look, access: AccessLevel::Officer, effect: read },
        ]
    }
}

#[async_trait]
impl ReadTool for Change {
    async fn run(&self, _: &App, _: ToolCall) -> Result<ToolOutput> {
        Ok(Message::new("Looked").into())
    }
}

#[async_trait]
impl WriteTool for Change {
    async fn prepare(&self, _: &App, call: ToolCall) -> Result<Proposal> {
        Ok(Proposal { parameters: call.arguments, card: Message::new("Change it?") })
    }

    fn target(&self, parameters: &Value) -> Result<String> {
        let event = parameters["event"].as_str().ok_or(ErrorKind::InvalidInput)?;
        Ok(format!("event:{event}"))
    }

    async fn run(&self, app: &App, call: ApprovedCall) -> Result<ToolOutput> {
        self.0.lock().unwrap().push(call.key.clone());
        match call.parameters.0["how"].as_str() {
            Some("panic") => panic!("synthetic"),
            Some("hang") => std::future::pending().await,
            Some("lose the end") => {
                // The database already has an end for it, so recording another one fails.
                app.services.store.actions().recover(app.now()).await?;
            }
            _ => {}
        }
        Ok(Message::new("Changed").into())
    }
}

async fn claim(test: &TestApp, id: ActionId, nonce: dobby_store::Nonce) -> ClaimedAction {
    let actions = test.app.services.store.actions();
    let level = AccessLevel::Officer;
    let approval = actions.approve(id, nonce, TestApp::OFFICER, level, test.app.now()).await;
    let Ok(Approval::Claimed(claimed)) = approval else { panic!() };
    claimed
}

async fn approved(test: &TestApp, parameters: Value) -> ClaimedAction {
    let officer = TestApp::caller(AccessLevel::Officer);
    let action = test.app.propose("change", officer, parameters).await.unwrap().action;
    claim(test, action.id, action.nonce).await
}

/// Runs a stored action that does not fit the tool any more, and expects a refusal.
async fn refused(test: &TestApp, tool: &str, rule: ApprovalRule, event: Value, kind: ErrorKind) {
    let action = NewAction {
        requester: TestApp::OFFICER,
        tool: tool.into(),
        target: "event:42".into(),
        parameters: Parameters::new(&json!({"event": event})),
        approval: rule,
        files: 0,
        expires_at: test.app.now() + SignedDuration::from_mins(10),
    };
    let actions = test.app.services.store.actions();
    let card = actions.propose(action, test.app.now()).await.unwrap();
    if rule != ApprovalRule::Requester {
        let nonce = card.nonce.clone();
        let (level, now) = (AccessLevel::Officer, test.app.now());
        actions.approve(card.id, nonce, TestApp::OFFICER, level, now).await.unwrap();
    }
    let second = if rule == ApprovalRule::Requester { TestApp::OFFICER } else { UserId::new(9) };
    let level = AccessLevel::Officer;
    let approval = actions.approve(card.id, card.nonce, second, level, test.app.now()).await;
    let Ok(Approval::Claimed(claimed)) = approval else { panic!() };
    let (state, result) = test.app.execute(claimed).await;
    assert_eq!((state, result.unwrap_err().kind()), (ActionState::Failed, kind), "{tool}");
}

#[tokio::test]
async fn an_approval_for_one_target_does_not_change_another() {
    let change = Change::default();
    let test = TestApp::new(&[Box::new(change.clone())]).await;
    refused(&test, "change", ApprovalRule::Requester, json!("43"), ErrorKind::NotAllowed).await;
    assert!(change.0.lock().unwrap().is_empty(), "nothing ran");
}

#[tokio::test]
async fn an_approval_from_before_an_update_runs_only_if_the_tool_still_fits() {
    let change = Change::default();
    let test = TestApp::new(&[Box::new(change.clone())]).await;
    let one = ApprovalRule::Requester;
    let two = ApprovalRule::RequesterAndSecond(AccessLevel::Officer);
    refused(&test, "gone", one, json!("42"), ErrorKind::NotFound).await;
    refused(&test, "look", one, json!("42"), ErrorKind::NotAllowed).await;
    refused(&test, "change", two, json!("42"), ErrorKind::NotAllowed).await;
    refused(&test, "change", one, json!(42), ErrorKind::InvalidInput).await;
    assert!(change.0.lock().unwrap().is_empty(), "nothing ran");
}

#[tokio::test]
async fn an_approved_action_stops_when_the_requester_lost_access() {
    let change = Change::default();
    let test = TestApp::new(&[Box::new(change.clone())]).await;
    let claimed = approved(&test, json!({"event": "1"})).await;
    test.discord.edit(|state| state.members.clear());
    let (state, result) = test.app.execute(claimed).await;
    assert_eq!((state, result.unwrap_err().kind()), (ActionState::Failed, ErrorKind::NotAllowed));
    assert!(change.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn an_approved_action_does_not_run_when_access_cannot_be_checked() {
    let change = Change::default();
    let test = TestApp::new(&[Box::new(change.clone())]).await;
    let claimed = approved(&test, json!({"event": "1"})).await;
    let broken: Setting<String> = Setting::new(ACCESS_POLICY.key);
    let settings = test.app.services.store.settings();
    settings.set(&broken, &"not a policy".to_owned(), None, test.app.now()).await.unwrap();
    let (state, result) = test.app.execute(claimed).await;
    assert_eq!((state, result.unwrap_err().kind()), (ActionState::Failed, ErrorKind::NotAllowed));
    assert!(change.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn only_people_with_access_can_propose_and_only_writes() {
    let test = TestApp::new(&[Box::new(Change::default())]).await;
    let event = json!({"event": "1"});
    for (tool, level, arguments) in [
        ("change", AccessLevel::Member, event.clone()),
        ("nothing", AccessLevel::Officer, event.clone()),
        ("look", AccessLevel::Officer, event),
        ("change", AccessLevel::Officer, json!({})),
    ] {
        assert!(test.app.propose(tool, TestApp::caller(level), arguments).await.is_err());
    }
}

#[tokio::test]
async fn each_action_has_its_own_key() {
    let change = Change::default();
    let test = TestApp::new(&[Box::new(change.clone())]).await;
    for _ in 0..2 {
        let claimed = approved(&test, json!({"event": "1"})).await;
        assert_eq!(test.app.execute(claimed).await.0, ActionState::Done);
    }
    let keys = change.0.lock().unwrap().clone();
    assert!(keys.len() == 2 && keys[0] != keys[1]);
}

#[tokio::test]
async fn a_panic_or_a_lost_record_ends_as_unknown_and_says_so() {
    let test = TestApp::new(&[Box::new(Change::default())]).await;
    for how in ["panic", "lose the end"] {
        let claimed = approved(&test, json!({"event": "1", "how": how})).await;
        let id = claimed.action().id;
        let (state, result) = test.app.execute(claimed).await;
        assert_eq!(state, ActionState::Unknown, "{how}");
        assert!(result.unwrap_err().user_text().contains("can't tell whether"));
        let stored = test.app.services.store.actions().get(id).await.unwrap().unwrap();
        assert_eq!(stored.state, ActionState::Unknown);
    }
}

#[tokio::test]
async fn an_action_that_hangs_ends_as_unknown() {
    let test = TestApp::new(&[Box::new(Change::default())]).await;
    let claimed = approved(&test, json!({"event": "1", "how": "hang"})).await;
    // From here on, time passes as soon as everything waits.
    tokio::time::pause();
    let (state, result) = test.app.execute(claimed).await;
    assert_eq!((state, result.unwrap_err().kind()), (ActionState::Unknown, ErrorKind::Timeout));
}
