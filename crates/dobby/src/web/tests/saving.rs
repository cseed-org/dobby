//! What keeps saving safe: limits, admins who are asked about again, and two at the same time.

use super::*;
use futures_util::stream;
use sign_in::ADMIN_LIFE;
use std::time::Instant;

/// The key and the version in one form of a settings page.
pub fn form(page: &str, what: &str) -> (String, String) {
    let form = page.split_once(&format!("action=\"/settings/{what}#")).unwrap().1;
    (hidden(form, "key"), hidden(form, "was"))
}

pub fn unfinished() -> Body {
    Body::from_stream(stream::pending::<std::result::Result<Vec<u8>, std::io::Error>>())
}

#[tokio::test]
async fn a_form_that_is_too_big_or_never_ends_is_refused() {
    let mut browser =
        Browser::with(None, |site| site.wait_for_form = Duration::from_millis(20)).await;
    let big = || "a".repeat(LONGEST_FORM + 1);
    for to in ["/sign-out", "/settings/relay"] {
        // Of someone who isn't signed in, nothing is read: this one would never end.
        let request = browser.request(Method::POST, to, ORIGIN, unfinished());
        let refused = browser.router.clone().oneshot(request).await.unwrap();
        assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
    }
    browser.sign_in(true).await;
    for to in ["/sign-out", "/settings/relay"] {
        let refused = browser.send(Method::POST, to, ORIGIN, big()).await;
        assert_eq!(refused.status, StatusCode::PAYLOAD_TOO_LARGE);
        let request = browser.request(Method::POST, to, ORIGIN, unfinished());
        let refused = browser.router.clone().oneshot(request).await.unwrap();
        assert_eq!(refused.status(), StatusCode::REQUEST_TIMEOUT);
    }
    assert_eq!(browser.get("/").await.status, StatusCode::OK, "still signed in");
}

#[tokio::test]
async fn only_so_many_requests_are_answered_at_once() {
    let mut browser = Browser::new().await;
    browser.sign_in(true).await;
    let site = Arc::clone(&browser.site);
    let all = site.requests.try_acquire_many(u32::try_from(REQUESTS_AT_ONCE).unwrap()).unwrap();
    let busy = browser.get("/settings").await;
    assert_eq!(busy.status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(busy.headers.contains_key(header::CONTENT_SECURITY_POLICY));
    drop(all);
    for _ in 0..=REQUESTS_AT_ONCE {
        assert_eq!(browser.get("/style.css").await.status, StatusCode::OK);
    }
}

#[tokio::test]
async fn an_admin_is_asked_about_again_and_loses_nothing_they_typed() {
    let mut browser = Browser::new().await;
    browser.sign_in(true).await;
    let page = browser.get("/settings").await.text;
    let (key, was) = form(&page, "relay");
    browser.test.clock.advance(ADMIN_LIFE);
    let fields = [("key", &*key), ("was", &*was), ("channel", "7")];
    let waiting = browser.post("/settings/relay", &fields).await;
    assert_eq!(waiting.headers["refresh"], "0;url=/settings");
    assert_eq!(
        browser.test.app.dm_relay().await.unwrap(),
        None,
        "not before the dashboard says so"
    );

    // Settings and the log go through the dashboard by themselves; other pages don't need to.
    browser.state("/audit").await;
    assert_eq!(browser.get("/").await.status, StatusCode::OK);
    browser.sign_in(true).await;
    let saved = browser.get("/settings").await;
    assert!(saved.text.contains("Saved."), "{}", saved.text);
    assert_eq!(browser.test.app.dm_relay().await.unwrap(), Some(GENERAL));
    assert!(!browser.get("/settings").await.text.contains("Saved."), "only once");

    // Another tab, open since before.
    let (key, was) = form(&page, "time-zone");
    let fields = [("key", &*key), ("was", &*was), ("zone", "Europe/Vienna")];
    let saved = browser.post("/settings/time-zone", &fields).await;
    assert!(saved.text.contains("Saved."), "{}", saved.text);
}

#[tokio::test]
async fn what_someone_sent_who_is_no_admin_any_more_is_never_saved() {
    let mut browser = Browser::new().await;
    browser.sign_in(true).await;
    let (key, was) = form(&browser.get("/settings").await.text, "relay");
    let fields = [("key", &*key), ("was", &*was), ("channel", "7")];
    browser.test.clock.advance(ADMIN_LIFE);
    browser.post("/settings/relay", &fields).await;
    browser.sign_in(false).await;
    assert_eq!(browser.get("/settings").await.status, StatusCode::FORBIDDEN);
    assert_eq!(browser.post("/settings/relay", &fields).await.status, StatusCode::FORBIDDEN);
    browser.cookies.clear();
    browser.sign_in(true).await;
    assert!(!browser.get("/settings").await.text.contains("Saved."));

    // Nor one that waited too long.
    let (key, was) = form(&browser.get("/settings").await.text, "relay");
    let fields = [("key", &*key), ("was", &*was), ("channel", "7")];
    browser.test.clock.advance(ADMIN_LIFE);
    browser.post("/settings/relay", &fields).await;
    browser.test.clock.advance(FORM_KEPT);
    browser.sign_in(true).await;
    assert!(!browser.get("/settings").await.text.contains("Saved."));
    assert_eq!(browser.test.app.dm_relay().await.unwrap(), None);
}

#[tokio::test]
async fn of_two_admins_at_the_same_time_one_has_to_look_again() {
    let mut browser = Browser::new().await;
    browser.sign_in(true).await;
    let page = browser.get("/settings").await.text;
    let (key, was) = form(&page, "roles");
    let send = |change: &str| {
        let body = Body::from(format!("key={key}&was={was}&{change}"));
        let request = browser.request(Method::POST, "/settings/roles", ORIGIN, body);
        browser.router.clone().oneshot(request)
    };
    // One takes access away, the other gives another role some.
    let (one, other) =
        tokio::join!(send("role-50=No+access"), send("role-50=Officer&role-51=Member"));
    let mut answers = [one.unwrap().status(), other.unwrap().status()];
    answers.sort();
    assert_eq!(answers, [StatusCode::SEE_OTHER, StatusCode::CONFLICT]);
}

#[tokio::test]
async fn reloading_after_saving_does_not_send_the_form_again() {
    let mut browser = Browser::new().await;
    browser.sign_in(true).await;
    let (key, was) = form(&browser.get("/settings").await.text, "time-zone");
    let body = Body::from(format!("key={key}&was={was}&zone=Europe/Vienna"));
    let request = browser.request(Method::POST, "/settings/time-zone", ORIGIN, body);
    let saved = browser.router.clone().oneshot(request).await.unwrap();
    assert_eq!(saved.status(), StatusCode::SEE_OTHER);
    let to = saved.headers()[header::LOCATION].to_str().unwrap();
    for _ in 0..2 {
        let shown = browser.get(to).await;
        assert!(shown.text.contains("Saved.") && shown.text.contains("Europe/Vienna"));
    }
}

#[tokio::test]
async fn what_was_refused_is_still_in_its_field() {
    let mut browser = Browser::new().await;
    browser.sign_in(true).await;
    for (what, field, typed) in
        [("time-zone", "zone", "Moon/Base"), ("notion", "page", "https://www.notion.so/Notes")]
    {
        let refused = browser.save(what, &[(field, typed)]).await;
        assert_eq!(refused.status, StatusCode::BAD_REQUEST);
        assert!(refused.text.contains(&format!("value=\"{typed}\"")), "{}", refused.text);
        assert!(!browser.get("/settings").await.text.contains(typed), "it isn't kept");
    }

    // Someone else changed the welcome while this one was written.
    let (key, was) = form(&browser.get("/settings").await.text, "welcome");
    browser.save("welcome", &[("steps", "Theirs")]).await;
    let fields = [("key", &*key), ("was", &*was), ("steps", "Mine, and it took long")];
    let refused = browser.post("/settings/welcome", &fields).await;
    assert_eq!(refused.status, StatusCode::CONFLICT);
    for says in ["Mine, and it took long", "1. Theirs", "Saving again replaces theirs."] {
        assert!(refused.text.contains(says), "{says}: {}", refused.text);
    }
}

#[tokio::test]
async fn a_server_without_channels_is_not_an_empty_list() {
    const SAYS: &str = "Dobby sees no channels";
    let mut browser = Browser::new().await;
    browser.sign_in(true).await;
    assert!(!browser.get("/settings").await.text.contains(SAYS));
    browser.test.discord.edit(|state| state.channels.clear());
    assert!(browser.get("/settings").await.text.contains(SAYS));
}

#[tokio::test]
async fn the_address_of_a_sent_form_leads_back_to_its_page() {
    let mut browser = Browser::new().await;
    for (from, to) in [("/settings/relay", "/settings"), ("/sign-out", "/")] {
        let shown = browser.get(from).await;
        assert_eq!(shown.status, StatusCode::SEE_OTHER);
        assert_eq!(shown.headers[header::LOCATION], to);
    }
}

#[tokio::test]
async fn the_log_does_not_wait_long_for_names() {
    let mut browser =
        Browser::with(None, |site| site.wait_for_names = Duration::from_millis(200)).await;
    let store = browser.test.app.services.store.clone();
    for person in [1, 2] {
        let zone = format!("Zone/{person}");
        let by = Some(UserId::new(person));
        store.settings().set(&TIME_ZONE, &zone, by, browser.test.app.now()).await.unwrap();
    }
    store.settings().set(&TIME_ZONE, &"UTC".into(), None, browser.test.app.now()).await.unwrap();
    browser.sign_in(true).await;
    browser.test.discord.edit(|state| state.next_member_takes = Some(Duration::from_mins(2)));
    let start = Instant::now();
    let log = browser.get("/audit").await.text;
    assert!(start.elapsed() < Duration::from_mins(1));
    // One of the two didn't answer.
    assert_ne!(log.contains("<td>Sam</td>"), log.contains("<td>Kim</td>"), "{log}");
    assert!(log.contains("Time zone: Zone/1 → Zone/2"), "{log}");
}

#[tokio::test]
async fn of_several_channels_the_page_says_which_are_remembered_now() {
    let mut browser = Browser::new().await;
    browser.sign_in(true).await;
    browser.save("relay", &[("channel", "7")]).await;
    let some = browser.save("memory", &[("channel", "7"), ("channel", "8")]).await;
    assert_eq!(some.status, StatusCode::BAD_REQUEST);
    for says in ["Turned on: #&lt;b&gt;board", "Not turned on: #general. Instagram"] {
        assert!(some.text.contains(says), "{says}: {}", some.text);
    }
    let none = browser.save("memory", &[("channel", "7"), ("sure", "yes")]).await;
    assert!(none.text.contains("Not turned off: #&lt;b&gt;board"), "{}", none.text);
}

#[tokio::test]
async fn while_discord_is_away_nobody_reads_that_a_channel_or_role_is_wrong() {
    let mut browser = Browser::new().await;
    browser.sign_in(true).await;
    let page = browser.get("/settings").await.text;
    for (what, field) in [
        ("relay", ("channel", "7")),
        ("memory", ("channel", "7")),
        ("late-events", ("channel", "8")),
    ] {
        let (key, was) = form(&page, what);
        browser.test.discord.fail_next(ErrorKind::Unavailable);
        let fields = [("key", &*key), ("was", &*was), field];
        let refused = browser.post(&format!("/settings/{what}"), &fields).await;
        assert_eq!(refused.status, StatusCode::SERVICE_UNAVAILABLE, "{what}");
        assert!(refused.text.contains("Discord doesn't answer Dobby, so nothing was saved"));
    }
}

#[tokio::test]
async fn a_channel_where_dobby_cannot_write_is_not_chosen_for_posts() {
    let mut browser = Browser::new().await;
    browser.sign_in(true).await;
    let board = ("channel", "8");
    let all = [
        ("relay", vec![board]),
        ("late-events", vec![board]),
        ("approvals", vec![board]),
        ("digest", vec![board, ("day", "Friday"), ("time", "16:30")]),
    ];
    browser.test.discord.edit(|state| state.unwritable = [ChannelId::new(8)].into());
    for (what, fields) in &all {
        let refused = browser.save(what, fields).await;
        assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{what}");
        assert!(refused.text.contains("send messages and files there"), "{what}: {}", refused.text);
    }
    browser.test.discord.edit(|state| state.unwritable.clear());
    for (what, fields) in &all {
        assert_eq!(browser.save(what, fields).await.status, StatusCode::OK, "{what}");
    }
}

#[tokio::test]
async fn whoever_waited_for_another_admin_sees_their_change_before_saving() {
    let mut browser = Browser::new().await;
    browser.sign_in(true).await;
    let (key, was) = form(&browser.get("/settings").await.text, "relay");
    let site = Arc::clone(&browser.site);
    let other = site.saving.lock().await;
    let fields = [("key", &*key), ("was", &*was), ("channel", "7")];
    let app = Arc::clone(&browser.test.app);
    let other_saves = async {
        // Long enough for the form to be read. It must wait before it looks at the settings.
        tokio::time::sleep(Duration::from_millis(200)).await;
        app.set_dm_relay(Some(ChannelId::new(8)), UserId::new(2)).await.unwrap();
        drop(other);
    };
    let (answer, ()) = tokio::join!(browser.post("/settings/relay", &fields), other_saves);
    assert_eq!(answer.status, StatusCode::CONFLICT);
    assert_eq!(app.dm_relay().await.unwrap(), Some(ChannelId::new(8)));
}

#[tokio::test]
async fn nobody_waits_long_for_another_admin_or_types_it_again() {
    let mut browser =
        Browser::with(None, |site| site.wait_to_save = Duration::from_millis(20)).await;
    browser.sign_in(true).await;
    let site = Arc::clone(&browser.site);
    let other = site.saving.lock().await;
    let busy = browser.save("relay", &[("channel", "7")]).await;
    assert_eq!(busy.status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(busy.text.contains("Someone else is saving."), "{}", busy.text);
    assert_eq!(browser.get("/settings").await.status, StatusCode::SERVICE_UNAVAILABLE, "still");
    assert_eq!(browser.test.app.dm_relay().await.unwrap(), None);
    drop(other);
    let saved = browser.get("/settings").await;
    assert!(saved.text.contains("Saved."), "{}", saved.text);
    assert_eq!(browser.test.app.dm_relay().await.unwrap(), Some(GENERAL));
}
