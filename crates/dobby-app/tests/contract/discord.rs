use dobby_core::{
    ids::{ChannelId, UserId},
    ports::discord::Member,
};
use dobby_testkit::{contract, fakes::FakeDiscord};

const CLOSED: UserId = UserId::new(1);
const STRANGER: UserId = UserId::new(2);

#[tokio::test]
async fn the_fake_keeps_the_contract() {
    let fake = FakeDiscord::default();
    fake.edit(|state| {
        state.closed_dms.insert(CLOSED);
        let member = Member { user: CLOSED, display_name: "Sam".into(), roles: [].into() };
        state.members.insert(CLOSED, member);
    });
    contract::discord(&fake, ChannelId::new(7), CLOSED, STRANGER).await;
}

#[tokio::test]
async fn the_fake_finds_what_everyone_who_sees_a_channel_can_read() {
    use dobby_core::{
        ports::{Discord, discord::ChannelPlace},
        visibility::{ChannelAccess, Place},
    };
    let open =
        ChannelAccess { view_channel: true, read_message_history: true, place: Place::Channel };
    let fake = FakeDiscord::default();
    fake.edit(|state| {
        for (person, channel) in [(1, 7), (2, 7), (1, 8), (2, 8), (1, 9)] {
            state.access.insert((UserId::new(person), ChannelId::new(channel)), open);
        }
    });
    let among = [7, 8, 9].map(|id| ChannelPlace { id: ChannelId::new(id), parent: None });
    let shared = fake.visible_to_all_of(ChannelId::new(7), &among).await.unwrap();
    assert_eq!(shared.iter().map(ChannelId::get).collect::<Vec<_>>(), [7, 8]);
    let unknown = fake.visible_to_all_of(ChannelId::new(5), &among).await.unwrap();
    assert!(unknown.is_empty(), "nobody known sees it, so nothing is shared");
    // Someone who sees only new messages there.
    let new_only = ChannelAccess { read_message_history: false, ..open };
    fake.edit(|state| state.access.insert((UserId::new(3), ChannelId::new(7)), new_only));
    assert!(fake.visible_to_all_of(ChannelId::new(7), &among).await.unwrap().is_empty());
}

#[tokio::test]
async fn only_officers_see_a_channel_if_everyone_who_does_is_one() {
    use dobby_core::visibility::{ChannelAccess, Place};
    use dobby_testkit::TestApp;
    let test = TestApp::new(&[]).await;
    let only = async || test.app.only_officers_see(TestApp::CHANNEL).await.unwrap();
    assert!(!only().await, "nobody is known to see it");
    let sees =
        ChannelAccess { view_channel: true, read_message_history: false, place: Place::Channel };
    let let_in = |person| {
        test.discord.edit(|state| state.access.insert((person, TestApp::CHANNEL), sees));
    };
    let_in(TestApp::OFFICER);
    assert!(only().await);
    let guest = Member { user: TestApp::STRANGER, display_name: "Kim".into(), roles: [].into() };
    test.discord.edit(|state| state.members.insert(TestApp::STRANGER, guest));
    let_in(TestApp::STRANGER);
    assert!(!only().await);
}

#[tokio::test]
async fn a_history_that_dobby_may_not_read_is_refused() {
    use dobby_core::{ErrorKind, ports::discord::MessageRange};
    use dobby_testkit::TestApp;
    let test = TestApp::new(&[]).await;
    let posted = TestApp::posted(1, "text");
    let (at, discord) = (posted.at, &test.app.services.discord);
    test.discord.edit(|state| {
        state.posted.push(posted);
        state.unreadable.insert(at.channel);
    });
    let page = discord.messages(at.channel, MessageRange::Latest).await.unwrap_err();
    let one = discord.message(at).await.unwrap_err();
    assert_eq!((page.kind(), one.kind()), (ErrorKind::NotAllowed, ErrorKind::NotAllowed));
    test.discord.edit(|state| state.unreadable.clear());
    assert_eq!(discord.messages(at.channel, MessageRange::Latest).await.unwrap().len(), 1);
}
