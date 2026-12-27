use super::*;
use async_trait::async_trait;
use dobby_app::{
    Feature,
    command::{ButtonCall, ButtonHandler, ButtonSpec, CommandCall, CommandHandler, CommandSpec},
};
use dobby_core::{
    access::AccessLevel,
    form::{Field, FieldKind, Form},
    output::ButtonId,
};
use dobby_testkit::TestApp;
use serde_json::{Value, json};
use twilight_interactions::command::{CommandModel, CreateCommand};
use wiremock::{Mock, MockServer, ResponseTemplate, matchers::any};

#[derive(CommandModel, CreateCommand)]
#[command(name = "probe", desc = "Synthetic")]
struct ProbeCommand;

/// A command, and a button that shows a form if its ID says so.
struct Probe;

impl Feature for Probe {
    fn name(&self) -> &'static str {
        "probe"
    }

    fn commands(&self) -> Vec<CommandSpec> {
        vec![CommandSpec::new::<ProbeCommand>(AccessLevel::Officer, Visibility::Public, Probe)]
    }

    fn buttons(&self) -> Option<ButtonSpec> {
        Some(ButtonSpec { access: AccessLevel::Officer, handler: Box::new(Probe) })
    }
}

#[async_trait]
impl CommandHandler for Probe {
    async fn run(&self, _: &App, _: CommandCall) -> Result<Message> {
        Ok(Message::new("it ran"))
    }
}

#[async_trait]
impl ButtonHandler for Probe {
    async fn form(&self, _: &App, call: &ButtonCall) -> Result<Option<Form>> {
        if call.id.action != "form" {
            return Ok(None);
        }
        let field = Field::new("title", "Title", FieldKind::Line("".into()));
        Form::new(ButtonId::new("probe", "sent", "")?, "Synthetic", vec![field]).map(Some)
    }

    async fn run(&self, _: &App, _: ButtonCall) -> Result<Answer> {
        Ok(Message::new("it ran").into())
    }
}

fn user(id: UserId) -> Value {
    json!({
        "id": id.get().to_string(), "username": "sam", "discriminator": "0", "avatar": null,
        "public_flags": 0,
    })
}

/// The command, or a press of the button with this action, in a DM.
fn in_dm(person: UserId, press: Option<&str>) -> Interaction {
    let mut interaction = json!({
        "id": "50", "application_id": "2", "token": "synthetic", "version": 1, "type": 2,
        "channel": {"id": "7", "type": 1}, "channel_id": "7", "user": user(person),
        "data": {"id": "3", "name": "probe", "type": 1}, "locale": "en-US", "entitlements": [],
        "app_permissions": "0", "authorizing_integration_owners": {},
        "attachment_size_limit": 1000,
    });
    if let Some(action) = press {
        interaction["type"] = json!(3);
        interaction["data"] = json!({"custom_id": format!("probe:{action}:"), "component_type": 2});
        interaction["message"] = json!({
            "id": "60", "channel_id": "7", "author": user(UserId::new(999)), "content": "card",
            "type": 0, "timestamp": "2026-01-01T00:00:00.000000+00:00", "edited_timestamp": null,
            "tts": false, "mention_everyone": false, "mentions": [], "mention_roles": [],
            "attachments": [], "embeds": [], "pinned": false,
        });
    }
    serde_json::from_value(interaction).unwrap()
}

#[tokio::test]
async fn a_slow_check_in_a_dm_does_not_cost_the_answer() {
    let (officer, stranger) = (TestApp::OFFICER, TestApp::STRANGER);
    // The type of the first response: 5 starts a reply, 6 keeps the pressed message. Then what
    // follows, and whether it changes that reply or message.
    let cases = [
        (in_dm(officer, None), 5, "it ran", true),
        (in_dm(stranger, None), 5, "", true),
        (in_dm(officer, Some("run")), 6, "it ran", true),
        (in_dm(officer, Some("form")), 6, "try again", false),
        (in_dm(stranger, Some("run")), 6, "", false),
    ];
    let checks = cases.map(|(interaction, first, text, is_edit)| async move {
        let test = TestApp::new(&[Box::new(Probe)]).await;
        let slow = TO_PLAN + Duration::from_millis(500);
        test.discord.edit(|state| state.next_member_takes = Some(slow));
        let server = MockServer::start().await;
        Mock::given(any()).respond_with(ResponseTemplate::new(204)).mount(&server).await;
        let http = Client::builder().proxy(server.address().to_string(), true).build();
        answer(&http, &test.app, interaction).await;
        let requests = server.received_requests().await.unwrap();
        let sent: Vec<Value> =
            requests.iter().map(|request| serde_json::from_slice(&request.body).unwrap()).collect();
        assert_eq!((sent.len(), &sent[0]["type"]), (2, &json!(first)), "{sent:?}");
        let told = sent[1]["content"].as_str().unwrap();
        assert!(told.contains(text), "{told}");
        assert_eq!(told.contains("it ran"), text == "it ran", "{told}");
        assert_eq!(requests[1].method.as_str() == "PATCH", is_edit, "{told}");
    });
    // Side by side, because each waits for real.
    let [a, b, c, d, e] = checks;
    tokio::join!(a, b, c, d, e);
}
