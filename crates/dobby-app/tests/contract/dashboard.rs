//! The fake, and the real client in front of a server that answers as the dashboard does.

mod client;
mod server;

use dobby_core::{
    ids::UserId,
    ports::dashboard::{Choice, RequestOptions},
};
use dobby_testkit::{contract, fakes::FakeDashboard};

const OFFICER: UserId = UserId::new(100_000_000_000_000_001);
const STRANGER: UserId = UserId::new(100_000_000_000_000_002);

fn fake() -> FakeDashboard {
    let fake = FakeDashboard::default();
    let choice = |id: &str| vec![Choice { id: id.into(), name: "Synthetic".into() }];
    fake.edit(|state| {
        state.officers.push(FakeDashboard::officer("u1", OFFICER));
        let mut event = FakeDashboard::event("e1", "Synthetic mixer");
        event.location = Some("Hall".into());
        state.events.push(event);
        state.projects.push(FakeDashboard::project("p1", "Synthetic project"));
        state.options =
            Some(RequestOptions { expense_accounts: choice("a1"), funds: choice("f1") });
    });
    fake
}

#[tokio::test]
async fn the_fake_keeps_the_contract() {
    contract::dashboard(&fake(), OFFICER, STRANGER).await;
}

#[tokio::test]
async fn the_client_keeps_the_contract() {
    let server = server::start(fake()).await;
    contract::dashboard(&client::connect(&server.uri()), OFFICER, STRANGER).await;
}
