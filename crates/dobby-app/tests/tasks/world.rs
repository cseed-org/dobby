//! A server with three officers and a guest, and the club's own features about tasks.

use dobby_app::{
    App, Feature, Registry, Services,
    command::Answer,
    features,
    jobs::{JobRunner, Runner},
    router::{Plan, Request, RequestKind},
};
use dobby_core::{
    ids::{GuildId, MessageId, UserId},
    output::Message,
    ports::discord::{ChannelInfo, ChannelPlace, Destination, Member, MessageRef},
};
use dobby_store::Store;
use dobby_testkit::TestApp;
use std::{sync::Arc, time::Duration};
use twilight_model::{
    application::interaction::application_command::{CommandDataOption, CommandOptionValue},
    id::Id,
};

pub const SAM: UserId = TestApp::OFFICER;
pub const GUEST: UserId = TestApp::STRANGER;
pub const ROBIN: UserId = UserId::new(3);
pub const ADA: UserId = UserId::new(4);

const HERE: ChannelPlace = ChannelPlace { id: TestApp::CHANNEL, parent: None };

pub struct World {
    pub test: TestApp,
    /// The one that runs now. A restart replaces it.
    pub app: Arc<App>,
}

pub fn text(value: &str) -> CommandOptionValue {
    CommandOptionValue::String(value.into())
}

pub fn person(id: UserId) -> CommandOptionValue {
    CommandOptionValue::User(Id::new(id.get()))
}

impl World {
    /// At 10:00 in the club's time zone, on Saturday 2026-12-26.
    pub async fn new() -> Self {
        Self::with(features::digest::features()).await
    }

    /// With a digest of the test's own.
    pub async fn with(digest: Vec<Box<dyn Feature>>) -> Self {
        let test = TestApp::new(
            &[features::tasks::features(), features::reminders::features(), digest]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>(),
        )
        .await;
        test.discord.edit(|state| {
            for (user, name) in [(ROBIN, "Robin"), (ADA, "Ada")] {
                let roles = [TestApp::OFFICER_ROLE].into();
                state.members.insert(user, Member { user, display_name: name.into(), roles });
            }
            let guest = Member { user: GUEST, display_name: "Guest".into(), roles: [].into() };
            state.members.insert(GUEST, guest);
            let name = "general".into();
            state.channels = vec![ChannelInfo { id: TestApp::CHANNEL, name, category: None }];
        });
        let app = Arc::clone(&test.app);
        let world = Self { test, app };
        world.set("2026-12-26T18:00:00Z");
        // Plans what is scheduled, as in a program that has been running.
        world.work().await;
        world
    }

    /// Starts again on this database, as after a crash or, with another file, a restore.
    pub fn restart(self, store: Store) -> Self {
        let features: Vec<_> = [
            features::tasks::features(),
            features::reminders::features(),
            features::digest::features(),
        ]
        .into_iter()
        .flatten()
        .collect();
        let services = Services { store, ..self.app.services.clone() };
        let app = App::new(services, Registry::new(&features).unwrap());
        Self { app: Arc::new(app), ..self }
    }

    /// A task of this person's own.
    pub async fn own(&self, person: UserId, title: &str, due: &str) {
        self.own_in(HERE, person, title, due).await;
    }

    /// The same, made in another channel or a thread.
    pub async fn own_in(&self, place: ChannelPlace, person: UserId, title: &str, due: &str) {
        let options = [("title", text(title)), ("due", text(due))];
        let reply = self.task_in(place, person, "new", &options).await.text();
        assert!(reply.starts_with("Yours"), "{reply}");
    }

    pub fn set(&self, time: &str) {
        self.test.clock.set(time.parse().unwrap());
    }

    pub async fn request(&self, user: UserId, kind: RequestKind) -> Answer {
        self.request_in(HERE, user, kind).await
    }

    async fn request_in(&self, place: ChannelPlace, user: UserId, kind: RequestKind) -> Answer {
        let (ChannelPlace { id: channel, parent }, guild) = (place, Some(GuildId::new(9)));
        let request = Request { user, roles: None, channel, parent, guild, kind };
        match self.app.plan(request).await {
            Plan::Refuse(message) => Answer::Private(message),
            Plan::Reply(_, run) | Plan::Update(run) => run.run(&self.app).await,
            Plan::Ask(_) => panic!("tasks have no forms"),
        }
    }

    pub async fn task(
        &self,
        user: UserId,
        action: &str,
        options: &[(&str, CommandOptionValue)],
    ) -> Message {
        self.task_in(HERE, user, action, options).await
    }

    async fn task_in(
        &self,
        place: ChannelPlace,
        user: UserId,
        action: &str,
        options: &[(&str, CommandOptionValue)],
    ) -> Message {
        let options = options
            .iter()
            .map(|(name, value)| CommandDataOption { name: (*name).into(), value: value.clone() });
        let action = CommandDataOption {
            name: action.into(),
            value: CommandOptionValue::SubCommand(options.collect()),
        };
        let (options, resolved) = (vec![action], None);
        let kind = RequestKind::Command { name: "task".into(), options, resolved };
        match self.request_in(place, user, kind).await {
            Answer::Message(message) | Answer::Private(message) => message,
            Answer::Handled => panic!("a command always replies"),
        }
    }

    pub async fn propose(&self, from: UserId, to: UserId, title: &str, due: &str) -> String {
        let options = [("title", text(title)), ("due", text(due)), ("owner", person(to))];
        self.task(from, "new", &options).await.text()
    }

    /// Presses the button with this label on a message.
    pub async fn press(&self, user: UserId, on: &Message, label: &str) -> Answer {
        let button = on.buttons().iter().find(|button| button.label == label);
        let button = button.unwrap_or_else(|| panic!("no button {label} on: {}", on.text()));
        let message = MessageRef { channel: TestApp::CHANNEL, message: MessageId::new(1) };
        self.request(user, RequestKind::Button { id: button.id.to_string(), message }).await
    }

    /// Runs everything that is due now.
    pub async fn work(&self) {
        let runner = JobRunner::new(Runner::Everyday, Duration::ZERO).unwrap();
        while runner.tick(&self.app).await.unwrap() {}
    }

    /// What this person got by DM, oldest first.
    pub fn dms(&self, person: UserId) -> Vec<Message> {
        self.test.discord.edit(|state| {
            let to_them = state.sent.iter().filter(|sent| sent.to == Destination::Person(person));
            to_them.map(|sent| sent.message.clone()).collect()
        })
    }
}

pub fn message(answer: Answer) -> Message {
    match answer {
        Answer::Message(message) => message,
        Answer::Private(message) => panic!("refused: {}", message.text()),
        Answer::Handled => panic!("tasks answer with a message"),
    }
}

pub fn refusal(answer: Answer) -> String {
    match answer {
        Answer::Private(message) => message.text(),
        Answer::Message(message) => panic!("not refused: {}", message.text()),
        Answer::Handled => panic!("not refused"),
    }
}
