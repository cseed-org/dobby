//! The fake, and the real client in front of a server that answers as the dashboard does.

mod answers;
mod client;
mod server;

use dobby_app::dashboard::Shared;
use dobby_core::{
    ids::UserId,
    ports::dashboard::{Ref, RequestOptions},
};
use dobby_testkit::{
    contract,
    fakes::{FakeClock, FakeDashboard},
};
use std::sync::Arc;

const OFFICER: UserId = UserId::new(100_000_000_000_000_001);
const STRANGER: UserId = UserId::new(100_000_000_000_000_002);

fn fake() -> FakeDashboard {
    let fake = FakeDashboard::default();
    let choice = |id: &str| vec![Ref { id: id.into(), name: "Synthetic".into() }];
    fake.edit(|state| {
        state.officers.push(FakeDashboard::officer("u1", OFFICER));
        let mut event = FakeDashboard::event("e1", "Synthetic mixer");
        event.location = Some("Hall".into());
        state.events.push(event);
        let mut unled = FakeDashboard::event("e2", "Synthetic talk");
        unled.lead = None;
        state.events.push(unled);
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

/// Above all: what was just written is never hidden by an older answer.
#[tokio::test]
async fn the_cache_keeps_the_contract() {
    let clock = FakeClock::at("2026-12-26T12:00:00Z".parse().unwrap());
    let shared = Shared::new(Arc::new(fake()), Arc::new(clock));
    contract::dashboard(&shared, OFFICER, STRANGER).await;
}
