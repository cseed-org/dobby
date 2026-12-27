//! Live connection status and the last 24 hours, for Dobby's page.
#![allow(clippy::unwrap_used)]

use dobby_app::connectors::{actions::notion, health::ServiceHealth};
use dobby_core::{
    ErrorKind,
    ports::connectors::{ConnectionStatus, Service},
};
use dobby_testkit::TestApp;
use jiff::SignedDuration;
use serde_json::json;

fn of(health: &[ServiceHealth], service: Service) -> ServiceHealth {
    health.iter().find(|entry| entry.service == service).unwrap().clone()
}

#[tokio::test]
async fn calls_and_failures_are_counted_per_service_and_hour() {
    let test = TestApp::new(&[]).await;
    let search = || test.app.call_service(Service::Notion, notion::SEARCH, json!({}));
    test.connectors.edit(|state| {
        state.statuses.insert(Service::Notion, ConnectionStatus::Connected);
        state.statuses.insert(Service::Instagram, ConnectionStatus::Expired);
        state.answers.extend([json!({}), json!({})]);
    });
    // Too long ago to count: at noon, 24 hours reach back to one o'clock in the afternoon.
    test.clock.advance(SignedDuration::from_mins(-23 * 60 - 1));
    search().await.unwrap();
    test.clock.advance(SignedDuration::from_mins(23 * 60 + 1));
    search().await.unwrap();
    let worked_at = test.app.now();
    test.clock.advance(SignedDuration::from_mins(5));
    search().await.unwrap_err();
    // The service answered: the request was wrong.
    test.connectors.fail_next(ErrorKind::InvalidInput);
    search().await.unwrap_err();

    let health = test.app.connector_health().await.unwrap();
    assert_eq!(health.iter().map(|entry| entry.service).collect::<Vec<_>>(), Service::ALL);
    let notion = of(&health, Service::Notion);
    assert_eq!(notion.status, Some(ConnectionStatus::Connected));
    assert_eq!((notion.worked, notion.failed), (2, 1));
    let latest = notion.hours.last().unwrap();
    assert_eq!((latest.worked, latest.failed), (2, 1));
    assert!(worked_at < notion.last_worked.unwrap());
    assert_eq!(notion.last_failed, Some(test.app.now()));

    let instagram = of(&health, Service::Instagram);
    assert_eq!(instagram.status, Some(ConnectionStatus::Expired));
    assert_eq!((instagram.worked, instagram.last_worked), (0, None));
    assert_eq!(of(&health, Service::Luma).status, Some(ConnectionStatus::NotConnected));

    test.clock.advance(SignedDuration::from_hours(3));
    let notion = of(&test.app.connector_health().await.unwrap(), Service::Notion);
    assert_eq!((notion.hours[20].worked, notion.hours[23].worked), (2, 0));
}

#[tokio::test]
async fn a_status_that_nobody_answers_is_unknown_and_the_rest_is_shown() {
    let test = TestApp::new(&[]).await;
    test.connectors.fail_next(ErrorKind::Unavailable);
    let health = test.app.connector_health().await.unwrap();
    assert_eq!(health.iter().filter(|entry| entry.status.is_none()).count(), 1);
    assert_eq!(health.len(), Service::ALL.len());
}
