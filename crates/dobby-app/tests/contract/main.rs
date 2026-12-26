//! The fakes keep the ports' contracts. A client's lane adds a module here that runs the same
//! check on its client in front of a mock server.
#![allow(clippy::unwrap_used)]

use dobby_core::access::AccessLevel;
use dobby_core::ids::{ChannelId, UserId};
use dobby_core::ports::{
    dashboard::{Event, EventDetails, Officer},
    discord::Member,
};
use dobby_testkit::{
    contract,
    fakes::{FakeDashboard, FakeDiscord, FakeTranscriber},
};

const OFFICER: UserId = UserId::new(1);
const STRANGER: UserId = UserId::new(2);

#[tokio::test]
async fn the_fake_discord_keeps_the_contract() {
    let fake = FakeDiscord::default();
    fake.edit(|state| {
        state.closed_dms.insert(OFFICER);
        let member = Member { user: OFFICER, display_name: "Sam".into(), roles: [].into() };
        state.members.insert(OFFICER, member);
    });
    contract::discord(&fake, ChannelId::new(7), OFFICER, STRANGER).await;
    assert_eq!(fake.edit(|state| (state.sent.len(), state.sent[0].edits)), (1, 1));
}

#[tokio::test]
async fn the_fake_dashboard_keeps_the_contract() {
    let fake = FakeDashboard::default();
    fake.edit(|state| {
        state.officers.push(Officer {
            id: "o1".into(),
            discord: Some(OFFICER),
            name: "Sam".into(),
            level: AccessLevel::Officer,
        });
        let event = Event {
            id: "e1".into(),
            title: "Synthetic mixer".into(),
            starts_at: None,
            ends_at: None,
            venue: None,
            path: "/events/e1".into(),
        };
        state.events.push(EventDetails { event, hosts: vec![], rsvps: None, requests: vec![] });
    });
    contract::dashboard(&fake, OFFICER, STRANGER, "e1").await;
    assert_eq!(fake.edit(|state| state.notes.len()), 1);
}

#[tokio::test]
async fn the_fake_transcriber_keeps_the_contract() {
    let fake = FakeTranscriber::default();
    contract::transcriber(&fake).await;
    assert_eq!(fake.edit(|state| state.samples_heard), 16_000);
}
