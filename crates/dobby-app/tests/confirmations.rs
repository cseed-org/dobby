//! Cards: where they go, who may press what, and how people hear the end.
#![allow(clippy::unwrap_used, clippy::panic)]

use async_trait::async_trait;
use dobby_app::{
    App, Caller, Feature,
    command::Answer,
    features::{confirmations, help},
    jobs::{JobRunner, Runner},
    router::{Plan, Request, RequestKind},
    tool::{ApprovedCall, Effect, Proposal, ToolCall, ToolOutput, ToolSpec, WriteTool},
};
use dobby_core::{
    Error, ErrorKind, Result,
    access::AccessLevel,
    action::{ActionState, ApprovalRule},
    form::{AnswerValue, Answers, Field, FieldKind, Form},
    ids::{ActionId, ChannelId, GuildId, UserId},
    output::{ButtonId, File, LinkPolicy, Message},
    ports::{
        discord::{Attachment, Destination, Member},
        model::ToolDefinition,
    },
    visibility::{ChannelAccess, Place},
};
use dobby_testkit::{TestApp, fakes::SentMessage};
use jiff::SignedDuration;
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::Barrier;

const ASKER: UserId = TestApp::OFFICER;
const SECOND: UserId = UserId::new(3);
const APPROVALS: ChannelId = ChannelId::new(70);

/// Posts a text, alone (`note`) or with a second officer (`post`). Notes what it posted.
#[derive(Clone, Default)]
struct Posts(Arc<Mutex<Vec<String>>>);

impl Feature for Posts {
    fn name(&self) -> &'static str {
        "posts"
    }

    fn tools(&self) -> Vec<ToolSpec> {
        let tool = |name, rule| ToolSpec {
            definition: ToolDefinition { name, description: "Posts", parameters: json!({}) },
            access: AccessLevel::Officer,
            effect: Effect::Write(rule, Box::new(self.clone())),
        };
        let two = ApprovalRule::RequesterAndSecond(AccessLevel::Officer);
        vec![tool("note", ApprovalRule::Requester), tool("post", two)]
    }
}

#[async_trait]
impl WriteTool for Posts {
    async fn prepare(&self, app: &App, call: ToolCall) -> Result<Proposal> {
        let text = call.arguments.0["text"].as_str().unwrap_or_default().to_owned();
        if text.is_empty() {
            return Err(Error::new(ErrorKind::InvalidInput, "preparing a post"));
        }
        let mut card = Message::new("I'd post this:").exact(&text);
        for file in &call.files {
            let bytes = app.services.discord.download(file, 100).await?;
            card = card.file(File::new(file.name.expose(), bytes));
        }
        if text == "a page" {
            let site = LinkPolicy::new(["example.com".to_owned()]);
            card = card.link(site.link("The page", "https://example.com/a")?);
        }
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

    async fn run(&self, app: &App, call: ApprovedCall) -> Result<ToolOutput> {
        let text = call.parameters.0["text"].as_str().unwrap().to_owned();
        match &*text {
            "refused" => return Err(Error::new(ErrorKind::InvalidInput, "posting")),
            "lost" => return Err(Error::new(ErrorKind::Timeout, "posting")),
            "long" => return Ok(Message::new("word ".repeat(700)).into()),
            _ => {}
        }
        let mut posted = text;
        for file in &call.files {
            // As the other service would, from the address.
            let bytes = app.services.discord.download(file, 100).await?;
            posted.push_str(&format!(" with {}", String::from_utf8(bytes).unwrap()));
        }
        self.0.lock().unwrap().push(posted);
        Ok(Message::new("Posted.").into())
    }
}

struct Test {
    test: TestApp,
    posts: Posts,
}

impl Test {
    async fn new() -> Self {
        let posts = Posts::default();
        let mut features = confirmations::features();
        features.extend(help::features());
        features.push(Box::new(posts.clone()));
        let test = TestApp::new(&features).await;
        test.discord.edit(|state| {
            let roles = [TestApp::OFFICER_ROLE].into();
            let member = Member { user: SECOND, display_name: "Kim".into(), roles };
            state.members.insert(SECOND, member);
        });
        Self { test, posts }
    }

    fn in_server() -> Caller {
        let guild = Some(GuildId::new(9));
        Caller { guild, ..TestApp::caller(AccessLevel::Officer) }
    }

    async fn ask(&self, tool: &str, text: &str) -> Message {
        let arguments = json!({"text": text});
        self.test.app.ask_approval(tool, Self::in_server(), arguments, vec![]).await.unwrap()
    }

    fn sent(&self) -> Vec<SentMessage> {
        self.test.discord.edit(|state| state.sent.clone())
    }

    /// The last message with buttons.
    fn card(&self) -> SentMessage {
        self.sent().into_iter().rev().find(|sent| !sent.message.buttons().is_empty()).unwrap()
    }

    fn text(&self, message: &SentMessage) -> String {
        self.sent().iter().find(|sent| sent.at == message.at).unwrap().message.text()
    }

    async fn plan(&self, person: UserId, card: &SentMessage, kind: RequestKind) -> Outcome {
        let level = if person == TestApp::STRANGER { vec![] } else { vec![TestApp::OFFICER_ROLE] };
        let request = Request {
            user: person,
            roles: Some(level.into_iter().collect()),
            channel: card.at.channel,
            guild: Some(GuildId::new(9)),
            kind,
        };
        let run = match self.test.app.plan(request).await {
            Plan::Ask(form) => return Outcome::Form(form),
            Plan::Refuse(message) => return Outcome::Private(message.text()),
            Plan::Reply(_, run) | Plan::Update(run) => run,
        };
        match run.run(&self.test.app).await {
            Answer::Private(message) => Outcome::Private(message.text()),
            Answer::Handled => Outcome::Card(self.text(card)),
            Answer::Message(message) => {
                self.test.app.services.discord.edit(card.at, &message).await.unwrap();
                Outcome::Card(message.text())
            }
        }
    }

    /// Presses a button of the card as it was sent.
    async fn press(&self, person: UserId, card: &SentMessage, label: &str) -> Outcome {
        let button = card.message.buttons().iter().find(|button| button.label == label).unwrap();
        let id = button.id.to_string();
        self.plan(person, card, RequestKind::Button { id, message: card.at }).await
    }

    /// Lets the jobs run after so many minutes.
    async fn later(&self, minutes: i64) {
        let runner = JobRunner::new(Runner::Everyday, Duration::ZERO).unwrap();
        while runner.tick(&self.test.app).await.unwrap() {}
        self.test.clock.advance(SignedDuration::from_mins(minutes));
        while runner.tick(&self.test.app).await.unwrap() {}
    }

    fn dms(&self, person: UserId) -> Vec<String> {
        let mut sent = self.sent();
        sent.retain(|sent| sent.to == Destination::Person(person));
        sent.iter().map(|sent| sent.message.text()).collect()
    }
}

#[derive(Debug)]
enum Outcome {
    /// The card's last message now.
    Card(String),
    /// Only the person who pressed sees it.
    Private(String),
    Form(Form),
}

impl Outcome {
    fn card(self) -> String {
        let Self::Card(text) = self else { panic!("{self:?}") };
        text
    }

    fn private(self) -> String {
        let Self::Private(text) = self else { panic!("{self:?}") };
        text
    }
}

#[tokio::test]
async fn what_one_person_confirms_goes_to_their_dms_and_runs_once() {
    let test = Test::new().await;
    let answer = test.ask("note", "hello").await;
    assert!(answer.text().contains("sent you a DM"));
    let card = test.card();
    assert_eq!(card.to, Destination::Person(ASKER));
    assert!(test.dms(ASKER).iter().any(|text| text.contains("hello")));
    assert!(test.press(TestApp::STRANGER, &card, "Approve").await.private().contains("confirm"));
    assert_eq!(test.press(ASKER, &card, "Approve").await.card(), "**Request 1**\nPosted.");
    assert!(test.press(ASKER, &card, "Approve").await.private().contains("already handled"));
    assert_eq!(*test.posts.0.lock().unwrap(), ["hello"]);
    let sent = test.sent().len();
    test.later(5).await;
    assert_eq!(test.sent().len(), sent, "they saw it, so nobody tells them again");
}

#[tokio::test]
async fn a_public_post_needs_a_second_officer_who_reads_the_same_content() {
    let test = Test::new().await;
    assert!(test.ask("post", "hello").await.text().contains("card above"));
    let card = test.card();
    assert_eq!(card.to, Destination::Channel(TestApp::CHANNEL));
    assert!(test.press(SECOND, &card, "Approve").await.private().contains("confirm it first"));
    assert!(test.press(ASKER, &card, "Approve").await.card().contains("second officer has to"));
    let buttons = test.card().message.buttons().len();
    assert_eq!((test.card().at, buttons), (card.at, 3), "the buttons stay");
    let content = test.sent().iter().filter(|sent| sent.message.text().contains("hello")).count();
    assert_eq!(content, 1, "the content is still there, unchanged");
    assert!(test.press(ASKER, &card, "Approve").await.private().contains("Someone else"));
    assert!(test.press(TestApp::STRANGER, &card, "Approve").await.private().contains("can't"));
    assert!(test.posts.0.lock().unwrap().is_empty());
    assert_eq!(test.press(SECOND, &card, "Approve").await.card(), "**Request 1**\nPosted.");
    assert_eq!(*test.posts.0.lock().unwrap(), ["hello"]);
    let told = test.dms(ASKER);
    assert!(
        told.len() == 1
            && told[0].contains("request 1,")
            && told[0].contains("Done")
            && !told[0].contains("hello"),
        "{told:?}"
    );
}

#[tokio::test]
async fn cards_for_two_go_to_the_approvals_channel_if_the_asker_sees_it() {
    let test = Test::new().await;
    let app = &test.test.app;
    let set = async |channel| {
        let settings = app.services.store.settings();
        settings
            .set(&confirmations::APPROVALS_CHANNEL, &Some(channel), None, app.now())
            .await
            .unwrap();
    };
    let dm = TestApp::caller(AccessLevel::Officer);
    let ask = |caller| app.ask_approval("post", caller, json!({"text": "hello"}), vec![]);
    assert_eq!(ask(dm).await.unwrap_err().kind(), ErrorKind::NotConfigured);
    set(APPROVALS).await;
    assert_eq!(ask(Test::in_server()).await.unwrap_err().kind(), ErrorKind::NotAllowed);
    assert!(test.sent().is_empty());
    test.test.discord.edit(|state| {
        let place = Place::Channel;
        let access = ChannelAccess { view_channel: true, read_message_history: true, place };
        state.access.insert((ASKER, APPROVALS), access);
    });
    let answer = ask(Test::in_server()).await.unwrap();
    assert!(answer.text().contains("Open the card"), "{}", answer.text());
    assert_eq!(test.card().to, Destination::Channel(APPROVALS));
    // From a DM there is no server to link to, but they learn where the card is.
    let answer = ask(dm).await.unwrap();
    assert!(answer.text().contains(&format!("<#{APPROVALS}>")), "{}", answer.text());
    assert_eq!(test.card().to, Destination::Channel(APPROVALS));
}

#[tokio::test]
async fn only_a_channel_for_officers_can_be_chosen_for_approvals() {
    let test = Test::new().await;
    let app = &test.test.app;
    let chosen = async || {
        app.services.store.settings().get(&confirmations::APPROVALS_CHANNEL).await.unwrap()
    };
    let see = |person| {
        let place = Place::Channel;
        let access = ChannelAccess { view_channel: true, read_message_history: true, place };
        test.test.discord.edit(|state| state.access.insert((person, APPROVALS), access));
    };
    see(ASKER);
    see(TestApp::STRANGER);
    let refused = app.set_approvals_channel(Some(APPROVALS), ASKER).await.unwrap_err();
    assert!(refused.user_text().contains("officers only"), "{}", refused.user_text());
    assert_eq!(chosen().await, None);
    test.test.discord.edit(|state| state.access.remove(&(TestApp::STRANGER, APPROVALS)));
    app.set_approvals_channel(Some(APPROVALS), ASKER).await.unwrap();
    assert_eq!(chosen().await, Some(Some(APPROVALS)));
    test.ask("post", "hello").await;
    assert_eq!(test.card().to, Destination::Channel(APPROVALS));
    app.set_approvals_channel(None, ASKER).await.unwrap();
    test.ask("post", "hello").await;
    assert_eq!(test.card().to, Destination::Channel(TestApp::CHANNEL));
}

#[tokio::test]
async fn two_cards_at_once_do_not_mix_and_say_what_they_are_for() {
    let test = Test::new().await;
    let ask = |user, word: &str| {
        let (app, text) = (Arc::clone(&test.test.app), word.repeat(1500));
        let caller = Caller { user, ..Test::in_server() };
        tokio::spawn(async move {
            app.ask_approval("post", caller, json!({"text": text}), vec![]).await.unwrap()
        })
    };
    let hold = Arc::new(Barrier::new(2));
    test.test.discord.edit(|state| state.hold_next_send = Some(Arc::clone(&hold)));
    let sam = ask(ASKER, "helo ");
    hold.wait().await;
    // Only the first message of Sam's card is there. Kim's request gets all the time it needs.
    let kim = ask(SECOND, "hiya ");
    let actions = test.test.app.services.store.actions();
    while actions.get(ActionId::new(2)).await.unwrap().is_none() {}
    for _ in 0..100 {
        // Takes its turn after what Kim's request asked of the database.
        actions.expire(test.test.app.now()).await.unwrap();
    }
    assert_eq!(test.sent().len(), 1, "Kim's card waits");
    hold.wait().await;
    sam.await.unwrap();
    kim.await.unwrap();
    let texts: Vec<_> = test.sent().iter().map(|sent| sent.message.text()).collect();
    let end = texts.iter().position(|text| text.contains("Shall I?")).unwrap() + 1;
    for card in [&texts[..end], &texts[end..]] {
        let (first, last) = (&card[0], &card[card.len() - 1]);
        let number = first.lines().next().unwrap();
        assert!(number.starts_with("**Request ") && last.starts_with(number), "{first} {last}");
        assert!(card.len() > 3 && last.contains("Shall I?"));
        let has = |word: &str| card.iter().any(|text| text.contains(word));
        assert_ne!(has("helo"), has("hiya"), "one card's content");
    }
}

#[tokio::test]
async fn no_card_goes_to_an_approvals_channel_that_others_can_read_by_now() {
    let test = Test::new().await;
    let app = &test.test.app;
    let see = |person| {
        let place = Place::Channel;
        let access = ChannelAccess { view_channel: true, read_message_history: true, place };
        test.test.discord.edit(|state| state.access.insert((person, APPROVALS), access));
    };
    see(ASKER);
    app.set_approvals_channel(Some(APPROVALS), ASKER).await.unwrap();
    test.ask("post", "helo").await;
    let old = test.card();
    see(TestApp::STRANGER);
    let sent = test.sent().len();
    assert!(test.edit(&old, "hello").await.private().contains("Ask an admin"));
    // Also from that channel itself.
    for channel in [TestApp::CHANNEL, APPROVALS] {
        let caller = Caller { channel, ..Test::in_server() };
        let asked = app.ask_approval("post", caller, json!({"text": "hello"}), vec![]).await;
        assert!(asked.unwrap_err().user_text().contains("Ask an admin"));
    }
    assert_eq!(test.sent().len(), sent, "nothing is posted anywhere else either");
    let actions = app.services.store.actions();
    assert!(actions.get(ActionId::new(2)).await.unwrap().is_none(), "and nothing is stored");
    // Nothing is lost: the old card can still be edited when the channel is private again.
    test.test.discord.edit(|state| state.access.remove(&(TestApp::STRANGER, APPROVALS)));
    assert!(test.edit(&old, "hello").await.card().contains("new card"));
}

#[tokio::test]
async fn an_edited_card_goes_to_the_approvals_channel_of_now() {
    let test = Test::new().await;
    let app = &test.test.app;
    let another = ChannelId::new(71);
    for channel in [APPROVALS, another] {
        let place = Place::Channel;
        let access = ChannelAccess { view_channel: true, read_message_history: true, place };
        test.test.discord.edit(|state| state.access.insert((ASKER, channel), access));
    }
    test.ask("post", "helo").await;
    for (channel, text) in [(APPROVALS, "hello"), (another, "hello all")] {
        app.set_approvals_channel(Some(channel), ASKER).await.unwrap();
        let old = test.card();
        let told = test.edit(&old, text).await.card();
        assert!(told.contains(&format!("in <#{channel}>")) && told.contains("Open the card"));
        assert_eq!(test.card().to, Destination::Channel(channel));
    }
    // Without a chosen channel, it stays where the old one is.
    app.set_approvals_channel(None, ASKER).await.unwrap();
    assert!(test.edit(&test.card(), "bye").await.card().contains("below"));
    assert_eq!(test.card().to, Destination::Channel(another));
}

#[tokio::test]
async fn an_expired_card_in_their_dms_is_enough() {
    let test = Test::new().await;
    test.ask("note", "hello").await;
    let (card, sent) = (test.card(), test.sent().len());
    test.later(24 * 60).await;
    test.later(2).await;
    assert!(test.text(&card).contains("in time"));
    assert_eq!(test.sent().len(), sent, "nothing happened, so no message says it again");
}

#[tokio::test]
async fn only_the_asker_can_skip_or_edit() {
    let test = Test::new().await;
    test.ask("post", "hello").await;
    let card = test.card();
    assert!(test.press(SECOND, &card, "Skip").await.private().contains("Only the person"));
    assert!(test.press(SECOND, &card, "Edit").await.private().contains("Only the person"));
    assert!(test.press(ASKER, &card, "Skip").await.card().contains("Skipped"));
    assert!(test.press(ASKER, &card, "Approve").await.private().contains("already handled"));
    let sent = test.sent().len();
    test.later(5).await;
    assert_eq!(test.sent().len(), sent);
    assert!(test.posts.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn an_edit_makes_a_new_card_that_needs_every_approval_again() {
    let test = Test::new().await;
    test.ask("post", "helo").await;
    let old = test.card();
    test.press(ASKER, &old, "Approve").await.card();
    let Outcome::Form(form) = test.press(ASKER, &old, "Edit").await else { panic!() };
    assert_eq!(form.fields()[0].kind, FieldKind::Text("helo".into()));
    let submit = |text: &str| {
        let answers = Answers::new([("text".to_owned(), AnswerValue::Text(text.into()))]);
        let kind = RequestKind::Form { id: form.id.to_string(), answers, message: Some(old.at) };
        test.plan(ASKER, &old, kind)
    };
    // A bad edit leaves the old card as it was.
    submit("").await.private();
    assert_eq!(test.card().at, old.at);
    assert!(submit("hello").await.card().contains("new card"));
    let new = test.card();
    assert_ne!(new.at, old.at);
    assert!(test.press(SECOND, &old, "Approve").await.private().contains("already handled"));
    assert!(test.press(SECOND, &new, "Approve").await.private().contains("confirm it first"));
    test.press(ASKER, &new, "Approve").await.card();
    test.press(SECOND, &new, "Approve").await.card();
    assert_eq!(*test.posts.0.lock().unwrap(), ["hello"]);
    submit("again").await.private();
}

#[tokio::test]
async fn a_failure_says_whether_anything_happened() {
    let test = Test::new().await;
    for (text, expected) in [("refused", "nothing was changed"), ("lost", "can't tell whether")] {
        test.ask("note", text).await;
        let shown = test.press(ASKER, &test.card(), "Approve").await.card();
        assert!(shown.contains(expected), "{shown}");
        assert!(test.sent().last().unwrap().message.buttons().is_empty());
    }
}

#[tokio::test]
async fn closed_dms_leave_no_card_behind() {
    let test = Test::new().await;
    test.test.discord.edit(|state| state.closed_dms.insert(ASKER));
    let arguments = json!({"text": "hello"});
    let asked = test.test.app.ask_approval("note", Test::in_server(), arguments, vec![]).await;
    assert!(asked.unwrap_err().user_text().contains("Allow DMs"));
    let actions = test.test.app.services.store.actions();
    let state = actions.get(ActionId::new(1)).await.unwrap().unwrap().state;
    assert_eq!(state, ActionState::Cancelled);
}

#[tokio::test]
async fn a_card_nobody_approved_expires_and_the_asker_hears_it_once() {
    let test = Test::new().await;
    test.ask("post", "hello").await;
    let card = test.card();
    test.later(24 * 60).await;
    assert!(test.press(ASKER, &card, "Approve").await.private().contains("expired"));
    // Discord is away for a moment.
    test.test.discord.fail_next(ErrorKind::Unavailable);
    test.later(2).await;
    test.later(2).await;
    assert!(test.text(&card).contains("in time"));
    let told = test.dms(ASKER);
    assert!(told.len() == 1 && told[0].contains("in time"), "{told:?}");
    test.later(60).await;
    assert_eq!(test.dms(ASKER).len(), 1);
}

#[tokio::test]
async fn an_action_that_a_restart_cut_off_is_told_as_unknown() {
    let test = Test::new().await;
    test.ask("note", "hello").await;
    let card = test.card();
    let id = card.message.buttons()[0].id.to_string();
    let nonce = dobby_store::Nonce::new(id.rsplit(':').next().unwrap());
    let actions = test.test.app.services.store.actions();
    let (id, now, level) = (ActionId::new(1), test.test.app.now(), AccessLevel::Officer);
    actions.approve(id, nonce, ASKER, level, now).await.unwrap();
    actions.recover(now).await.unwrap();
    test.later(2).await;
    assert!(test.text(&card).contains("can't tell whether"));
    // Nobody is notified of an edited card, so they get a message too.
    let last = test.sent().pop().unwrap();
    assert!(last.at != card.at && last.to == Destination::Person(ASKER));
    assert!(last.message.text().contains("can't tell whether"));
}

#[tokio::test]
async fn the_content_is_forgotten_after_a_month() {
    let test = Test::new().await;
    test.ask("note", "hello").await;
    test.press(ASKER, &test.card(), "Skip").await.card();
    let stored = async || {
        let actions = test.test.app.services.store.actions();
        actions.get(ActionId::new(1)).await.unwrap().unwrap().parameters.as_json().to_owned()
    };
    test.later(29 * 24 * 60).await;
    assert!(stored().await.contains("hello"));
    test.later(2 * 24 * 60).await;
    assert_eq!(stored().await, "{}");
}

#[tokio::test]
async fn help_lists_what_the_person_can_use() {
    let test = Test::new().await;
    let kind = RequestKind::Command { name: "help".into(), options: vec![], resolved: None };
    let request = Request {
        user: TestApp::STRANGER,
        roles: Some([].into()),
        channel: TestApp::CHANNEL,
        guild: Some(GuildId::new(9)),
        kind,
    };
    let plan = test.test.app.plan(request).await;
    let Plan::Reply(dobby_core::output::Visibility::Private, run) = plan else { panic!() };
    let Answer::Message(message) = run.run(&test.test.app).await else { panic!() };
    assert!(message.text().contains("`/help`"));
}

#[tokio::test]
async fn a_private_answer_moves_to_dms_only_from_the_server() {
    let test = Test::new().await;
    let app = &test.test.app;
    let dm = TestApp::caller(AccessLevel::Officer);
    let answer = app.answer_in_dm(dm, Message::new("private")).await.unwrap();
    assert!(answer.text() == "private" && test.sent().is_empty());
    let answer = app.answer_in_dm(Test::in_server(), Message::new("private")).await.unwrap();
    assert!(!answer.text().contains("private"));
    assert_eq!(test.dms(ASKER), ["private"]);
}

impl Test {
    /// Asks for a post with a picture that someone attached.
    async fn ask_with_picture(&self, text: &str) {
        let url = "https://cdn.discordapp.com/synthetic.jpg";
        self.test.discord.edit(|state| state.files.insert(url.into(), b"a picture".to_vec()));
        let picture = Attachment {
            name: "synthetic.jpg".into(),
            url: url.into(),
            content_type: None,
            bytes: 9,
        };
        let (app, arguments) = (&self.test.app, json!({"text": text}));
        app.ask_approval("post", Self::in_server(), arguments, vec![picture]).await.unwrap();
        // What they attached may be gone by the time of the approval.
        self.test.discord.edit(|state| state.files.remove(url));
    }

    async fn edit(&self, card: &SentMessage, text: &str) -> Outcome {
        let Outcome::Form(form) = self.press(ASKER, card, "Edit").await else { panic!() };
        let answers = Answers::new([("text".to_owned(), AnswerValue::Text(text.into()))]);
        let kind = RequestKind::Form { id: form.id.to_string(), answers, message: Some(card.at) };
        self.plan(ASKER, card, kind).await
    }

    async fn approve_twice(&self, card: &SentMessage) -> String {
        self.press(ASKER, card, "Approve").await.card();
        assert_eq!(self.card().message.files(), card.message.files(), "both see the same files");
        self.press(SECOND, card, "Approve").await.card()
    }
}

#[tokio::test]
async fn the_picture_on_the_card_is_the_one_that_is_posted_also_after_an_edit() {
    let test = Test::new().await;
    test.ask_with_picture("helo").await;
    let old = test.card();
    assert_eq!(old.message.files()[0].bytes(), b"a picture");
    assert!(test.edit(&old, "hello").await.card().contains("new card"));
    let new = test.card();
    assert_ne!(new.at, old.at);
    assert_eq!(test.approve_twice(&new).await, "**Request 2**\nPosted.");
    assert_eq!(*test.posts.0.lock().unwrap(), ["hello with a picture"]);
}

#[tokio::test]
async fn without_the_picture_on_the_card_nothing_is_posted() {
    for is_deleted in [true, false] {
        let test = Test::new().await;
        test.ask_with_picture("hello").await;
        let card = test.card();
        test.press(ASKER, &card, "Approve").await.card();
        test.test.discord.edit(|state| {
            if is_deleted {
                state.sent.retain(|sent| sent.at != card.at);
            } else {
                state.fail_next_read = Some(ErrorKind::Unavailable);
            }
        });
        let id = card.message.buttons()[0].id.to_string();
        let nonce = dobby_store::Nonce::new(id.rsplit(':').next().unwrap());
        let (app, level) = (&test.test.app, AccessLevel::Officer);
        let actions = app.services.store.actions();
        let approved = actions.approve(ActionId::new(1), nonce, SECOND, level, app.now()).await;
        let dobby_store::Approval::Claimed(claimed) = approved.unwrap() else { panic!() };
        let (state, result) = app.execute(claimed).await;
        assert_eq!(state, ActionState::Failed);
        assert!(result.unwrap_err().user_text().contains("files on the card"));
        assert!(test.posts.0.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn an_edit_never_loses_the_picture() {
    let test = Test::new().await;
    test.ask_with_picture("helo").await;
    let old = test.card();
    test.test.discord.edit(|state| state.fail_next_read = Some(ErrorKind::Unavailable));
    test.edit(&old, "hello").await.private();
    assert_eq!(test.card().at, old.at, "there is no new card, and the old one still works");
    assert!(test.edit(&old, "hello").await.card().contains("new card"));
    assert_eq!(test.card().message.files()[0].bytes(), b"a picture");
}

#[tokio::test]
async fn a_link_on_a_card_is_still_there_for_the_second_officer() {
    let test = Test::new().await;
    test.ask("post", "a page").await;
    test.press(ASKER, &test.card(), "Approve").await.card();
    let shown: Vec<_> = test.sent().iter().map(|sent| sent.message.text()).collect();
    assert!(shown.iter().any(|text| text.contains("(<https://example.com/a>)")), "{shown:?}");
}

#[tokio::test]
async fn a_long_result_follows_the_card() {
    let test = Test::new().await;
    test.ask("note", "long").await;
    let card = test.card();
    // The card can't be changed while it runs, which stops nothing.
    test.test.discord.fail_next(ErrorKind::Unavailable);
    assert_eq!(test.press(ASKER, &card, "Approve").await.card(), "**Request 1**\nDone.");
    assert!(test.sent().last().unwrap().message.text().contains("word"));
}

impl Test {
    async fn state(&self, id: i64) -> ActionState {
        let actions = self.test.app.services.store.actions();
        actions.get(ActionId::new(id)).await.unwrap().unwrap().state
    }

    /// An approvals channel that is right for the asker, but where Dobby may not write any more.
    async fn choose_unwritable(&self) {
        let place = Place::Channel;
        let access = ChannelAccess { view_channel: true, read_message_history: true, place };
        self.test.discord.edit(|state| state.access.insert((ASKER, APPROVALS), access));
        self.test.app.set_approvals_channel(Some(APPROVALS), ASKER).await.unwrap();
        self.test.discord.edit(|state| state.unwritable.insert(APPROVALS));
    }

    /// Edits request 1, and does `meanwhile` when all of the new content is there but no button.
    async fn edit_and(&self, old: &SentMessage, meanwhile: impl Future<Output = ()>) -> Outcome {
        let hold = Arc::new(Barrier::new(2));
        let hold_next = || {
            let hold = Some(Arc::clone(&hold));
            self.test.discord.edit(|state| state.hold_next_send = hold);
        };
        hold_next();
        let (outcome, ()) = tokio::join!(self.edit(old, "hello"), async {
            hold.wait().await;
            hold_next();
            hold.wait().await;
            // The second message is the text itself.
            hold.wait().await;
            assert!(self.sent().last().unwrap().message.text().contains("hello"));
            assert_eq!(self.card().at, old.at, "no new button yet");
            meanwhile.await;
            hold.wait().await;
        });
        outcome
    }
}

#[tokio::test]
async fn an_edit_that_cannot_be_sent_leaves_the_old_card_and_its_approval() {
    for is_refused in [true, false] {
        let test = Test::new().await;
        test.ask("post", "helo").await;
        let old = test.card();
        let shown = test.press(ASKER, &old, "Approve").await.card();
        if is_refused {
            test.choose_unwritable().await;
        } else {
            test.test.discord.edit(|state| state.fail_next_send = Some(ErrorKind::Unavailable));
        }
        let told = test.edit(&old, "hello").await.private();
        assert_eq!(told.contains("can't write in the approvals channel"), is_refused, "{told}");
        assert_eq!(test.text(&old), shown, "the old card is as it was");
        assert_eq!(test.state(2).await, ActionState::Cancelled);
        assert_eq!(test.press(SECOND, &old, "Approve").await.card(), "**Request 1**\nPosted.");
        assert_eq!(*test.posts.0.lock().unwrap(), ["helo"]);
    }
}

#[tokio::test]
async fn a_new_request_says_when_dobby_cannot_write_in_the_approvals_channel() {
    let test = Test::new().await;
    test.choose_unwritable().await;
    let arguments = json!({"text": "hello"});
    let asked = test.test.app.ask_approval("post", Test::in_server(), arguments, vec![]).await;
    let told = asked.unwrap_err();
    assert_eq!(told.user_text(), "Dobby can't write in the approvals channel. Ask an admin.");
    assert!(test.sent().is_empty());
    assert_eq!(test.state(1).await, ActionState::Cancelled);
    // It can't be chosen either.
    let again = test.test.app.set_approvals_channel(Some(APPROVALS), ASKER).await.unwrap_err();
    assert!(again.user_text().contains("can't use that channel"), "{}", again.user_text());
}

#[tokio::test]
async fn an_edit_whose_buttons_cannot_be_sent_leaves_no_card_that_works() {
    let test = Test::new().await;
    test.ask("post", "helo").await;
    let old = test.card();
    let told = test.edit_and(&old, async {
        assert_eq!(test.state(1).await, ActionState::Pending, "the old card still works");
        test.test.discord.edit(|state| state.fail_next_send = Some(ErrorKind::Unavailable));
    });
    let told = told.await.card();
    assert!(told.contains("This card is closed: ask again."), "{told}");
    for id in [1, 2] {
        assert_eq!(test.state(id).await, ActionState::Cancelled);
    }
    assert!(test.press(ASKER, &old, "Approve").await.private().contains("already handled"));
    assert!(test.posts.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn an_approval_during_an_edit_counts_and_the_new_card_gets_no_buttons() {
    let test = Test::new().await;
    test.ask("post", "helo").await;
    let old = test.card();
    test.press(ASKER, &old, "Approve").await.card();
    let told = test.edit_and(&old, async {
        assert_eq!(test.press(SECOND, &old, "Approve").await.card(), "**Request 1**\nPosted.");
    });
    assert!(told.await.private().contains("already handled"));
    assert_eq!(*test.posts.0.lock().unwrap(), ["helo"], "what was approved, once");
    let last = test.sent().pop().unwrap().message;
    assert!(last.text().contains("**Request 2**") && last.text().contains("closed"));
    assert!(last.buttons().is_empty());
    assert_eq!(test.state(2).await, ActionState::Cancelled);
}

#[tokio::test]
async fn made_up_buttons_do_nothing() {
    let test = Test::new().await;
    test.ask("post", "hello").await;
    let card = test.card();
    let real = card.message.buttons()[0].id.clone();
    for (action, argument) in
        [("other", &*real.argument), ("approve", "x"), ("approve", "x:y"), ("approve", "1:y")]
    {
        let id = ButtonId::new("confirmations", action, argument).unwrap().to_string();
        test.plan(ASKER, &card, RequestKind::Button { id, message: card.at }).await.private();
    }
    assert!(test.posts.0.lock().unwrap().is_empty());
    assert!(test.press(ASKER, &card, "Approve").await.card().contains("second officer has to"));
}

#[tokio::test]
async fn an_expired_card_that_was_deleted_still_gets_its_asker_told() {
    let test = Test::new().await;
    test.ask("post", "hello").await;
    let card = test.card();
    test.test.discord.edit(|state| state.sent.retain(|sent| sent.at != card.at));
    test.later(24 * 60).await;
    test.later(2).await;
    let told = test.dms(ASKER);
    assert!(told.len() == 1 && told[0].contains("in time"), "{told:?}");
}

#[tokio::test]
async fn a_card_goes_into_the_thread_of_its_request() {
    let test = Test::new().await;
    let thread = ChannelId::new(71);
    let caller = Caller { thread: Some(thread), ..Test::in_server() };
    let ask = async |caller| {
        let text = json!({"text": "hello"});
        let answer = test.test.app.ask_approval("post", caller, text, vec![]).await.unwrap();
        (answer.text(), test.sent().last().unwrap().to)
    };
    let (answer, to) = ask(caller).await;
    assert!(answer.contains("card above"), "{answer}");
    assert_eq!(to, Destination::Channel(thread));
    assert!(test.sent().iter().all(|sent| sent.to == to), "all of the card");

    // It must not get lost if the thread takes no messages.
    test.test.discord.edit(|state| state.unwritable.insert(thread));
    let (answer, to) = ask(caller).await;
    assert!(answer.contains(&format!("card in <#{}>", TestApp::CHANNEL)), "{answer}");
    assert_eq!(to, Destination::Channel(TestApp::CHANNEL));
    // A channel for approvals comes first, also when it is the one they asked in. The thread has no
    // card then, so the answer there says where it is.
    test.test.discord.edit(|state| {
        state.unwritable.clear();
        let place = Place::Channel;
        let access = ChannelAccess { view_channel: true, read_message_history: true, place };
        state.access.insert((ASKER, APPROVALS), access);
    });
    test.test.app.set_approvals_channel(Some(APPROVALS), ASKER).await.unwrap();
    for channel in [TestApp::CHANNEL, APPROVALS] {
        let (answer, to) = ask(Caller { channel, ..caller }).await;
        assert!(answer.contains(&format!("card in <#{APPROVALS}>")), "{answer}");
        assert_eq!(to, Destination::Channel(APPROVALS));
    }
}
