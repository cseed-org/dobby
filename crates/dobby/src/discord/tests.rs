//! The connection with a feature behind it, against the simulated Discord.
#![allow(clippy::unwrap_used, clippy::panic)]

use super::*;
use async_trait::async_trait;
use dobby_app::{
    Feature, Registry, Services,
    app::ACCESS_POLICY,
    command::{CommandCall, CommandHandler, CommandSpec},
    feature::EventListener,
    features::{confirmations, help},
    jobs::{IdleReport, JobRunner, Runner},
    tool::{ApprovedCall, Effect, Proposal, ToolCall, ToolOutput, ToolSpec, WriteTool},
};
use dobby_core::{
    access::{AccessLevel, AccessPolicy},
    action::ApprovalRule,
    form::{Answers, Field, FieldKind},
    ids::{ChannelId, UserId},
    output::{Message, Visibility},
    ports::{discord::DiscordEvent, model::ToolDefinition},
};
use dobby_testkit::{
    TestApp, contract,
    discord::{Asked, Failure, SimulatedDiscord},
};
use jiff::SignedDuration;
use serde_json::{Value, json};
use std::{sync::Mutex, time::Duration};
use tokio::{sync::Semaphore, task::JoinHandle};
use twilight_interactions::command::{CommandModel, CreateCommand};
use twilight_model::channel::Attachment;

/// Commands and a write tool that post a text, and a note of all that was heard and posted.
#[derive(Clone)]
struct Posts(Arc<Mutex<Vec<String>>>, Arc<Semaphore>);

/// Hearing this message, or running a command with it, takes until the test adds a permit.
const SLOW: &str = "takes long";

/// Post something.
#[derive(CommandModel, CreateCommand)]
#[command(name = "post", desc = "Post something")]
struct PostCommand {
    /// What to post
    text: String,
}

/// Read a file.
#[derive(CommandModel, CreateCommand)]
#[command(name = "read", desc = "Read a file")]
struct ReadCommand {
    /// The file
    file: Attachment,
}

struct Read;

impl Feature for Posts {
    fn name(&self) -> &'static str {
        "posts"
    }

    fn commands(&self) -> Vec<CommandSpec> {
        let (officer, private) = (AccessLevel::Officer, Visibility::Private);
        vec![
            CommandSpec::new::<PostCommand>(officer, private, self.clone()),
            CommandSpec::new::<ReadCommand>(officer, Visibility::Public, Read),
        ]
    }

    fn tools(&self) -> Vec<ToolSpec> {
        let definition =
            ToolDefinition { name: "post", description: "Posts", parameters: json!({}) };
        let rule = ApprovalRule::RequesterAndSecond(AccessLevel::Officer);
        let effect = Effect::Write(rule, Box::new(self.clone()));
        vec![ToolSpec { definition, access: AccessLevel::Officer, effect }]
    }

    fn listener(&self) -> Option<Box<dyn EventListener>> {
        Some(Box::new(self.clone()))
    }
}

#[async_trait]
impl CommandHandler for Posts {
    async fn run(&self, app: &App, call: CommandCall) -> Result<Message> {
        let caller = call.caller;
        let text = call.options::<PostCommand>()?.text;
        if text == SLOW {
            drop(self.1.acquire().await);
        }
        app.ask_approval("post", caller, json!({"text": text}), vec![]).await
    }
}

#[async_trait]
impl CommandHandler for Read {
    async fn run(&self, app: &App, call: CommandCall) -> Result<Message> {
        let file = dobby_app::command::attachment(&call.options::<ReadCommand>()?.file);
        let bytes = app.services.discord.download(&file, 100).await?;
        let text = String::from_utf8_lossy(&bytes).into_owned();
        // Long, so that it needs more than one message.
        Ok(Message::new(format!("{text} {}", "word ".repeat(500))))
    }
}

#[async_trait]
impl WriteTool for Posts {
    async fn prepare(&self, _: &App, call: ToolCall) -> Result<Proposal> {
        let text = call.arguments.0["text"].as_str().unwrap_or_default();
        let card = Message::new("I'd post this:").exact(text);
        Ok(Proposal { parameters: call.arguments, card })
    }

    fn target(&self, _: &Value) -> Result<String> {
        Ok("synthetic".into())
    }

    fn fields(&self, parameters: &Value) -> Option<Vec<Field>> {
        let text = parameters["text"].as_str()?;
        Some(vec![Field::new("text", "Text", FieldKind::Text(text.into()))])
    }

    fn edited(&self, _: Value, answers: &Answers) -> Result<Value> {
        Ok(json!({"text": answers.text("text").unwrap_or_default()}))
    }

    async fn run(&self, _: &App, call: ApprovedCall) -> Result<ToolOutput> {
        self.note(format!("ran: {}", call.parameters.0["text"].as_str().unwrap()));
        Ok(Message::new("Posted.").into())
    }
}

#[async_trait]
impl EventListener for Posts {
    async fn hear(&self, _: &App, event: &DiscordEvent) -> Result<()> {
        self.note(match event {
            DiscordEvent::Posted(message) => {
                format!("posted in {:?}: {}", message.parent, message.content.expose())
            }
            DiscordEvent::Edited(message) => format!("edited: {}", message.content.expose()),
            DiscordEvent::Deleted { messages, .. } => format!("deleted: {}", messages.len()),
            DiscordEvent::ChannelDeleted { .. } => "channel deleted".into(),
            DiscordEvent::Reconnected => "compare".into(),
        });
        if matches!(event, DiscordEvent::Posted(message) if message.content.expose() == SLOW) {
            drop(self.1.acquire().await);
        }
        Ok(())
    }
}

impl Posts {
    fn note(&self, what: String) {
        self.0.lock().unwrap().push(what);
    }

    /// Waits until this was noted so many times.
    async fn wait_for(&self, what: &str, times: usize) {
        for _ in 0..400 {
            if self.0.lock().unwrap().iter().filter(|noted| *noted == what).count() >= times {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("no {what:?} in {:?}", self.0.lock().unwrap());
    }
}

struct Running {
    discord: SimulatedDiscord,
    posts: Posts,
    /// Two officers.
    sam: UserId,
    kim: UserId,
    channel: ChannelId,
    stop: watch::Sender<bool>,
    gateway: JoinHandle<()>,
    app: Arc<App>,
    test: TestApp,
}

/// Connected, with its commands registered.
async fn running() -> Running {
    let discord = SimulatedDiscord::start();
    let officer = discord.role("Officer");
    let (sam, kim) = (discord.person("Sam", &[officer]), discord.person("Kim", &[officer]));
    // The owner sees every channel.
    discord.set_roles(discord.owner(), &[officer]);
    let channel = discord.private_channel("officers", &[officer]);
    let posts = Posts(Arc::default(), Arc::new(Semaphore::new(0)));
    let mut features = confirmations::features();
    features.extend(help::features());
    features.push(Box::new(posts.clone()));

    let test = TestApp::new(&[]).await;
    let connect = || {
        let (token, address) = (SimulatedDiscord::TOKEN.into(), discord.address());
        let gateway = address.replacen("http", "ws", 1);
        let (guild, clock) = (SimulatedDiscord::GUILD, test.clock.clone());
        Connection::to(token, guild, clock, Some(&address), Some(gateway)).unwrap()
    };
    let rest: Arc<dyn Discord> = Arc::new(connect().rest);
    let services = Services { discord: rest, ..test.app.services.clone() };
    let policy = AccessPolicy { officer: [officer].into(), ..AccessPolicy::default() };
    services.store.settings().set(&ACCESS_POLICY, &policy, None, test.app.now()).await.unwrap();
    let app = Arc::new(App::new(services, Registry::new(&features).unwrap()));
    let (stop, stopping) = watch::channel(false);
    let gateway = tokio::spawn(gateway::run(Arc::new(connect()), Arc::clone(&app), stopping));
    discord.wait_for_command("post");
    Running { discord, posts, sam, kim, channel, stop, gateway, app, test }
}

impl Running {
    fn press(&self, person: UserId, card: &str, label: &str) -> Asked {
        let card = self.discord.wait_for_message(self.channel, card);
        self.discord.press(person, card.at.message, label)
    }

    async fn end(self) {
        self.stop.send_replace(true);
        self.gateway.await.unwrap();
        assert_eq!(self.discord.unexpected(), [""; 0]);
    }
}

/// The same check as on the fake, which most tests use, so that the two can't drift apart.
#[tokio::test(flavor = "multi_thread")]
async fn the_client_keeps_the_contract_too() {
    let discord = SimulatedDiscord::start();
    let channel = discord.channel("general");
    let (closed, stranger) = (discord.person("Sam", &[]), discord.person("Robin", &[]));
    discord.close_dms(closed);
    discord.leave(stranger);
    let clock = TestApp::new(&[]).await.clock.clone();
    let (token, address) = (SimulatedDiscord::TOKEN.into(), discord.address());
    let connection =
        Connection::to(token, SimulatedDiscord::GUILD, clock, Some(&address), None).unwrap();
    contract::discord(&connection.rest, channel, closed, stranger).await;
    assert_eq!(discord.unexpected(), [""; 0]);
}

#[tokio::test(flavor = "multi_thread")]
async fn dobby_knows_where_it_can_write() {
    let running = running().await;
    let Running { discord, app, channel, .. } = &running;
    assert!(app.can_write_in(*channel).await.unwrap());
    let thread = discord.thread(*channel, "synthetic");
    assert!(!app.can_write_in(thread).await.unwrap(), "only channels are asked about");
    discord.set_writable(*channel, SimulatedDiscord::DOBBY, false);
    assert!(!app.can_write_in(*channel).await.unwrap(), "asked again each time");
    running.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_is_for_officers_only_if_its_channel_and_its_members_are() {
    let running = running().await;
    let Running { discord, app, sam, kim, channel, .. } = &running;
    let robin = discord.person("Robin", &[]);
    let open = discord.channel("general");
    let private = |channel, person| {
        discord.private_thread(channel, "synthetic", &[*sam, person, SimulatedDiscord::DOBBY])
    };
    for (place, expected) in [
        (*channel, true),
        (discord.thread(*channel, "synthetic"), true),
        (private(*channel, *kim), true),
        (private(*channel, robin), false),
        // Dobby can't see who is in it.
        (discord.private_thread(*channel, "synthetic", &[*sam]), false),
        (open, false),
        (discord.thread(open, "synthetic"), false),
        // Anyone who may manage threads there reads it too.
        (private(open, *kim), false),
    ] {
        assert_eq!(app.only_officers_see(place).await.unwrap(), expected, "{place}");
    }
    let asked = discord.command(*sam, open, "post", &json!({"text": "hello"}));
    assert!(discord.answer(asked).text.contains("People who aren't officers"));
    assert_eq!(discord.written_by_dobby().len(), 1, "only the refusal");
    running.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_officers_approve_a_post_also_after_a_dropped_connection() {
    let running = running().await;
    let Running { discord, posts, sam, kim, channel, .. } = &running;
    let asked = discord.command(*sam, *channel, "post", &json!({"text": "helo @everyone"}));
    let answer = discord.answer(asked);
    assert!(answer.private_to == Some(*sam) && answer.text.contains("card above"), "{answer:?}");

    let form = running.press(*sam, "Shall I?", "Edit");
    let edited = discord.fill_in(form, &json!({"text": "hello @everyone"}));
    discord.answer(edited);
    running.press(*sam, "Shall I?", "Approve");
    discord.wait_for_message(*channel, "second officer has to");
    discord.drop_connection();
    let again = running.press(*sam, "second officer has to", "Approve");
    assert_eq!(discord.answer(again).private_to, Some(*sam), "a refusal is for them alone");
    running.press(*kim, "second officer has to", "Approve");
    let done = discord.wait_for_message(*channel, "Posted.");
    assert!(done.buttons.is_empty());
    posts.wait_for("ran: hello @everyone", 1).await;
    let ran = posts.0.lock().unwrap().iter().filter(|noted| noted.starts_with("ran")).count();
    assert_eq!(ran, 1);
    assert!(discord.written_by_dobby().iter().all(|message| message.pings.is_empty()));
    let dm = discord.dm(*sam);
    discord.wait_for_message(dm, "Done");
    running.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn events_arrive_in_order_and_a_new_session_compares() {
    let running = running().await;
    let Running { discord, posts, sam, channel, .. } = &running;
    posts.wait_for("compare", 1).await;
    let message = discord.post(*sam, *channel, "one");
    discord.edit(message, "two");
    discord.delete(*channel, &[message]);
    let thread = discord.thread(*channel, "synthetic");
    discord.post(*sam, thread, "three");
    let in_thread = format!("posted in {:?}: three", Some(*channel));
    posts.wait_for(&in_thread, 1).await;
    discord.delete_channel(thread);
    posts.wait_for("channel deleted", 1).await;
    let heard = posts.0.lock().unwrap().clone();
    let expected = [
        "compare",
        "posted in None: one",
        "edited: two",
        "deleted: 1",
        &in_thread,
        "channel deleted",
    ];
    assert_eq!(heard, expected);

    // A dropped connection goes on where it was.
    discord.drop_connection();
    discord.post(*sam, *channel, "four");
    posts.wait_for("posted in None: four", 1).await;
    assert_eq!(discord.connections(), (1, 1));
    // A lost session can't, so everything is compared.
    discord.go_down();
    discord.post(*sam, *channel, "missed");
    discord.come_back();
    posts.wait_for("compare", 2).await;
    assert!(!posts.0.lock().unwrap().iter().any(|noted| noted.contains("missed")));
    running.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_long_public_answer_with_a_file_survives_a_rate_limit() {
    let running = running().await;
    let Running { discord, sam, kim, channel, .. } = &running;
    let file = discord.upload("notes.txt", "text/plain", b"synthetic");
    discord.fail_next("PATCH", "/webhooks/", Failure::RateLimit { seconds: 0.3 });
    let asked = discord.command(*sam, *channel, "read", &json!({"file": file}));
    let first = discord.answer(asked);
    assert!(first.text.starts_with("synthetic") && first.private_to.is_none(), "{first:?}");
    for _ in 0..200 {
        if discord.answers(asked).len() > 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let seen = discord.seen_by(*kim, *channel);
    assert_eq!(seen.len(), 2, "both parts, for everyone");
    running.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_that_cannot_be_answered_does_nothing() {
    let running = running().await;
    let Running { discord, posts, sam, channel, .. } = &running;
    discord.fail_next("POST", "/callback", Failure::Status(500));
    discord.command(*sam, *channel, "post", &json!({"text": "lost"}));
    // Dobby handles both at once, so without this the next one could get the failure.
    let is_tried = || discord.requests().iter().any(|known| known.path.ends_with("/callback"));
    for _ in 0..400 {
        if is_tried() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(is_tried());
    discord.answer(discord.command(*sam, *channel, "help", &json!({})));
    let seen = discord.written_by_dobby();
    assert!(!seen.iter().any(|message| message.text.contains("lost")), "{seen:?}");
    assert!(posts.0.lock().unwrap().iter().all(|noted| !noted.starts_with("ran")));
    running.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_edit_in_a_thread_that_cannot_be_looked_up_is_read_again() {
    let running = running().await;
    let Running { discord, posts, sam, channel, app, test, .. } = &running;
    posts.wait_for("compare", 1).await;
    let thread = discord.thread(*channel, "synthetic");
    let path = format!("/channels/{thread}");
    discord.fail_next("GET", &path, Failure::Status(500));
    discord.fail_next("GET", &path, Failure::Status(500));
    let message = discord.post(*sam, thread, "old");
    discord.edit(message, "new");
    discord.post(*sam, *channel, "next");
    posts.wait_for("posted in None: next", 1).await;
    // Nobody hears of an edit without its thread's channel, and it stays hidden.
    assert_eq!(*posts.0.lock().unwrap(), ["compare", "posted in None: next"]);
    test.clock.advance(SignedDuration::from_mins(1));
    let runner = JobRunner::new(Runner::Everyday, Duration::ZERO).unwrap();
    runner.tick(app).await.unwrap();
    // One comparison for the message that was missed, and the edit with its text of now.
    assert_eq!(posts.0.lock().unwrap()[2..], ["compare", "edited: new"]);
    running.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deletion_is_hidden_on_arrival_while_an_earlier_message_is_still_heard() {
    let running = running().await;
    let Running { discord, posts, sam, channel, app, .. } = &running;
    let message = discord.post(*sam, *channel, "the code is 1234");
    discord.post(*sam, *channel, SLOW);
    posts.wait_for(&format!("posted in None: {SLOW}"), 1).await;
    discord.delete(*channel, &[message]);
    // It is on the list of what is hidden, though nobody has heard of it.
    let mut is_listed = false;
    for _ in 0..200 {
        let later = app.now() + SignedDuration::from_mins(1);
        is_listed = app.services.store.changes().retry(later).await.unwrap().is_some();
        if is_listed {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let heard = |posts: &Posts| posts.0.lock().unwrap().contains(&"deleted: 1".to_owned());
    assert!(is_listed && !heard(posts), "it waits for its turn, hidden");
    posts.1.add_permits(1);
    posts.wait_for("deleted: 1", 1).await;
    running.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn dobby_is_not_idle_while_it_answers_a_command() {
    let running = running().await;
    let Running { discord, posts, sam, channel, app, .. } = &running;
    posts.wait_for("compare", 1).await;
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("clock.idle");
    let report = Some(Arc::new(IdleReport::new(file.clone())));
    let runner = |kind| JobRunner::new(kind, Duration::ZERO).unwrap().reporting(report.clone());
    let (everyday, model) = (runner(Runner::Everyday), runner(Runner::Model));
    let look = async || {
        for runner in [&everyday, &model, &everyday, &model] {
            while runner.tick(app).await.unwrap() {}
        }
    };
    let asked = discord.command(*sam, *channel, "post", &json!({"text": SLOW}));
    let is_tried = || discord.requests().iter().any(|known| known.path.ends_with("/callback"));
    for _ in 0..400 {
        if is_tried() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    look().await;
    assert!(is_tried() && !file.exists(), "the command still runs");
    posts.1.add_permits(1);
    discord.answer(asked);
    for _ in 0..200 {
        look().await;
        if file.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(file.exists());
    running.end().await;
}
