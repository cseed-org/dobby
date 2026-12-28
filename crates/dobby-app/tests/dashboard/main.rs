//! What Dobby does with the officer dashboard, on the fakes and a real database.
#![allow(clippy::unwrap_used, clippy::panic)]

mod address;
mod agenda;
mod calendar;
mod countdown;
mod guests;
mod onboarding;
mod requests;
mod restore;
mod status;

use dobby_app::{
    Feature,
    command::Answer,
    dashboard,
    features::{self, confirmations},
    jobs::{JobRunner, Runner},
    router::{Plan, Request, RequestKind},
};
use dobby_core::{
    form::{AnswerValue, Answers, FieldKind},
    ids::{ChannelId, GuildId, MessageId, UserId},
    ports::{
        dashboard::{ChangeKind, Changed},
        discord::{Attachment, Destination, DiscordEvent, MessageRef, PostedMessage},
    },
};
use dobby_testkit::{
    TestApp,
    fakes::{FakeDashboard, SentMessage},
};
use jiff::SignedDuration;
use std::time::Duration;
use twilight_model::application::interaction::application_command::{
    CommandDataOption, CommandOptionValue,
};

const OFFICER: UserId = TestApp::OFFICER;
/// The fake gives a DM the person's ID.
const DM: ChannelId = ChannelId::new(OFFICER.get());
/// The ID of the person's message `id`. As in Discord, a later message has a higher ID: the fake gives
/// what Dobby sends the next one after all it knows, so each message leaves room for Dobby's answers.
const fn later(id: u64) -> u64 {
    2_000_000 + id * 1000
}

fn all_features() -> Vec<Box<dyn Feature>> {
    let lists: [Vec<Box<dyn Feature>>; 6] = [
        confirmations::features(),
        features::requests::features(),
        features::countdown::features(),
        features::calendar::features(),
        features::onboarding::features(),
        dashboard::features(),
    ];
    lists.into_iter().flatten().collect()
}

struct World {
    test: TestApp,
}

impl World {
    /// The officer has an account on the dashboard too.
    async fn new() -> Self {
        let test = TestApp::new(&all_features()).await;
        test.dashboard.edit(|state| state.officers.push(FakeDashboard::officer("u1", OFFICER)));
        Self { test }
    }

    async fn request(&self, guild: Option<GuildId>, kind: RequestKind) -> Result<String, String> {
        let roles = Some([TestApp::OFFICER_ROLE].into());
        let channel = if guild.is_some() { TestApp::CHANNEL } else { DM };
        let request = Request { user: OFFICER, roles, channel, parent: None, guild, kind };
        let run = match self.test.app.plan(request).await {
            Plan::Reply(_, run) | Plan::Update(run) => run,
            Plan::Refuse(message) => return Err(message.text()),
            Plan::Ask(_) => return Err("a form".into()),
        };
        match run.run(&self.test.app).await {
            Answer::Message(message) => Ok(message.text()),
            Answer::Private(message) => Err(message.text()),
            Answer::Handled => Ok(String::new()),
        }
    }

    /// A command in the server.
    async fn command(&self, name: &str, option: Option<(&str, &str)>) -> String {
        let options = option.map(|(name, value)| CommandDataOption {
            name: name.into(),
            value: CommandOptionValue::String(value.into()),
        });
        let options = options.into_iter().collect();
        let kind = RequestKind::Command { name: name.into(), options, resolved: None };
        self.request(Some(GuildId::new(9)), kind).await.unwrap_or_else(|refusal| refusal)
    }

    /// Message `id` of the person, later than everything Dobby sends.
    fn dm(id: u64, text: &str) -> PostedMessage {
        PostedMessage {
            at: MessageRef { channel: DM, message: MessageId::new(later(id)) },
            guild: None,
            author_roles: None,
            ..TestApp::posted(id, text)
        }
    }

    /// Writes to Dobby in the DM, and returns what it answered.
    async fn post(&self, message: PostedMessage) -> String {
        let before = self.sent().len();
        self.test.discord.edit(|state| state.posted.push(message.clone()));
        if let Some(work) = self.test.app.receive(DiscordEvent::Posted(message)).await {
            work.await.unwrap();
        }
        self.sent()[before..].iter().map(|sent| sent.message.text()).collect::<Vec<_>>().join("\n")
    }

    async fn say(&self, id: u64, text: &str) -> String {
        self.post(Self::dm(id, text)).await
    }

    async fn send_file(&self, id: u64, name: &str, bytes: &[u8]) -> String {
        let url = format!("https://files.example/{id}");
        self.test.discord.edit(|state| state.files.insert(url.clone(), bytes.to_vec()));
        let file = Attachment {
            name: name.into(),
            url: url.into(),
            content_type: None,
            bytes: bytes.len() as u64,
        };
        self.post(PostedMessage { attachments: vec![file], ..Self::dm(id, "") }).await
    }

    fn sent(&self) -> Vec<SentMessage> {
        self.test.discord.edit(|state| state.sent.clone())
    }

    fn sent_to(&self, to: Destination) -> Vec<String> {
        let sent = self.sent().into_iter().filter(|sent| sent.to == to);
        sent.map(|sent| sent.message.text()).collect()
    }

    /// The last card, and what a press of its button asks.
    fn card(&self, label: &str) -> (SentMessage, RequestKind) {
        let mut sent = self.sent();
        sent.retain(|sent| !sent.message.buttons().is_empty());
        let card = sent.pop().unwrap();
        let button = card.message.buttons().iter().find(|button| button.label == label);
        let kind = RequestKind::Button { id: button.unwrap().id.to_string(), message: card.at };
        (card, kind)
    }

    /// Changes fields in the last card's form and leaves the others as they are filled in. Returns
    /// the new card, or why there is none.
    async fn edit(&self, changes: &[(&str, &str)]) -> Result<String, String> {
        let (card, kind) = self.card("Edit");
        let request = Request {
            user: OFFICER,
            roles: Some([TestApp::OFFICER_ROLE].into()),
            channel: DM,
            parent: None,
            guild: None,
            kind,
        };
        let Plan::Ask(form) = self.test.app.plan(request).await else { panic!("no form") };
        let filled = form.fields().iter().map(|field| {
            let (FieldKind::Line(now) | FieldKind::Text(now)) = &field.kind else { panic!() };
            let change = changes.iter().find(|(name, _)| *name == field.name);
            let text = change.map_or(now.expose(), |(_, text)| text);
            (field.name.to_owned(), AnswerValue::Text(text.to_owned()))
        });
        let answers = Answers::new(filled.collect::<Vec<_>>());
        let id = form.id.to_string();
        let kind = RequestKind::Form { id, answers, message: Some(card.at) };
        let before = self.sent().len();
        self.request(None, kind).await?;
        // A card is several messages, and only the last one has the buttons.
        Ok(self.sent()[before..].iter().map(|sent| sent.message.text()).collect())
    }

    /// Approves the last card, and returns what is there afterwards.
    async fn approve(&self) -> String {
        let (card, kind) = self.card("Approve");
        let answer = self.request(None, kind).await.unwrap_or_else(|refusal| refusal);
        if !answer.is_empty() {
            return answer;
        }
        self.sent().iter().find(|sent| sent.at == card.at).unwrap().message.text()
    }

    async fn run_jobs(&self) {
        let runner = JobRunner::new(Runner::Everyday, Duration::ZERO).unwrap();
        while runner.tick(&self.test.app).await.unwrap() {}
    }

    /// Lets the jobs run after so many minutes.
    async fn later(&self, minutes: i64) {
        self.run_jobs().await;
        self.test.clock.advance(SignedDuration::from_mins(minutes));
        self.run_jobs().await;
    }

    /// The dashboard says that something changed, and Dobby hears of it.
    async fn changed(&self, kind: ChangeKind, id: &str) {
        let changed = Changed { kind, id: id.into(), officer_id: None };
        self.test.dashboard.edit(|state| state.changes.push(changed));
        self.later(6).await;
    }
}
