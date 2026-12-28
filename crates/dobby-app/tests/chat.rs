//! Talking to Dobby: mentions and DMs, through the router and the lanes, with a scripted model.
#![allow(clippy::unwrap_used)]

use async_trait::async_trait;
use dobby_app::{
    App, Feature, Registry, Services,
    agent::{self, PatternRedactor},
    features::{calendar, confirmations},
    memory,
    tool::{ApprovedCall, Effect, Proposal, ReadTool, ToolCall, ToolOutput, ToolSpec, WriteTool},
};
use dobby_core::{
    Error, ErrorKind, Result,
    access::AccessLevel,
    action::ApprovalRule,
    ids::{ChannelId, GuildId, UserId},
    output::{Message, Visibility},
    ports::{
        discord::{ChannelInfo, Destination, DiscordEvent, MessageRef, PostedMessage},
        model::{Model, ModelMessage, ModelReply, ModelRequest, ModelToolCall, ToolDefinition},
    },
    redaction::FromModel,
    visibility::{ChannelAccess, Place},
};
use dobby_testkit::{
    TestApp,
    fakes::{FakeDiscord, FakeModel},
};
use jiff::SignedDuration;
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};

/// Three tools: `budget` answers its asker, `events` everyone, and `book` changes something.
struct Tools;

struct Lookup(Visibility);
struct Book;

impl Feature for Tools {
    fn name(&self) -> &'static str {
        "tools"
    }

    fn tools(&self) -> Vec<ToolSpec> {
        let tool = |name, effect| {
            let parameters = json!({
                "type": "object", "properties": {}, "required": [], "additionalProperties": false,
            });
            let definition = ToolDefinition { name, description: "Synthetic", parameters };
            ToolSpec { definition, access: AccessLevel::Officer, effect }
        };
        vec![
            tool("budget", Effect::Read(Box::new(Lookup(Visibility::Private)))),
            tool("events", Effect::Read(Box::new(Lookup(Visibility::Public)))),
            tool("book", Effect::Write(ApprovalRule::Requester, Box::new(Book))),
        ]
    }
}

const SEVERAL: &str = "Several documents have that title.";

/// As a tool that finds something out before it answers.
fn check(call: &ToolCall) -> Result<()> {
    if call.arguments.0["for"] == "plans" {
        return Err(Error::new(ErrorKind::InvalidInput, "looking for it").told(SEVERAL));
    }
    Ok(())
}

#[async_trait]
impl ReadTool for Lookup {
    async fn run(&self, _: &App, call: ToolCall) -> Result<ToolOutput> {
        check(&call)?;
        Ok(Message::new(format!("Found $4321 for {}", call.arguments.0["for"])).into())
    }

    fn visibility(&self) -> Visibility {
        self.0
    }
}

#[async_trait]
impl WriteTool for Book {
    async fn prepare(&self, _: &App, call: ToolCall) -> Result<Proposal> {
        check(&call)?;
        Ok(Proposal { parameters: call.arguments, card: Message::new("Book it?") })
    }

    fn target(&self, _: &Value) -> Result<String> {
        Ok("room".into())
    }

    async fn run(&self, app: &App, _: ApprovedCall) -> Result<ToolOutput> {
        let booked = Message::new("booked");
        app.services.discord.send(Destination::Channel(TestApp::CHANNEL), &booked).await?;
        Ok(booked.into())
    }
}

/// With the real redactor.
struct Chat {
    test: TestApp,
    app: Arc<App>,
}

impl Chat {
    async fn new(mut features: Vec<Box<dyn Feature>>) -> Self {
        let test = TestApp::new(&[]).await;
        features.extend(agent::features());
        let redactor = Arc::new(PatternRedactor::new().unwrap());
        let services = Services { redactor, ..test.app.services.clone() };
        let registry = Registry::new(&features).unwrap();
        Self { test, app: Arc::new(App::new(services, registry)) }
    }

    async fn with_tools() -> Self {
        let mut features = confirmations::features();
        features.push(Box::new(Tools));
        Self::new(features).await
    }

    fn model_says(&self, replies: impl IntoIterator<Item = ModelReply>) {
        self.test.model.edit(|state| state.replies.extend(replies));
    }

    /// Posts it, waits for the answer and returns what Dobby sent, and where.
    async fn hear(&self, message: PostedMessage) -> Vec<(Destination, String)> {
        let before = self.test.messages_sent();
        self.test.discord.edit(|state| state.posted.push(message.clone()));
        self.app.receive(DiscordEvent::Posted(message)).await.unwrap().await.unwrap();
        let sent = self.test.discord.edit(|state| state.sent[before..].to_vec());
        sent.into_iter().map(|sent| (sent.to, sent.message.text())).collect()
    }

    /// The first one that Dobby started.
    fn thread(&self) -> Option<ChannelId> {
        self.test.discord.edit(|state| state.threads.keys().next().copied())
    }

    /// Asks in the channel, and from then on in the thread there. Dobby's one answer must be in the
    /// thread, if there is one.
    async fn ask(&self, id: u64, text: &str) -> String {
        let question = match self.thread() {
            Some(thread) => in_thread(thread, mention(id, text)),
            None => mention(id, text),
        };
        let mut sent = self.hear(question).await;
        let (to, answer) = sent.pop().unwrap();
        assert_eq!(
            (to, sent.len()),
            (Destination::Channel(self.thread().unwrap_or(TestApp::CHANNEL)), 0)
        );
        answer
    }

    /// All text the model got, a string for each request.
    fn model_saw(&self) -> Vec<String> {
        let text = |request: &ModelRequest| {
            let text = |message: &ModelMessage| match message {
                ModelMessage::System(text) | ModelMessage::User(text) => text.as_str().to_owned(),
                _ => String::new(),
            };
            request.messages.iter().map(text).collect::<Vec<_>>().join("\n")
        };
        self.test.model.edit(|state| state.requests.iter().map(text).collect())
    }
}

const IN_CHANNEL: Destination = Destination::Channel(TestApp::CHANNEL);
/// On the message with the ID 1.
const IN_THREAD: Destination = Destination::Channel(ChannelId::new(1));
const IN_DM: Destination = Destination::Person(TestApp::OFFICER);

fn mention(id: u64, text: &str) -> PostedMessage {
    PostedMessage { mentions_dobby: true, ..TestApp::posted(id, &format!("<@999> {text}")) }
}

fn in_thread(thread: ChannelId, message: PostedMessage) -> PostedMessage {
    let at = MessageRef { channel: thread, ..message.at };
    PostedMessage { at, parent: Some(TestApp::CHANNEL), ..message }
}

fn dm(id: u64, text: &str) -> PostedMessage {
    PostedMessage { guild: None, author_roles: None, ..TestApp::posted(id, text) }
}

fn says(text: &str) -> ModelReply {
    ModelReply { text: FromModel::received(text), ..ModelReply::default() }
}

fn picks(lane: &str, tools: &[&str]) -> ModelReply {
    says(&json!({"lane": lane, "tools": tools}).to_string())
}

fn calls(names: &[&str]) -> ModelReply {
    let call = |name: &&str| ModelToolCall {
        id: "call-1".into(),
        name: (*name).into(),
        arguments: FromModel::received(r#"{"for": "shirts"}"#),
    };
    ModelReply { tool_calls: names.iter().map(call).collect(), ..ModelReply::default() }
}

fn asks(question: &str) -> ModelReply {
    let mut reply = calls(&["ask"]);
    let arguments = json!({"question": question}).to_string();
    reply.tool_calls[0].arguments = FromModel::received(arguments);
    reply
}

#[tokio::test]
async fn small_talk_needs_one_question_and_knows_what_dobby_can_do() {
    let chat = Chat::new(vec![]).await;
    assert!(chat.ask(1, "").await.contains("Hello"));
    assert!(chat.ask(2, &"long ".repeat(1000)).await.contains("too long"));
    assert!(chat.model_saw().is_empty(), "neither needs the model");

    chat.model_says([says("Dobby can chat! See https://example.org/made-up")]);
    let answer = chat.ask(3, "what can you do?").await;
    assert!(answer.starts_with("Dobby can chat!") && !answer.contains("example.org"), "{answer}");
    let saw = chat.model_saw();
    assert_eq!(saw.len(), 1);
    assert!(saw[0].contains("Ask in your own words") && saw[0].contains("Saturday, 2026-12-26"));
    assert!(saw[0].ends_with("what can you do?"), "without the mention: {}", saw[0]);
}

#[tokio::test]
async fn strangers_and_other_messages_get_nothing_from_the_model() {
    let chat = Chat::new(vec![]).await;
    let stranger = PostedMessage {
        author: TestApp::STRANGER,
        author_roles: Some([].into()),
        ..mention(1, "hi")
    };
    assert_eq!(chat.hear(stranger).await[0].1, ErrorKind::NotAllowed.user_text());
    assert!(chat.hear(TestApp::posted(2, "not for Dobby")).await.is_empty());
    assert!(chat.model_saw().is_empty());
}

#[tokio::test]
async fn a_conversation_goes_on_with_only_the_askers_own_messages() {
    let chat = Chat::new(vec![]).await;
    chat.model_says(["Noted!", "October 3rd.", "Hm?", "What?"].map(says));
    chat.ask(1, "our demo day is October 3rd").await;
    let other = PostedMessage { author: TestApp::STRANGER, ..TestApp::posted(2, "planted words") };
    chat.hear(in_thread(chat.thread().unwrap(), other)).await;
    chat.ask(3, "when is demo day?").await;
    let saw = chat.model_saw().pop().unwrap();
    assert!(saw.contains("Them: our demo day is October 3rd\nDobby: Noted!"), "{saw}");
    assert!(!saw.contains("planted"));

    chat.test.clock.advance(SignedDuration::from_mins(31));
    chat.ask(4, "still there?").await;
    assert!(!chat.model_saw().pop().unwrap().contains("Them:"));
}

#[tokio::test]
async fn deleted_and_edited_words_are_gone_from_later_answers_too() {
    let chat = Chat::new(vec![]).await;
    chat.model_says(["Noted!", "It is 4411.", "Hm?", "Well.", "What?", "Oh."].map(says));
    chat.ask(1, "my locker code is 4411").await;
    chat.test.clock.advance(SignedDuration::from_mins(20));
    chat.ask(2, "what was my code?").await;
    assert!(chat.model_saw().pop().unwrap().contains("Dobby: Noted!"));

    // The first exchange is too old to be used, but the second was made from it.
    chat.test.clock.advance(SignedDuration::from_mins(15));
    chat.test.discord.edit(|state| state.posted.retain(|message| message.at.message.get() != 1));
    chat.ask(3, "and now?").await;
    let saw = chat.model_saw().pop().unwrap();
    assert!(!saw.contains("4411") && !saw.contains("Them:"), "{saw}");

    chat.ask(4, "go on").await;
    assert!(chat.model_saw().pop().unwrap().contains("Them: and now?\nDobby: Hm?"));
    chat.test.discord.edit(|state| {
        let message = state.posted.iter_mut().find(|message| message.at.message.get() == 3);
        let message = message.unwrap();
        message.content = "<@999> other words".into();
        message.edited_at = Some("2026-12-26T12:36:00Z".parse().unwrap());
    });
    chat.ask(5, "and then?").await;
    let saw = chat.model_saw().pop().unwrap();
    assert!(!saw.contains("Hm?") && !saw.contains("Well."), "{saw}");
    chat.ask(6, "and?").await;
    assert!(chat.model_saw().pop().unwrap().contains("Them: and then?\nDobby: What?"));
}

#[tokio::test]
async fn nobody_can_ask_all_day() {
    let chat = Chat::new(vec![]).await;
    chat.model_says((0..21).map(|_| says("Hm.")));
    for id in 1..=20 {
        assert_eq!(chat.ask(id, "hm?").await, "Hm.");
    }
    assert!(chat.ask(21, "hm?").await.contains("a lot of questions"));
    assert_eq!(chat.model_saw().len(), 20);
    chat.test.clock.advance(SignedDuration::from_hours(1));
    assert_eq!(chat.ask(22, "hm?").await, "Hm.");
}

#[tokio::test]
async fn a_private_answer_goes_to_a_dm_and_none_goes_to_the_model() {
    let chat = Chat::with_tools().await;
    chat.model_says([picks("read", &["budget"]), calls(&["budget"])]);
    let sent = chat.hear(mention(1, "how much is left for shirts?")).await;
    assert_eq!((sent[0].0, &*sent[0].1), (IN_DM, "Found $4321 for \"shirts\""));
    assert_eq!((sent[1].0, &*sent[1].1), (IN_THREAD, "I sent you a DM."));

    chat.model_says([picks("read", &["events"]), calls(&["events"])]);
    assert!(chat.ask(2, "any events?").await.contains("Found"));

    chat.model_says([picks("chat", &[]), says("You asked about shirts.")]);
    chat.ask(3, "what did I ask?").await;
    let saw = chat.model_saw();
    assert!(saw.last().unwrap().contains("(Dobby answered with the tool budget)"));
    assert!(saw.iter().all(|text| !text.contains("4321")));

    // In a DM the answer is private already.
    chat.model_says([picks("read", &["budget"]), calls(&["budget"])]);
    let sent = chat.hear(dm(4, "how much is left for shirts?")).await;
    assert_eq!((sent.len(), sent[0].1.contains("4321")), (1, true));

    chat.test.discord.edit(|state| state.closed_dms.insert(TestApp::OFFICER));
    chat.model_says([picks("read", &["budget"]), calls(&["budget"])]);
    let answer = chat.ask(5, "how much is left for shirts?").await;
    assert!(answer.contains("Allow DMs") && !answer.contains("4321"), "{answer}");

    // It may have arrived, so their settings are not to blame.
    chat.test.discord.edit(|state| {
        state.closed_dms.clear();
        state.fail_next_send = Some(ErrorKind::Timeout);
    });
    chat.model_says([picks("read", &["budget"]), calls(&["budget"])]);
    let answer = chat.ask(6, "how much is left for shirts?").await;
    assert!(answer.contains("If it isn't there") && !answer.contains("Allow DMs"), "{answer}");
}

#[tokio::test]
async fn someone_who_lost_the_role_while_waiting_gets_nothing() {
    struct Slow(Arc<FakeDiscord>, Arc<FakeModel>);
    #[async_trait]
    impl Model for Slow {
        async fn complete(&self, request: &ModelRequest) -> Result<ModelReply> {
            self.0.edit(|state| state.members.clear());
            self.1.complete(request).await
        }
    }
    let chat = Chat::with_tools().await;
    let slow = Arc::new(Slow(chat.test.discord.clone(), chat.test.model.clone()));
    let services = Services { model: slow, ..chat.app.services.clone() };
    let mut features = agent::features();
    features.push(Box::new(Tools));
    let registry = Registry::new(&features).unwrap();
    let chat = Chat { test: chat.test, app: Arc::new(App::new(services, registry)) };
    chat.model_says([picks("read", &["budget"]), calls(&["budget"])]);
    let answer = chat.ask(1, "how much is left for shirts?").await;
    assert_eq!(answer, ErrorKind::NotAllowed.user_text());
}

#[tokio::test]
async fn what_the_model_claims_to_have_done_is_never_left_to_stand() {
    let chat = Chat::with_tools().await;
    // Plain text where a tool was due, and a claim worded as a question.
    chat.model_says([picks("change", &["book"]), says("Done! Dobby has booked it.")]);
    let answer = chat.ask(1, "book the room").await;
    assert!(answer.contains("empty-handed") && !answer.contains("booked"), "{answer}");
    chat.model_says([picks("change", &["book"]), asks("Booked! Anything else?")]);
    let answer = chat.ask(2, "book the room").await;
    assert_eq!(answer, "Nothing is done yet. Dobby needs to know first:\nBooked! Anything else?");
    // In small talk, code adds the truth.
    chat.model_says([picks("chat", &[]), says("Done! Dobby has booked it.")]);
    let answer = chat.ask(3, "yes, go ahead").await;
    let correction = "(This answer changed nothing. Whether something was done is on its card.)";
    assert!(answer.ends_with(correction), "{answer}");
    // The model sees its earlier words as people did, so it can't take them for facts.
    chat.model_says([picks("chat", &[]), says("Which one?")]);
    chat.ask(5, "great, and which room?").await;
    let saw = chat.model_saw().pop().unwrap();
    assert!(saw.contains(&format!("Dobby has booked it.\n{correction}")), "{saw}");
    assert!(saw.contains("Dobby needs to know first:\nBooked! Anything else?"), "{saw}");
    chat.model_says([picks("change", &["book"]), asks(" ")]);
    assert!(chat.ask(6, "book the room").await.contains("empty-handed"));
}

#[tokio::test]
async fn what_code_adds_stands_there_once() {
    let first = "Nothing is done yet. Dobby needs to know first:\n";
    let correction = "(This answer changed nothing. Whether something was done is on its card.)";
    let chat = Chat::with_tools().await;
    // The model copies it from its earlier answers.
    chat.model_says([picks("chat", &[]), says(&format!("Dobby has booked it.\n{correction}"))]);
    let answer = chat.ask(1, "is it booked?").await;
    assert_eq!(answer, format!("Dobby has booked it.\n{correction}"));
    // Where nothing was claimed, it goes.
    chat.model_says([picks("chat", &[]), says(&format!("Which room? {correction}"))]);
    assert_eq!(chat.ask(2, "and now?").await, "Which room?");
    let copied = format!("{first}Which room?");
    chat.model_says([picks("clarify", &[]), says(&copied)]);
    assert_eq!(chat.ask(3, "that thing").await, copied);
    chat.model_says([picks("change", &["book"]), asks(&copied)]);
    assert_eq!(chat.ask(4, "book it").await, copied);
    chat.model_says([picks("change", &["book"]), asks(first)]);
    assert!(chat.ask(5, "book it").await.contains("empty-handed"));
}

#[tokio::test]
async fn a_plain_fact_is_corrected_only_after_a_card() {
    let chat = Chat::with_tools().await;
    let fact = "The room was booked for Friday at noon.";
    chat.model_says([picks("chat", &[]), says(fact)]);
    assert_eq!(chat.ask(1, "what about the room?").await, fact);
    chat.model_says([picks("change", &["book"]), calls(&["book"])]);
    let thread = chat.thread().unwrap();
    chat.hear(in_thread(thread, mention(2, "book the room"))).await;
    chat.model_says([picks("chat", &[]), says(fact)]);
    assert!(chat.ask(3, "is it booked?").await.contains("(This answer changed nothing."));
}

#[tokio::test]
async fn why_something_private_failed_is_told_in_a_dm() {
    let chat = Chat::with_tools().await;
    let about_plans = |tool: &str| {
        let mut reply = calls(&[tool]);
        reply.tool_calls[0].arguments = FromModel::received(r#"{"for": "plans"}"#);
        reply
    };
    // What the asker alone confirms, and what only they may read.
    for (id, lane, tool) in [(1, "change", "book"), (2, "read", "budget")] {
        chat.model_says([picks(lane, &[tool]), about_plans(tool)]);
        let place = Destination::Channel(ChannelId::new(id));
        let sent = chat.hear(mention(id, "about the plans")).await;
        assert_eq!(sent, [(IN_DM, SEVERAL.into()), (place, "I sent you a DM.".into())]);
    }
    // In a DM it is simply the answer there.
    chat.model_says([picks("change", &["book"]), about_plans("book")]);
    assert_eq!(chat.hear(dm(3, "about the plans")).await, [(IN_CHANNEL, SEVERAL.into())]);
    // What everyone there may read can fail there.
    chat.model_says([picks("read", &["events"]), about_plans("events")]);
    let place = Destination::Channel(ChannelId::new(4));
    assert_eq!(chat.hear(mention(4, "about the plans")).await, [(place, SEVERAL.into())]);
}

#[tokio::test]
async fn a_change_is_only_proposed() {
    let chat = Chat::with_tools().await;
    chat.model_says([picks("change", &["book"]), calls(&["book"])]);
    let sent = chat.hear(mention(1, "book the room")).await;
    // The card with its buttons goes to them alone.
    assert_eq!(sent[0], (IN_DM, "**Request 1**\nBook it?".into()));
    assert!(sent[1].0 == IN_DM && sent[1].1.contains("Shall I?"), "{sent:?}");
    assert!(
        sent[2].0 == IN_THREAD && sent[2].1 == "I sent you a DM.",
        "as when it fails: {sent:?}"
    );
    assert_eq!(sent.len(), 3);
    // Nobody could see a card in a closed DM. Nothing is booked, and they hear why.
    chat.test.discord.edit(|state| state.closed_dms.insert(TestApp::OFFICER));
    chat.model_says([picks("change", &["book"]), calls(&["book"])]);
    assert!(chat.ask(2, "book the room").await.contains("Allow DMs"));
    // Without buttons nobody could approve it, so it is not even offered.
    let chat = Chat::new(vec![Box::new(Tools)]).await;
    chat.model_says([picks("change", &["book"]), calls(&["book"])]);
    assert_eq!(chat.ask(1, "book the room").await, ErrorKind::NotBuilt.user_text());
}

#[tokio::test]
async fn an_answer_from_memory_uses_only_what_everyone_there_can_see() {
    const BOARD: ChannelId = ChannelId::new(8);
    const MEMBER: UserId = UserId::new(3);
    let chat = Chat::new(memory::features()).await;
    let can_read =
        ChannelAccess { view_channel: true, read_message_history: true, place: Place::Channel };
    chat.test.discord.edit(|state| {
        for id in [TestApp::CHANNEL, BOARD] {
            state.channels.push(ChannelInfo { id, name: "channel".into(), category: None });
            state.access.insert((TestApp::OFFICER, id), can_read);
        }
        // Reads along in the channel, but doesn't see the board's.
        state.access.insert((MEMBER, TestApp::CHANNEL), can_read);
    });
    for (id, channel, text) in
        [(1, TestApp::CHANNEL, "The mixer moves to Friday"), (2, BOARD, "The mixer costs too much")]
    {
        memory::turn_on(&chat.app, GuildId::new(9), channel, TestApp::OFFICER).await.unwrap();
        let message = TestApp::posted(id, text);
        let at = MessageRef { channel, ..message.at };
        chat.app.receive(DiscordEvent::Posted(PostedMessage { at, ..message })).await;
    }
    let ask = || {
        let mut call = calls(&[memory::ASK_TOOL]);
        call.tool_calls[0].arguments = FromModel::received(r#"{"question": "mixer"}"#);
        [picks("read", &[memory::ASK_TOOL]), call]
    };
    let proven = json!({"sentences": [{
        "text": "It is on Friday.",
        "sources": [{"source": 1, "quote": "mixer moves to Friday"}],
    }]});

    chat.model_says(ask());
    chat.model_says([says(&proven.to_string())]);
    let answer = chat.ask(3, "when is it?").await;
    assert!(answer.starts_with("It is on Friday. [1]("), "{answer}");
    let saw = chat.model_saw();
    assert!(saw.last().unwrap().contains("moves to Friday"));
    assert!(saw.iter().all(|text| !text.contains("costs too much")), "{saw:?}");

    // In a DM only the asker reads it, so the board's channel counts too.
    chat.model_says(ask());
    chat.model_says([says(r#"{"sentences": []}"#)]);
    chat.hear(dm(4, "when is it?")).await;
    assert!(chat.model_saw().last().unwrap().contains("costs too much"));
}

#[tokio::test]
async fn the_model_gets_only_the_tools_of_its_lane() {
    let chat = Chat::with_tools().await;
    // It names a tool that was not offered: refused, and nothing is proposed.
    chat.model_says([picks("read", &["events", "book"]), calls(&["book"])]);
    assert!(chat.ask(1, "any events?").await.contains("empty-handed"));
    let offered = chat.test.model.edit(|state| state.requests[1].output.clone());
    assert!(format!("{offered:?}").contains("events") && !format!("{offered:?}").contains("book"));

    chat.model_says([picks("change", &["book"]), calls(&["book", "book"])]);
    assert!(chat.ask(2, "book both rooms").await.contains("one by one"));
    chat.model_says([picks("change", &["book"]), asks("Which room?")]);
    let which = "Nothing is done yet. Dobby needs to know first:\nWhich room?";
    assert_eq!(chat.ask(3, "book it").await, which);
    // Unclear, or no tool of its lane named: it asks, and offers no other tools.
    for (id, picked) in [(4, picks("clarify", &[])), (5, picks("read", &["book"]))] {
        chat.model_says([picked, says("Which room?")]);
        assert_eq!(chat.ask(id, "that thing").await, which);
        assert!(chat.model_saw().pop().unwrap().contains("Ask one short question"));
    }
}

#[tokio::test]
async fn without_the_model_dobby_says_so_briefly() {
    let chat = Chat::with_tools().await;
    assert!(chat.ask(1, "hello?").await.contains("isn't answering"));
    chat.test.model.fail_next(ErrorKind::NotConfigured);
    assert_eq!(chat.ask(2, "hello?").await, ErrorKind::NotConfigured.user_text());
    // Not JSON, twice.
    chat.model_says([says("sure!"), says("{\"lane\": \"fly\", \"tools\": []}")]);
    assert!(chat.ask(3, "hello?").await.contains("isn't answering"));
    // Once is forgiven. Then an empty answer, and one that was cut off.
    chat.model_says([says("sure!"), picks("chat", &[]), says(" ")]);
    assert!(chat.ask(4, "hello?").await.contains("empty-handed"));
    let long = ModelReply { cut_off: true, ..says("Once upon a time") };
    chat.model_says([picks("chat", &[]), long]);
    assert_eq!(chat.ask(5, "a story").await, "Once upon a time… (Dobby ran out of breath there.)");
}

#[tokio::test]
async fn private_values_come_back_and_invented_ones_do_not() {
    /// Repeats the last line it was sent.
    struct Echo;
    #[async_trait]
    impl Model for Echo {
        async fn complete(&self, request: &ModelRequest) -> Result<ModelReply> {
            let Some(ModelMessage::User(text)) = request.messages.last() else {
                return Err(ErrorKind::Internal.into());
            };
            assert!(!text.as_str().contains("robin@"));
            Ok(says(text.as_str().lines().last().unwrap()))
        }
    }
    let chat = Chat::new(vec![]).await;
    let services = Services { model: Arc::new(Echo), ..chat.app.services.clone() };
    let registry = Registry::new(&agent::features()).unwrap();
    let echo = Chat { test: chat.test, app: Arc::new(App::new(services, registry)) };
    assert_eq!(echo.ask(1, "write to robin@example.org").await, "write to robin@example.org");
    // Their own link comes back as a link made by code.
    let answer = echo.ask(2, "open https://example.org/form now").await;
    assert_eq!(answer, "open example.org [1](<https://example.org/form>) now");

    let chat = Chat::new(vec![]).await;
    chat.model_says([says("Write to [[email:00000001:1]]")]);
    assert!(chat.ask(1, "hi").await.contains("empty-handed"));
    chat.model_says([says("A matrix: [[1, 2], [3, 4]]")]);
    assert_eq!(chat.ask(2, "show a matrix").await, "A matrix: [[1, 2], [3, 4]]");
    chat.model_says([says(&"a".repeat(4001))]);
    assert!(chat.ask(3, "talk on").await.contains("empty-handed"));
}

#[tokio::test]
async fn a_slow_model_is_announced_and_one_question_waits_at_a_time() {
    #[derive(Default)]
    struct Slow {
        asked: tokio::sync::Notify,
        answer: tokio::sync::Notify,
    }
    #[async_trait]
    impl Model for Slow {
        fn is_waking(&self) -> bool {
            true
        }

        async fn complete(&self, _: &ModelRequest) -> Result<ModelReply> {
            self.asked.notify_one();
            self.answer.notified().await;
            Ok(says("Awake now."))
        }
    }
    let model = Arc::new(Slow::default());
    let test = TestApp::new(&[]).await;
    let services = Services { model: model.clone(), ..test.app.services.clone() };
    let registry = Registry::new(&agent::features()).unwrap();
    let app = Arc::new(App::new(services, registry));
    let first = app.receive(DiscordEvent::Posted(mention(1, "hi"))).await.unwrap();
    // Time stands still only for this step. Otherwise it would run ahead whenever everything waits for
    // the database, past the limit for the whole answer.
    model.asked.notified().await;
    let mut seconds = 0;
    for (after, said) in [(10, 1), (30, 2)] {
        while test.messages_sent() < said {
            seconds += 1;
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(1)).await;
            tokio::time::resume();
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(seconds + 3 >= after, "{said} after {seconds} seconds");
    }
    for id in [2, 3] {
        let message = mention(id, "hi?");
        test.discord.edit(|state| state.posted.push(message.clone()));
        app.receive(DiscordEvent::Posted(message)).await.unwrap().await.unwrap();
    }
    assert!(test.discord.edit(|state| state.threads.is_empty()), "none for \"one moment\"");
    model.answer.notify_one();
    first.await.unwrap();
    let sent = test
        .discord
        .edit(|state| state.sent.iter().map(|sent| sent.message.text()).collect::<Vec<_>>());
    assert_eq!(sent.len(), 5, "{sent:?}");
    assert!(sent[0].contains("still thinking") && sent[1].contains("waking up"), "{sent:?}");
    assert!(sent[2].contains("One moment") && sent[3].contains("One moment"), "{sent:?}");
    assert_eq!(sent[4], "Awake now.");
}

#[tokio::test(start_paused = true)]
async fn nobody_waits_longer_than_ten_minutes() {
    struct Asleep;
    #[async_trait]
    impl Model for Asleep {
        async fn complete(&self, _: &ModelRequest) -> Result<ModelReply> {
            std::future::pending().await
        }
    }
    let chat = Chat::new(vec![]).await;
    let services = Services { model: Arc::new(Asleep), ..chat.app.services.clone() };
    let registry = Registry::new(&agent::features()).unwrap();
    let chat = Chat { test: chat.test, app: Arc::new(App::new(services, registry)) };
    let sent = chat.hear(mention(1, "hi")).await;
    assert!(sent.last().unwrap().1.contains("isn't answering"), "{sent:?}");
    assert!(!sent.iter().any(|sent| sent.1.contains("waking up")), "nobody knows that: {sent:?}");
}

#[tokio::test]
async fn a_question_that_is_not_sent_does_not_count() {
    /// Rests until the test wakes it.
    #[derive(Default)]
    struct Resting(std::sync::atomic::AtomicBool);
    #[async_trait]
    impl Model for Resting {
        fn ready(&self) -> Result<()> {
            let is_awake = self.0.load(std::sync::atomic::Ordering::Relaxed);
            if is_awake { Ok(()) } else { Err(ErrorKind::Unavailable.into()) }
        }

        async fn complete(&self, _: &ModelRequest) -> Result<ModelReply> {
            self.ready()?;
            Ok(says("Awake."))
        }
    }
    let chat = Chat::new(vec![]).await;
    let model = Arc::new(Resting::default());
    let services = Services { model: model.clone(), ..chat.app.services.clone() };
    let registry = Registry::new(&agent::features()).unwrap();
    let chat = Chat { test: chat.test, app: Arc::new(App::new(services, registry)) };
    for id in 1..=21 {
        assert!(chat.ask(id, "hello?").await.contains("isn't answering"));
    }
    model.0.store(true, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(chat.ask(22, "hello?").await, "Awake.");
}

#[tokio::test]
async fn each_mention_has_a_thread_and_a_conversation_of_its_own() {
    let chat = Chat::new(vec![]).await;
    chat.model_says(["Noted!", "Hello!", "Who?", "October 3rd."].map(says));
    chat.ask(1, "our demo day is October 3rd").await;
    let by_kim = |message| PostedMessage { author: UserId::new(3), ..message };
    let kims = by_kim(PostedMessage { author_name: "Kim".into(), ..mention(2, "hello") });
    let sent = chat.hear(kims).await;
    assert_eq!(sent, [(Destination::Channel(ChannelId::new(2)), "Hello!".into())]);
    let names = chat.test.discord.edit(|state| state.thread_names.values().cloned().collect());
    let names: Vec<String> = names;
    assert_eq!(names, ["Dobby and Sam", "Dobby and Kim"]);

    // Someone else in Sam's thread has their own conversation, and starts no further thread.
    let thread = chat.thread().unwrap();
    let sent = chat.hear(by_kim(in_thread(thread, mention(3, "what did they say?")))).await;
    assert_eq!(sent, [(IN_THREAD, "Who?".into())]);
    assert!(!chat.model_saw().pop().unwrap().contains("October"));
    assert_eq!(chat.test.discord.edit(|state| state.threads.len()), 2);

    // The first question is in the channel above, and the thread still knows it.
    chat.ask(4, "when is demo day?").await;
    let saw = chat.model_saw().pop().unwrap();
    assert!(saw.contains("Them: our demo day is October 3rd\nDobby: Noted!"), "{saw}");
    assert!(!saw.contains("Who?") && !saw.contains("Hello!"), "{saw}");
    // Without a mention nothing happens there either.
    let plain = in_thread(thread, TestApp::posted(5, "thanks"));
    assert!(chat.hear(plain).await.is_empty());
}

#[tokio::test]
async fn an_answer_is_not_lost_without_a_thread() {
    let chat = Chat::new(vec![]).await;
    chat.model_says(["Noted!", "October 3rd.", "Here."].map(says));
    let no_thread = || {
        chat.test.discord.edit(|state| state.fail_next_thread = Some(ErrorKind::NotAllowed));
    };
    no_thread();
    let sent = chat.hear(mention(1, "our demo day is October 3rd")).await;
    assert_eq!(sent, [(IN_CHANNEL, "Noted!".into())]);
    // Then the conversation goes on in the channel.
    no_thread();
    let sent = chat.hear(mention(2, "when is demo day?")).await;
    assert_eq!(sent, [(IN_CHANNEL, "October 3rd.".into())]);
    assert!(chat.model_saw().pop().unwrap().contains("Dobby: Noted!"));
    // There is a thread, but Dobby may not write in it.
    chat.test.discord.edit(|state| state.unwritable.insert(ChannelId::new(3)));
    let sent = chat.hear(mention(3, "where are you?")).await;
    assert_eq!(sent, [(IN_CHANNEL, "Here.".into())]);
}

#[tokio::test]
async fn only_a_question_for_the_model_starts_a_thread() {
    let chat = Chat::new(vec![]).await;
    let threads = || chat.test.discord.edit(|state| state.threads.len());
    let by_stranger = PostedMessage {
        author: TestApp::STRANGER,
        author_roles: Some([].into()),
        ..mention(101, "hi")
    };
    for message in [by_stranger, mention(102, ""), mention(103, &"long ".repeat(1000))] {
        let sent = chat.hear(message).await;
        assert_eq!((sent.len(), sent[0].0), (1, IN_CHANNEL));
    }
    assert_eq!(threads(), 0);

    chat.model_says((0..19).map(|_| says("Hm.")));
    for id in 201..=219 {
        chat.hear(mention(id, "hm?")).await;
    }
    // The model is down: that is said in the thread, where the question can be asked again.
    let sent = chat.hear(mention(220, "hm?")).await;
    assert_eq!(sent[0].0, Destination::Channel(ChannelId::new(220)));
    assert!(sent[0].1.contains("isn't answering"), "{sent:?}");
    assert_eq!(threads(), 20);
    let sent = chat.hear(mention(221, "hm?")).await;
    assert!(sent[0].0 == IN_CHANNEL && sent[0].1.contains("a lot of questions"), "{sent:?}");
    assert_eq!(threads(), 20);
}

#[tokio::test]
async fn an_address_told_in_chat_leads_to_the_command_and_not_to_the_model() {
    let chat = Chat::new(calendar::features()).await;
    let told = "my email is sam@example.org, create a meeting tomorrow at 5";
    for message in [mention(1, told), dm(2, told)] {
        let is_dm = message.guild.is_none();
        let [(_, answer)] = &chat.hear(message).await[..] else { panic!("one answer") };
        assert!(answer.contains("/email") && !answer.contains("sam@"), "{answer}");
        assert!(answer.contains("something else too, please send that again"), "{answer}");
        assert_eq!(answer.contains("Others can read your message"), !is_dm, "{answer}");
    }
    assert!(chat.model_saw().is_empty() && chat.thread().is_none());
}
