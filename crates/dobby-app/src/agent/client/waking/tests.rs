use super::*;
use std::sync::atomic::{AtomicU32, Ordering};

const LIMIT: Duration = Duration::from_secs(10 * 60);

fn reply(status: u16) -> Reply {
    let status = StatusCode::from_u16(status).unwrap();
    let (accepted, retry_after, should_retry, date) = (false, None, None, None);
    Reply { status, accepted, retry_after, should_retry, date, body: vec![] }
}

/// Asks a server that wakes up at that time. Returns the status, and how often it was asked.
async fn ask(waking: &Waking, awake_at: Instant) -> (u16, u32) {
    let asked = AtomicU32::new(0);
    let send = |_| {
        asked.fetch_add(1, Ordering::Relaxed);
        let status = if Instant::now() < awake_at { 503 } else { 200 };
        async move { Ok(reply(status)) }
    };
    let status = waking.ask(send).await.unwrap().status.as_u16();
    (status, asked.into_inner())
}

#[tokio::test(start_paused = true)]
async fn a_server_that_needs_a_minute_gets_it() {
    let (waking, started) = (Waking::new(Waking::AGAIN, LIMIT), Instant::now());
    let minute = Duration::from_secs(60);
    assert_eq!(ask(&waking, started + minute).await, (200, 13));
    assert_eq!(started.elapsed(), minute);
    assert!(!waking.goes_on());
}

#[tokio::test(start_paused = true)]
async fn one_that_never_wakes_is_given_up_when_the_time_is_over() {
    let waking = Waking::new(Waking::AGAIN, LIMIT);
    let (started, never) = (Instant::now(), Instant::now() + LIMIT * 100);
    assert_eq!(ask(&waking, never).await.0, 503);
    assert!(started.elapsed() <= LIMIT && started.elapsed() > LIMIT - 2 * Waking::AGAIN);
    // The next person doesn't wait ten minutes again.
    tokio::time::advance(Duration::from_secs(60)).await;
    assert_eq!(ask(&waking, never).await, (503, 1));
    // Much later it may only have gone to sleep once more.
    tokio::time::advance(FORGOTTEN).await;
    let now = Instant::now();
    assert_eq!(ask(&waking, now + Duration::from_secs(20)).await, (200, 5));
}

#[tokio::test(start_paused = true)]
async fn only_a_question_that_was_not_taken_is_asked_again() {
    let waking = Waking::new(Waking::AGAIN, LIMIT);
    for (status, accepted) in [(503, true), (500, false), (429, false)] {
        let asked = AtomicU32::new(0);
        let send = |_| {
            asked.fetch_add(1, Ordering::Relaxed);
            async move { Ok(Reply { accepted, ..reply(status) }) }
        };
        assert_eq!(waking.ask(send).await.unwrap().status.as_u16(), status);
        assert_eq!(asked.into_inner(), 1);
        assert!(!waking.goes_on());
    }
}
