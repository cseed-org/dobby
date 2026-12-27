//! Requests as Discord sends them, from its JSON to Dobby's own type.
#![allow(clippy::unwrap_used, clippy::panic)]

use async_trait::async_trait;
use dobby_app::{
    App, Feature,
    command::{
        Answer, ButtonCall, ButtonHandler, ButtonSpec, CommandCall, CommandHandler, CommandSpec,
        FormCall, attachment,
    },
    router::{Plan, Request, RequestKind},
};
use dobby_core::{
    ErrorKind, Result,
    access::AccessLevel,
    form::{Answers, Field, FieldKind, Form},
    ids::{ChannelId, GuildId, MessageId, RoleId, UserId},
    output::{ButtonId, Message, Visibility},
    ports::discord::MessageRef,
};
use dobby_testkit::TestApp;
use serde_json::{Value, json};
use twilight_interactions::command::{CommandModel, CreateCommand};
use twilight_model::{application::interaction::Interaction, channel::Attachment};

fn user() -> Value {
    json!({"id": "1", "username": "sam", "discriminator": "0", "avatar": null, "bot": false})
}

fn interaction(kind: u8, more: Value) -> Interaction {
    let mut value = json!({
        "id": "100",
        "application_id": "101",
        "type": kind,
        "token": "synthetic",
        "version": 1,
        "attachment_size_limit": 1,
        "authorizing_integration_owners": {},
        "entitlements": [],
        "channel": {"id": "7", "type": 0},
    });
    value.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    serde_json::from_value(value).unwrap()
}

#[test]
fn a_command_in_the_server_brings_the_roles() {
    let request = Request::from_interaction(interaction(
        2,
        json!({
            "guild_id": "9",
            "member": {
                "user": user(), "roles": ["50", "51"], "deaf": false, "mute": false, "flags": 0,
                "joined_at": "2026-01-01T00:00:00.000000+00:00", "permissions": "0",
            },
            "data": {
                "id": "102", "name": "greet", "type": 1,
                "options": [{"name": "name", "type": 3, "value": "Ada"}],
            },
        }),
    ))
    .unwrap();
    assert_eq!((request.user, request.channel), (UserId::new(1), ChannelId::new(7)));
    assert_eq!(request.guild, Some(GuildId::new(9)));
    assert_eq!(request.roles.unwrap(), [RoleId::new(50), RoleId::new(51)].into());
    let RequestKind::Command { name, options, .. } = request.kind else { panic!() };
    assert_eq!((name.as_str(), options.len()), ("greet", 1));
}

#[test]
fn only_a_thread_brings_the_channel_it_belongs_to() {
    let thread = Some(ChannelId::new(8));
    // A public and a private thread, and one without its channel. A channel's parent is its category.
    for (channel, parent) in [
        (json!({"id": "7", "type": 11, "parent_id": "8"}), thread),
        (json!({"id": "7", "type": 12, "parent_id": "8"}), thread),
        (json!({"id": "7", "type": 11}), None),
        (json!({"id": "7", "type": 0, "parent_id": "8"}), None),
    ] {
        let data = json!({"id": "102", "name": "greet", "type": 1});
        let more = json!({"user": user(), "channel": channel, "data": data});
        let request = Request::from_interaction(interaction(2, more)).unwrap();
        assert_eq!((request.channel, request.parent), (ChannelId::new(7), parent), "{channel}");
    }
}

#[derive(CommandModel, CreateCommand)]
#[command(name = "receipt", desc = "Synthetic")]
struct Receipt {
    /// A file
    file: Attachment,
}

#[test]
fn a_command_can_bring_a_file() {
    let request = Request::from_interaction(interaction(
        2,
        json!({
            "user": user(),
            "data": {
                "id": "102", "name": "receipt", "type": 1,
                "options": [{"name": "file", "type": 11, "value": "300"}],
                "resolved": {"attachments": {"300": {
                    "id": "300", "filename": "synthetic.pdf", "size": 12,
                    "content_type": "application/pdf",
                    "url": "https://files.example/1", "proxy_url": "https://files.example/2",
                }}},
            },
        }),
    ))
    .unwrap();
    let RequestKind::Command { options, resolved, .. } = request.kind else { panic!() };
    let call = CommandCall::new(TestApp::caller(AccessLevel::Officer), options, resolved);
    let file = attachment(&call.options::<Receipt>().unwrap().file);
    assert_eq!((file.name.expose(), file.bytes), ("synthetic.pdf", 12));
    assert!(!format!("{file:?}").contains("files.example"));
}

#[test]
fn a_press_in_a_dm_has_no_roles_and_knows_its_message() {
    let request = Request::from_interaction(interaction(
        3,
        json!({
            "user": user(),
            "data": {"custom_id": "tasks:done:4", "component_type": 2},
            "message": {
                "id": "200", "channel_id": "7", "author": user(), "content": "", "type": 0,
                "timestamp": "2026-01-01T00:00:00.000000+00:00", "edited_timestamp": null,
                "tts": false, "mention_everyone": false, "mentions": [], "mention_roles": [],
                "attachments": [], "embeds": [], "pinned": false,
            },
        }),
    ))
    .unwrap();
    assert!(request.roles.is_none() && request.guild.is_none());
    let RequestKind::Button { id, message } = request.kind else { panic!() };
    assert_eq!((id.as_str(), message.message), ("tasks:done:4", MessageId::new(200)));
}

/// A form with a text and a file, sent from a DM.
fn form(id: &str, more: Value) -> Request {
    let mut value = json!({
        "user": user(),
        "data": {
            "custom_id": id,
            "components": [
                {"type": 18, "id": 1, "component":
                    {"type": 4, "id": 2, "custom_id": "title", "value": "Synthetic poster"}},
                {"type": 18, "id": 3, "component":
                    {"type": 19, "id": 4, "custom_id": "receipt", "values": ["300", "301"]}},
            ],
            "resolved": {"attachments": {"300": {
                "id": "300", "filename": "synthetic.pdf", "size": 12,
                "url": "https://files.example/1", "proxy_url": "https://files.example/2",
            }}},
        },
    });
    value.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    Request::from_interaction(interaction(5, value)).unwrap()
}

#[test]
fn a_form_brings_its_text_and_files() {
    let RequestKind::Form { id, answers, message } = form("requests:new:", json!({})).kind else {
        panic!()
    };
    assert_eq!((id.as_str(), message), ("requests:new:", None));
    assert_eq!(answers.text("title"), Some("Synthetic poster"));
    assert_eq!(answers.file("receipt").unwrap().name.expose(), "synthetic.pdf");
}

/// Its button and its command show a form. What comes back is repeated.
struct Forms;

impl Feature for Forms {
    fn name(&self) -> &'static str {
        "forms"
    }

    fn commands(&self) -> Vec<CommandSpec> {
        vec![
            CommandSpec::new::<Open>(AccessLevel::Officer, Visibility::Public, Forms),
            CommandSpec::new::<Broken>(AccessLevel::Officer, Visibility::Public, BrokenCommand),
        ]
    }

    fn buttons(&self) -> Option<ButtonSpec> {
        Some(ButtonSpec { access: AccessLevel::Officer, handler: Box::new(Forms) })
    }
}

#[derive(CommandModel, CreateCommand)]
#[command(name = "open", desc = "Synthetic")]
struct Open;

#[derive(CommandModel, CreateCommand)]
#[command(name = "broken", desc = "Synthetic")]
struct Broken;

struct BrokenCommand;

#[async_trait]
impl CommandHandler for BrokenCommand {
    async fn run(&self, _: &App, _: CommandCall) -> Result<Message> {
        Err(ErrorKind::Timeout.into())
    }
}

fn empty_form() -> Result<Option<Form>> {
    let title = Field::new("title", "Title", FieldKind::Line("".into()));
    Form::new(ButtonId::new("forms", "new", "")?, "New", vec![title]).map(Some)
}

#[async_trait]
impl CommandHandler for Forms {
    async fn form(&self, _: &App, _: &CommandCall) -> Result<Option<Form>> {
        empty_form()
    }

    async fn run(&self, _: &App, _: CommandCall) -> Result<Message> {
        panic!("the form comes instead")
    }
}

#[async_trait]
impl ButtonHandler for Forms {
    async fn form(&self, _: &App, call: &ButtonCall) -> Result<Option<Form>> {
        if call.id.action == "open" { empty_form() } else { Ok(None) }
    }

    async fn run(&self, _: &App, call: ButtonCall) -> Result<Answer> {
        if call.id.action == "broken" {
            return Err(ErrorKind::Conflict.into());
        }
        Ok(Message::new("pressed").into())
    }

    async fn submitted(&self, _: &App, call: FormCall) -> Result<Answer> {
        let title = call.answers.text("title").ok_or(ErrorKind::InvalidInput)?;
        Ok(Message::new(title).into())
    }
}

#[tokio::test]
async fn a_form_is_shown_at_once_and_comes_back_to_its_feature() {
    let test = TestApp::new(&[Box::new(Forms)]).await;
    let app = &test.app;
    let request = |user, kind| Request {
        user,
        roles: None,
        channel: TestApp::CHANNEL,
        parent: None,
        guild: None,
        kind,
    };
    let message = MessageRef { channel: TestApp::CHANNEL, message: MessageId::new(1) };
    let press = |id: &str| RequestKind::Button { id: id.into(), message };
    let open = RequestKind::Command { name: "open".into(), options: vec![], resolved: None };
    for kind in [press("forms:open:"), open] {
        let Plan::Ask(shown) = app.plan(request(TestApp::OFFICER, kind)).await else { panic!() };
        assert_eq!(shown.id.to_string(), "forms:new:");
    }
    let plan = app.plan(request(TestApp::OFFICER, press("forms:plain:"))).await;
    assert!(matches!(plan, Plan::Update(_)));
    let refused = app.plan(request(TestApp::STRANGER, press("forms:open:"))).await;
    assert!(matches!(refused, Plan::Refuse(_)));

    let sent = form("forms:new:", json!({})).kind;
    let plan = app.plan(request(TestApp::OFFICER, sent)).await;
    let Plan::Reply(Visibility::Private, run) = plan else { panic!() };
    assert_eq!(run.run(app).await, Answer::Message(Message::new("Synthetic poster")));

    let sent =
        |answers| RequestKind::Form { id: "forms:new:".into(), answers, message: Some(message) };
    let plan = app.plan(request(TestApp::OFFICER, sent(Answers::default()))).await;
    let Plan::Update(run) = plan else { panic!() };
    assert!(matches!(run.run(app).await, Answer::Private(_)), "the message stays");
    let plan = app.plan(request(TestApp::STRANGER, sent(Answers::default()))).await;
    assert!(matches!(plan, Plan::Refuse(_)), "access is checked again");
}

#[tokio::test]
async fn a_failure_is_told_and_what_dobby_does_not_know_is_refused() {
    let test = TestApp::new(&[Box::new(Forms)]).await;
    let app = &test.app;
    let plan = async |kind| {
        let (user, channel) = (TestApp::OFFICER, TestApp::CHANNEL);
        app.plan(Request { user, roles: None, channel, parent: None, guild: None, kind }).await
    };
    let command =
        |name: &str| RequestKind::Command { name: name.into(), options: vec![], resolved: None };
    let message = MessageRef { channel: TestApp::CHANNEL, message: MessageId::new(1) };
    let press = |id: &str| RequestKind::Button { id: id.into(), message };

    // Everyone may see the reply to a command; a failed press is only for the person.
    let Plan::Reply(_, run) = plan(command("broken")).await else { panic!() };
    let told = |kind: ErrorKind| Message::error(&kind.into());
    assert_eq!(run.run(app).await, Answer::Message(told(ErrorKind::Timeout)));
    let Plan::Update(run) = plan(press("forms:broken:")).await else { panic!() };
    assert_eq!(run.run(app).await, Answer::Private(told(ErrorKind::Conflict)));
    let Plan::Update(run) = plan(press("forms:plain:")).await else { panic!() };
    assert_eq!(run.run(app).await, Answer::Message(Message::new("pressed")));

    for kind in [command("gone"), press("gone:press:"), press("nonsense")] {
        let Plan::Refuse(message) = plan(kind).await else { panic!() };
        assert!(message.text().contains("/help"));
    }
}

#[tokio::test]
async fn commands_have_a_limit_for_each_person_and_help_has_none() {
    let mut features = dobby_app::features::help::features();
    features.push(Box::new(Forms));
    let test = TestApp::new(&features).await;
    let refusal = async |user, name: &str| {
        let kind = RequestKind::Command { name: name.into(), options: vec![], resolved: None };
        let (roles, channel) = (Some([TestApp::OFFICER_ROLE].into()), TestApp::CHANNEL);
        match test.app.plan(Request { user, roles, channel, parent: None, guild: None, kind }).await
        {
            Plan::Refuse(message) => Some(message.text()),
            _ => None,
        }
    };
    for _ in 0..60 {
        assert_eq!(refusal(TestApp::OFFICER, "open").await, None);
    }
    let refused = refusal(TestApp::OFFICER, "broken").await;
    let expected =
        "That was a lot of commands! Please try again in an hour at most. /help still works.";
    assert_eq!(refused.unwrap(), expected);
    assert_eq!(refusal(TestApp::OFFICER, "help").await, None);
    assert_eq!(refusal(TestApp::STRANGER, "broken").await, None, "others can go on");
    test.clock.advance(jiff::SignedDuration::from_hours(1));
    assert_eq!(refusal(TestApp::OFFICER, "broken").await, None);
}

#[test]
fn a_form_from_a_button_knows_its_message_and_ignores_other_parts() {
    let message = json!({
        "id": "200", "channel_id": "7", "author": user(), "content": "", "type": 0,
        "timestamp": "2026-01-01T00:00:00.000000+00:00", "edited_timestamp": null, "tts": false,
        "mention_everyone": false, "mentions": [], "mention_roles": [], "attachments": [],
        "embeds": [], "pinned": false,
    });
    let choice = json!({"type": 3, "id": 2, "custom_id": "choice", "values": ["a"]});
    let data = json!({
        "custom_id": "forms:new:",
        "components": [{"type": 10, "id": 5}, {"type": 18, "id": 1, "component": choice}],
    });
    let request = form("", json!({"message": message, "data": data}));
    let RequestKind::Form { answers, message, .. } = request.kind else { panic!() };
    assert_eq!(message.unwrap().message, MessageId::new(200));
    assert_eq!(answers, Answers::default());
}

#[test]
fn a_ping_is_not_a_request() {
    assert!(Request::from_interaction(interaction(1, json!({"user": user()}))).is_none());
}
