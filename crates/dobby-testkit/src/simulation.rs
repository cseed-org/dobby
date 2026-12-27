//! The start of most end-to-end tests: the real program, connected to a simulated Discord and model.

use crate::{
    DobbyProcess,
    discord::SimulatedDiscord,
    model::{Answer, SimulatedModel},
};
use dobby_app::app::ACCESS_POLICY;
use dobby_core::{
    access::AccessPolicy,
    ids::{ChannelId, MessageId, RoleId, UserId},
};
use dobby_store::Store;
use serde_json::{Value, json};

pub struct Simulation {
    pub discord: SimulatedDiscord,
    pub model: SimulatedModel,
    pub dobby: DobbyProcess,
    officers: RoleId,
    members: RoleId,
}

impl Simulation {
    /// Noon for the club, so Dobby may send DMs.
    pub const START: &str = "2026-12-26T20:00:00Z";

    /// `program` is `env!("CARGO_BIN_EXE_dobby")`. It doesn't run until [`start`](Self::start). Use
    /// this outside of async tests: it waits for the database.
    pub fn new(program: &str) -> Self {
        Self::with(program, "")
    }

    /// Also with these settings, for example those of a [`SimulatedDashboard`](crate::dashboard::SimulatedDashboard).
    /// Add its token with `dobby.secret`, and give it the same time yourself.
    pub fn with(program: &str, settings: &str) -> Self {
        let (discord, model) = (SimulatedDiscord::start(), SimulatedModel::start());
        let settings = format!("{}{}{settings}", discord.settings(), model.settings());
        let mut dobby = DobbyProcess::new(program, &settings);
        dobby.secret("DISCORD_TOKEN_FILE", SimulatedDiscord::TOKEN);
        dobby.secret("MODEL_API_KEY_FILE", SimulatedModel::KEY);
        discord.set_time(Self::START);
        dobby.set_time(Self::START);

        let (officers, members) = (discord.role("Officers"), discord.role("Members"));
        let policy = AccessPolicy {
            officer: [officers].into(),
            member: [members].into(),
            ..AccessPolicy::default()
        };
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let store = Store::open(&dobby.database()).unwrap();
            let now = Self::START.parse().unwrap();
            store.settings().set(&ACCESS_POLICY, &policy, None, now).await.unwrap();
        });
        Self { discord, model, dobby, officers, members }
    }

    pub fn officer(&self, name: &str) -> UserId {
        self.discord.person(name, &[self.officers])
    }

    /// A channel that only officers see. The server's owner sees every channel, so they become one.
    pub fn officers_channel(&self, name: &str) -> ChannelId {
        self.discord.set_roles(self.discord.owner(), &[self.officers]);
        self.discord.private_channel(name, &[self.officers])
    }

    /// Someone who may ask Dobby, and is no officer.
    pub fn member(&self, name: &str) -> UserId {
        self.discord.person(name, &[self.members])
    }

    /// Starts Dobby and waits until it hears what is posted.
    pub fn start(&mut self) {
        self.dobby.start();
        self.discord.wait_until_connected();
    }

    /// Moves everyone's clock, and returns when all scheduled work that is due has ended.
    pub fn set_time(&mut self, time: &str) {
        self.discord.set_time(time);
        self.dobby.set_time(time);
    }

    /// The next question is only talk, and this is what the model says to it. For an officer: the
    /// model isn't asked which tool a member needs, because they have none.
    pub fn will_say(&self, answer: &str) {
        self.model.answer_next(Answer::Text(json!({"lane": "chat", "tools": []}).to_string()));
        self.model.answer_next(Answer::Text(answer.into()));
    }

    /// The next request is one for this write tool, and this is how the model calls it.
    pub fn will_call(&self, tool: &str, arguments: &Value) {
        self.model
            .answer_next(Answer::Text(json!({"lane": "change", "tools": [tool]}).to_string()));
        self.model.answer_next(Answer::tool(tool, arguments));
    }

    /// Posts a message that mentions Dobby, and returns when Dobby has answered it or never will.
    pub fn ask(&mut self, person: UserId, channel: ChannelId, text: &str) -> MessageId {
        let text = format!("<@{}> {text}", SimulatedDiscord::DOBBY);
        self.say(person, channel, &text)
    }

    /// Posts a message, and returns when Dobby has answered it or never will.
    pub fn say(&mut self, person: UserId, channel: ChannelId, text: &str) -> MessageId {
        let message = self.discord.post(person, channel, text);
        self.dobby.wait_until_heard(message);
        message
    }

    /// Stops Dobby, and fails if it broke a rule of Discord or of the model's server.
    pub fn end(mut self) {
        assert!(self.dobby.stop().success(), "{}", self.dobby.log());
        assert_eq!(self.discord.unexpected(), [""; 0]);
        assert_eq!(self.model.unexpected(), [""; 0]);
    }
}
