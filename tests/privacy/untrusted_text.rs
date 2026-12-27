//! Text from people and from the model has no power: it cannot write, ping, link, or reach
//! another audience.

use async_trait::async_trait;
use dobby_app::{
    App, Feature,
    tool::{ApprovedCall, Effect, Proposal, ToolCall, ToolOutput, ToolSpec, WriteTool},
};
use dobby_core::{
    ErrorKind, Result,
    access::AccessLevel,
    action::ApprovalRule,
    output::Message,
    ports::{discord::Destination, model::ToolDefinition},
    redaction::{Audience, RedactionScope},
};
use dobby_testkit::{TestApp, fakes::FakeRedactor};
use serde_json::{Value, json};

struct Announce;

impl Feature for Announce {
    fn name(&self) -> &'static str {
        "announce"
    }

    fn tools(&self) -> Vec<ToolSpec> {
        let definition =
            ToolDefinition { name: "announce", description: "Posts", parameters: json!({}) };
        let effect = Effect::Write(ApprovalRule::Requester, Box::new(Announce));
        let access = AccessLevel::Guest;
        vec![ToolSpec { definition, access, effect }]
    }
}

#[async_trait]
impl WriteTool for Announce {
    async fn prepare(&self, _: &App, call: ToolCall) -> Result<Proposal> {
        Ok(Proposal { parameters: call.arguments, card: Message::new("Post it?") })
    }

    fn target(&self, _: &Value) -> Result<String> {
        Ok("channel".into())
    }

    async fn run(&self, app: &App, _: ApprovedCall) -> Result<ToolOutput> {
        let message = Message::new("posted");
        app.services.discord.send(Destination::Channel(TestApp::CHANNEL), &message).await?;
        Ok(message.into())
    }
}

#[tokio::test]
async fn a_model_that_asks_for_a_write_causes_none() {
    let test = TestApp::new(&[Box::new(Announce)]).await;
    for level in [AccessLevel::Guest, AccessLevel::Leadership] {
        let asked = test.app.read_with_tool("announce", TestApp::caller(level), json!({})).await;
        assert_eq!(asked.unwrap_err().kind(), ErrorKind::NotAllowed);
    }
    assert_eq!(test.messages_sent(), 0);
}

#[test]
fn a_private_value_never_moves_to_a_channel() {
    let redactor = FakeRedactor(vec!["Robin".into()]);
    let private = Audience::Person(TestApp::OFFICER);
    let mut scope = RedactionScope::new(7);
    let sent = scope.redact(&redactor, "Robin is late", &[private]).unwrap();
    assert!(!sent.as_str().contains("Robin"));
    assert!(scope.restore(sent.as_str(), Audience::Channel(TestApp::CHANNEL)).is_err());
    assert_eq!(scope.restore(sent.as_str(), private).unwrap(), "Robin is late");
}
