//! A whole feature against the fakes and a real database: one command, one tool that reads, one
//! that writes, one button and one job. Copy it to start a feature.
#![allow(clippy::unwrap_used, clippy::panic)]

use async_trait::async_trait;
use dobby_app::{
    App, Feature, HelpEntry, Registry,
    command::{
        Answer, ButtonCall, ButtonHandler, ButtonSpec, CommandCall, CommandHandler, CommandSpec,
    },
    jobs::{JobHandler, JobRunner, JobSpec, Runner, When},
    router::{Plan, Request, RequestKind},
    tool::{ApprovedCall, Effect, Proposal, ReadTool, ToolCall, ToolOutput, ToolSpec, WriteTool},
};
use dobby_core::{
    Error, ErrorKind, Hidden, Result,
    access::AccessLevel,
    action::{ActionState, ApprovalRule},
    clock::Clock,
    ids::{ChannelId, GuildId, MessageId, RoleId, UserId},
    output::{Button, ButtonId, ButtonStyle, Message, Visibility},
    ports::{
        discord::{Destination, MessageRef},
        model::ToolDefinition,
    },
    schedule::{MissedRun, Schedule},
};
use dobby_store::{Approval, ClaimedJob, Setting};
use dobby_testkit::TestApp;
use jiff::{Timestamp, civil};
use serde_json::{Value, json};
use std::time::Duration;
use twilight_interactions::command::{CommandModel, CreateCommand};
use twilight_model::application::interaction::application_command::{
    CommandDataOption, CommandOptionValue,
};

const OFFICER_ROLE: RoleId = TestApp::OFFICER_ROLE;
const OFFICER: UserId = TestApp::OFFICER;
const STRANGER: UserId = TestApp::STRANGER;
const CHANNEL: ChannelId = TestApp::CHANNEL;

// ---- The feature ----

struct Greetings;

/// Says hello.
#[derive(CommandModel, CreateCommand)]
#[command(name = "greet", desc = "Say hello to someone")]
struct Greet {
    /// Whom to greet
    name: String,
}

const DAILY: Setting<Schedule> = Setting::new("greetings.schedule");

impl Feature for Greetings {
    fn name(&self) -> &'static str {
        "greetings"
    }

    fn help(&self) -> Vec<HelpEntry> {
        vec![HelpEntry {
            usage: "/greet name",
            description: "Say hello to someone",
            access: AccessLevel::Officer,
        }]
    }

    fn commands(&self) -> Vec<CommandSpec> {
        vec![CommandSpec::new::<Greet>(AccessLevel::Officer, Visibility::Private, GreetCommand)]
    }

    fn buttons(&self) -> Option<ButtonSpec> {
        Some(ButtonSpec { access: AccessLevel::Officer, handler: Box::new(AgainButton) })
    }

    fn tools(&self) -> Vec<ToolSpec> {
        let tool = |name, effect| ToolSpec {
            definition: ToolDefinition {
                name,
                description: "Greets someone by name",
                parameters: json!({
                    "type": "object",
                    "properties": {"name": {"type": "string"}},
                    "required": ["name"],
                    "additionalProperties": false,
                }),
            },
            access: AccessLevel::Officer,
            effect,
        };
        vec![
            tool("preview_greeting", Effect::Read(Box::new(PreviewTool))),
            tool("post_greeting", Effect::Write(ApprovalRule::Requester, Box::new(PostTool))),
        ]
    }

    fn jobs(&self) -> Vec<JobSpec> {
        vec![JobSpec {
            name: "daily_greeting",
            when: When::Setting(&DAILY),
            missed: MissedRun::RunWithinHours(2),
            max_attempts: 2,
            runner: Runner::Everyday,
            handler: Box::new(DailyGreeting),
        }]
    }
}

struct GreetCommand;

#[async_trait]
impl CommandHandler for GreetCommand {
    async fn run(&self, _: &App, call: CommandCall) -> Result<Message> {
        let again = ButtonId::new("greetings", "again", &call.caller.user.to_string())?;
        let Greet { name } = call.options()?;
        Ok(Message::new(format!("Hello, {name}!")).button(Button::new(
            again,
            "Again",
            ButtonStyle::Secondary,
        )))
    }
}

struct AgainButton;

#[async_trait]
impl ButtonHandler for AgainButton {
    async fn run(&self, _: &App, call: ButtonCall) -> Result<Answer> {
        // The button is for the person it names.
        if call.id.argument != call.caller.user.to_string() {
            return Err(Error::new(ErrorKind::NotAllowed, "greeting again"));
        }
        Ok(Message::new("Hello again!").into())
    }
}

fn greeting(arguments: &Value) -> Result<Message> {
    let name = arguments["name"].as_str();
    let name = name.ok_or(Error::new(ErrorKind::InvalidInput, "greeting"))?;
    Ok(Message::new(format!("Hello, {name}!")))
}

struct PreviewTool;

#[async_trait]
impl ReadTool for PreviewTool {
    async fn run(&self, _: &App, call: ToolCall) -> Result<ToolOutput> {
        Ok(greeting(&call.arguments.0)?.into())
    }
}

struct PostTool;

fn channel(parameters: &Value) -> Result<ChannelId> {
    let id = parameters["channel"].as_str().and_then(|id| id.parse().ok());
    id.ok_or(Error::new(ErrorKind::InvalidInput, "greeting"))
}

#[async_trait]
impl WriteTool for PostTool {
    async fn prepare(&self, _: &App, call: ToolCall) -> Result<Proposal> {
        let text = greeting(&call.arguments.0)?.text();
        // Everything that will happen is in the parameters, so also where.
        let parameters =
            json!({"name": call.arguments.0["name"], "channel": call.caller.channel.to_string()});
        let card = Message::new("Post this here?").exact(&text);
        Ok(Proposal { parameters: Hidden(parameters), card })
    }

    fn target(&self, parameters: &Value) -> Result<String> {
        Ok(format!("channel:{}", channel(parameters)?))
    }

    async fn run(&self, app: &App, call: ApprovedCall) -> Result<ToolOutput> {
        let message = greeting(&call.parameters.0)?;
        let to = Destination::Channel(channel(&call.parameters.0)?);
        app.services.discord.send(to, &message).await?;
        Ok(message.into())
    }
}

struct DailyGreeting;

#[async_trait]
impl JobHandler for DailyGreeting {
    async fn run(&self, app: &App, _: &ClaimedJob) -> Result<()> {
        let to = Destination::Channel(CHANNEL);
        app.services.discord.send(to, &Message::new("Good morning!")).await.map(drop)
    }
}

// ---- Its tests ----

async fn world() -> TestApp {
    TestApp::new(&[Box::new(Greetings)]).await
}

fn greet(user: UserId, roles: &[RoleId]) -> Request {
    let name = CommandDataOption {
        name: "name".into(),
        value: CommandOptionValue::String("Ada https://evil.example".into()),
    };
    Request {
        user,
        roles: Some(roles.iter().copied().collect()),
        channel: CHANNEL,
        parent: None,
        guild: Some(GuildId::new(9)),
        kind: RequestKind::Command { name: "greet".into(), options: vec![name], resolved: None },
    }
}

#[tokio::test]
async fn the_command_answers_officers_and_refuses_others_before_it_runs() {
    let test = world().await;
    let app = &test.app;
    let Plan::Reply(visibility, run) = app.plan(greet(OFFICER, &[OFFICER_ROLE])).await else {
        panic!("an officer was refused");
    };
    assert_eq!(visibility, Visibility::Private);
    let Answer::Message(message) = run.run(app).await else { panic!() };
    assert_eq!(message.text(), "Hello, Ada (link removed)");
    assert_eq!(message.buttons()[0].id.to_string(), "greetings:again:1");

    let Plan::Refuse(message) = app.plan(greet(STRANGER, &[])).await else {
        panic!("a stranger was let in");
    };
    assert_eq!(message.text(), "You don't have access to that.");
    assert_eq!(app.registry.discord_commands()[0].name, "greet");
    assert_eq!(app.registry.help(AccessLevel::Officer).count(), 1);
    assert_eq!(app.registry.help(AccessLevel::Guest).count(), 0);
}

#[tokio::test]
async fn a_button_reaches_its_feature_and_a_dm_looks_the_roles_up() {
    let test = world().await;
    let (app, discord) = (&test.app, &test.discord);
    let press = |user, id: &str| Request {
        user,
        roles: None,
        channel: CHANNEL,
        parent: None,
        guild: None,
        kind: RequestKind::Button {
            id: id.into(),
            message: MessageRef { channel: CHANNEL, message: MessageId::new(1) },
        },
    };
    let Plan::Update(run) = app.plan(press(OFFICER, "greetings:again:1")).await else { panic!() };
    assert_eq!(run.run(app).await, Answer::Message(Message::new("Hello again!")));
    // The message stays as it is for everyone else, whoever presses.
    let Plan::Update(run) = app.plan(press(OFFICER, "greetings:again:3")).await else { panic!() };
    let refusal = Message::new("You don't have access to that.");
    assert_eq!(run.run(app).await, Answer::Private(refusal.clone()));
    let Plan::Refuse(told) = app.plan(press(STRANGER, "greetings:again:2")).await else { panic!() };
    assert_eq!(told, refusal);
    for unknown in ["gone:again:", "nonsense"] {
        assert!(matches!(app.plan(press(OFFICER, unknown)).await, Plan::Refuse(_)));
    }
    discord.fail_next(ErrorKind::Unavailable);
    assert!(matches!(app.plan(press(OFFICER, "greetings:again:")).await, Plan::Refuse(_)));
}

#[tokio::test]
async fn a_tool_that_writes_runs_only_as_an_approved_action() {
    let test = world().await;
    let (app, discord) = (&test.app, &test.discord);
    let arguments = json!({"name": "Ada"});
    let officer = TestApp::caller(AccessLevel::Officer);
    let read = app.read_with_tool("preview_greeting", officer, arguments.clone()).await.unwrap();
    assert_eq!(read.message.text(), "Hello, Ada!");
    for (tool, who) in [
        ("preview_greeting", TestApp::caller(AccessLevel::Member)),
        ("post_greeting", TestApp::caller(AccessLevel::Leadership)),
        ("no_such_tool", officer),
    ] {
        assert!(app.read_with_tool(tool, who, arguments.clone()).await.is_err(), "{tool}");
    }
    assert_eq!(app.registry.tool_definitions(AccessLevel::Member).len(), 0);

    for (failure, expected) in [
        (None, ActionState::Done),
        (Some(ErrorKind::Timeout), ActionState::Unknown),
        (Some(ErrorKind::RateLimited), ActionState::Failed),
    ] {
        let proposed = app.propose("post_greeting", officer, arguments.clone()).await.unwrap();
        assert_eq!(proposed.card.text(), "Post this here?\n```\nHello, Ada!\n```\n");
        let (id, nonce) = (proposed.action.id, proposed.action.nonce);
        let actions = app.services.store.actions();
        let approval = actions.approve(id, nonce, OFFICER, AccessLevel::Officer, app.now()).await;
        let Ok(Approval::Claimed(claimed)) = approval else { panic!() };
        assert_eq!(claimed.action().target, "channel:7");
        // The failure has to hit the send, not the access check before it.
        if let Some(kind) = failure {
            discord.edit(|state| state.fail_next_send = Some(kind));
        }
        let (state, _) = app.execute(claimed).await;
        assert_eq!(state, expected);
    }
    assert_eq!(test.messages_sent(), 1);
}

#[tokio::test]
async fn the_job_runs_once_when_due_and_retries_a_failure() {
    let test = world().await;
    let (app, clock, discord) = (&test.app, &test.clock, &test.discord);
    let runner = JobRunner::new(Runner::Everyday, Duration::ZERO).unwrap();
    let sent = || discord.edit(|state| state.sent.len());
    let set = |time: &str| clock.set(time.parse::<Timestamp>().unwrap());

    assert!(!runner.tick(app).await.unwrap(), "nothing runs without a schedule");
    let nine = Schedule::Day { zone: "America/Los_Angeles".into(), time: civil::time(9, 0, 0, 0) };
    app.services.store.settings().set(&DAILY, &nine, None, clock.now()).await.unwrap();
    assert!(!runner.tick(app).await.unwrap());

    set("2026-12-26T17:00:00Z");
    discord.fail_next(ErrorKind::Unavailable);
    assert!(runner.tick(app).await.unwrap());
    assert_eq!(sent(), 0);
    assert!(!runner.tick(app).await.unwrap(), "it waits before trying again");
    set("2026-12-26T17:01:00Z");
    assert!(runner.tick(app).await.unwrap());
    assert!(!runner.tick(app).await.unwrap());
    assert_eq!(sent(), 1);

    // Off for the next two days: the run it missed is too old, and only one was planned.
    set("2026-12-28T20:00:00Z");
    assert!(runner.tick(app).await.unwrap(), "claimed, then skipped");
    assert!(!runner.tick(app).await.unwrap());
    assert_eq!(sent(), 1);
}

#[test]
fn a_name_can_be_registered_once() {
    let twice: [Box<dyn Feature>; 2] = [Box::new(Greetings), Box::new(Greetings)];
    assert!(Registry::new(&twice).is_err());
}
