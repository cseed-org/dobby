//! Live connection status and the last 24 hours, for Dobby's page.
#![allow(clippy::unwrap_used)]

use dobby_app::{
    connectors::{self, actions::notion, health::ServiceHealth},
    jobs::{JobRunner, Runner},
};
use dobby_core::{
    ErrorKind,
    ports::connectors::{ConnectionStatus, Service},
};
use dobby_testkit::TestApp;
use jiff::{SignedDuration, Timestamp};
use serde_json::json;
use std::time::Duration;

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
    // Whoever was at fault, there was no result.
    test.connectors.fail_next(ErrorKind::InvalidInput);
    search().await.unwrap_err();
    // Never sent, so not a call.
    test.app.call_service(Service::Notion, "NOTION_DELETE_BLOCK", json!({})).await.unwrap_err();

    let health = test.app.connector_health().await.unwrap();
    assert_eq!(health.iter().map(|entry| entry.service).collect::<Vec<_>>(), Service::ALL);
    let notion = of(&health, Service::Notion);
    assert_eq!(notion.status, Some(ConnectionStatus::Connected));
    assert_eq!((notion.worked, notion.failed), (1, 2));
    let latest = notion.hours.last().unwrap();
    assert_eq!((latest.worked, latest.failed), (1, 2));
    assert_eq!(notion.last_worked, Some(worked_at));
    assert_eq!(notion.last_failed, Some(test.app.now()));

    let instagram = of(&health, Service::Instagram);
    assert_eq!(instagram.status, Some(ConnectionStatus::Expired));
    assert_eq!((instagram.worked, instagram.last_worked), (0, None));
    assert_eq!(of(&health, Service::Luma).status, Some(ConnectionStatus::NotConnected));

    test.clock.advance(SignedDuration::from_hours(3));
    let notion = of(&test.app.connector_health().await.unwrap(), Service::Notion);
    assert_eq!((notion.hours[20].worked, notion.hours[23].worked), (1, 0));
}

#[tokio::test]
async fn a_status_that_nobody_answers_is_unknown_and_the_rest_is_shown() {
    let test = TestApp::new(&[]).await;
    test.connectors.fail_next(ErrorKind::Unavailable);
    let health = test.app.connector_health().await.unwrap();
    assert_eq!(health.iter().filter(|entry| entry.status.is_none()).count(), 1);
    assert_eq!(health.len(), Service::ALL.len());
}

#[tokio::test]
async fn counts_are_gone_within_two_days() {
    let test = TestApp::new(&connectors::features()).await;
    let runner = JobRunner::new(Runner::Everyday, Duration::ZERO).unwrap();
    assert!(!runner.tick(&test.app).await.unwrap(), "nothing is due yet");
    test.app.call_service(Service::Notion, notion::SEARCH, json!({})).await.unwrap_err();
    let kept = || test.app.services.store.connector_health().since(Timestamp::UNIX_EPOCH);
    // From noon to shortly after the first clean-up, and then to the second.
    for (minutes, left) in [(12 * 60 + 40, 1), (24 * 60, 0)] {
        test.clock.advance(SignedDuration::from_mins(minutes));
        while runner.tick(&test.app).await.unwrap() {}
        assert_eq!(kept().await.unwrap().len(), left);
    }
}
