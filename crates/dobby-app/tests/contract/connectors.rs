use dobby_core::ports::connectors::{ConnectionStatus, Service};
use dobby_testkit::{contract, fakes::FakeConnectors};
use serde_json::json;

#[tokio::test]
async fn the_fake_keeps_the_contract() {
    let fake = FakeConnectors::default();
    fake.edit(|state| {
        state.statuses.insert(Service::Notion, ConnectionStatus::Connected);
        state.answers.push_back(json!({"ok": true}));
    });
    contract::connectors(&fake).await;
}
