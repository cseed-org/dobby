//! One check for the fake, the cache, and the real client in front of the simulated dashboard.

mod answers;
mod client;

use dobby_app::dashboard::Shared;
use dobby_core::{
    ids::UserId,
    ports::dashboard::{Ref, RequestOptions},
};
use dobby_testkit::{
    contract::{self, OnDashboard},
    dashboard::SimulatedDashboard,
    fakes::{FakeClock, FakeDashboard},
};
use serde_json::json;
use std::sync::Arc;

const OFFICER: UserId = UserId::new(100_000_000_000_000_001);
const EMAIL: &str = "sam@example.org";
const STRANGER: UserId = UserId::new(100_000_000_000_000_002);

fn fake() -> FakeDashboard {
    let fake = FakeDashboard::default();
    let choice = |id: &str| vec![Ref { id: id.into(), name: "Synthetic".into() }];
    fake.edit(|state| {
        state.officers.push(FakeDashboard::officer("u1", OFFICER));
        state.addresses.insert(EMAIL.into(), "u1".into());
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

fn on_the_fake() -> OnDashboard {
    OnDashboard {
        officer: OFFICER,
        email: EMAIL.into(),
        stranger: STRANGER,
        event: "e1".into(),
        event_without_lead: "e2".into(),
        project: "p1".into(),
        team: "t1".into(),
    }
}

#[tokio::test]
async fn the_fake_keeps_the_contract() {
    contract::dashboard(&fake(), &on_the_fake()).await;
}

#[tokio::test]
async fn the_client_and_the_simulated_dashboard_keep_the_contract() {
    let dashboard = SimulatedDashboard::start();
    dashboard.put_behind_access();
    let officer = dashboard.officer(OFFICER, "Sam");
    dashboard.set_email(&officer, EMAIL);
    dashboard.edit(&officer, &json!({"teams": [{"id": "team-1", "name": "Synthetic"}]}));
    let there = OnDashboard {
        officer: OFFICER,
        email: EMAIL.into(),
        stranger: STRANGER,
        event: dashboard.event("Synthetic mixer", &json!({"location": "Hall"})),
        event_without_lead: dashboard.event("Synthetic talk", &json!({"lead": null})),
        project: dashboard.project("Synthetic project", &json!({})),
        team: "team-1".into(),
    };
    contract::dashboard(&client::connect(dashboard.url()), &there).await;
}

/// Above all: what was just written is never hidden by an older answer.
#[tokio::test]
async fn the_cache_keeps_the_contract() {
    let clock = FakeClock::at("2026-12-26T12:00:00Z".parse().unwrap());
    let shared = Shared::new(Arc::new(fake()), Arc::new(clock));
    contract::dashboard(&shared, &on_the_fake()).await;
}
