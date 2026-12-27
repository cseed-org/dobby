use dobby_core::{
    access::AccessLevel,
    ids::UserId,
    ports::dashboard::{Event, EventDetails, NoteTarget, Officer},
};
use dobby_testkit::{contract, fakes::FakeDashboard};
use serde_json::json;

const OFFICER: UserId = UserId::new(1);
const STRANGER: UserId = UserId::new(2);

#[tokio::test]
async fn the_fake_keeps_the_contract() {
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
        state.fields.insert((NoteTarget::Event("e1".into()), "venue".into()), json!("Hall"));
    });
    contract::dashboard(&fake, OFFICER, STRANGER, "e1", ("venue", json!("Hall"))).await;
    assert_eq!(fake.edit(|state| state.notes.len()), 1);
}
