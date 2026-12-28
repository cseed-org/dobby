use crate::fakes::{
    FakeClock, FakeConnectors, FakeDashboard, FakeDiscord, FakeMeetingNotes, FakeModel,
    FakeRedactor, FakeTranscriber,
};
use dobby_app::{App, Caller, Feature, Registry, Services, app::ACCESS_POLICY};
use dobby_core::{
    access::{AccessLevel, AccessPolicy},
    clock::Clock,
    ids::{ChannelId, GuildId, MessageId, RoleId, UserId},
    ports::discord::{Member, MessageRef, PostedMessage},
    visibility::{ChannelAccess, Place},
};
use dobby_store::Store;
use std::sync::Arc;

/// An [`App`] with the given features on fakes and a real database, at noon UTC on 2026-12-26. Its
/// server has one officer; everyone else is a stranger.
pub struct TestApp {
    pub app: Arc<App>,
    pub clock: Arc<FakeClock>,
    pub discord: Arc<FakeDiscord>,
    pub model: Arc<FakeModel>,
    pub dashboard: Arc<FakeDashboard>,
    pub connectors: Arc<FakeConnectors>,
    pub transcriber: FakeTranscriber,
    pub meeting_notes: Arc<FakeMeetingNotes>,
    _folder: tempfile::TempDir,
}

impl TestApp {
    pub const OFFICER_ROLE: RoleId = RoleId::new(50);
    pub const OFFICER: UserId = UserId::new(1);
    pub const STRANGER: UserId = UserId::new(2);
    pub const CHANNEL: ChannelId = ChannelId::new(7);

    pub async fn new(features: &[Box<dyn Feature>]) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::open(&folder.path().join("dobby.sqlite3")).unwrap();
        let clock = Arc::new(FakeClock::at("2026-12-26T12:00:00Z".parse().unwrap()));
        let discord = Arc::new(FakeDiscord::default());
        discord.edit(|state| {
            let member = Member {
                user: Self::OFFICER,
                display_name: "Sam".into(),
                roles: [Self::OFFICER_ROLE].into(),
            };
            state.members.insert(Self::OFFICER, member);
        });
        let policy =
            AccessPolicy { officer: [Self::OFFICER_ROLE].into(), ..AccessPolicy::default() };
        store.settings().set(&ACCESS_POLICY, &policy, None, clock.now()).await.unwrap();

        let (model, dashboard) =
            (Arc::new(FakeModel::default()), Arc::new(FakeDashboard::default()));
        let connectors = Arc::new(FakeConnectors::default());
        let transcriber = FakeTranscriber::default();
        let meeting_notes = Arc::new(FakeMeetingNotes::default());
        let services = Services {
            store,
            clock: clock.clone(),
            redactor: Arc::new(FakeRedactor::default()),
            discord: discord.clone(),
            model: model.clone(),
            dashboard: dashboard.clone(),
            connectors: connectors.clone(),
            transcriber: Arc::new(transcriber.clone()),
            meeting_notes: meeting_notes.clone(),
        };
        let app = Arc::new(App::new(services, Registry::new(features).unwrap()));
        Self {
            app,
            clock,
            discord,
            model,
            dashboard,
            connectors,
            transcriber,
            meeting_notes,
            _folder: folder,
        }
    }

    /// Lets the officer read the test channel. As nobody else is known to, it is then for officers only.
    pub fn close_channel(&self) {
        let access =
            ChannelAccess { view_channel: true, read_message_history: true, place: Place::Channel };
        self.discord.edit(|state| state.access.insert((Self::OFFICER, Self::CHANNEL), access));
    }

    /// The officer, in the test channel, with any level.
    pub fn caller(level: AccessLevel) -> Caller {
        Caller {
            user: Self::OFFICER,
            level,
            channel: Self::CHANNEL,
            thread: None,
            parent: None,
            guild: None,
        }
    }

    /// A message by the officer in the test channel of the server, as Discord sends it.
    pub fn posted(id: u64, content: &str) -> PostedMessage {
        PostedMessage {
            at: MessageRef { channel: Self::CHANNEL, message: MessageId::new(id) },
            guild: Some(GuildId::new(9)),
            parent: None,
            author: Self::OFFICER,
            author_name: "Sam".into(),
            author_roles: Some([Self::OFFICER_ROLE].into()),
            author_is_bot: false,
            is_system: false,
            in_dobbys_thread: false,
            mentions_dobby: false,
            reply_to: None,
            sent_at: "2026-12-26T12:00:00Z".parse().unwrap(),
            edited_at: None,
            content: content.into(),
            attachments: vec![],
        }
    }

    pub fn messages_sent(&self) -> usize {
        self.discord.edit(|state| state.sent.len())
    }
}

/// Keeps a test from taking the parts out, which would delete the database under them.
impl Drop for TestApp {
    fn drop(&mut self) {}
}
