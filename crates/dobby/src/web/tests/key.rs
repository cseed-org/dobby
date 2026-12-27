//! What the page makes of the dashboard's last answer to Dobby.

use super::{saving::form, *};

async fn knowing(known: Known) -> Browser {
    let browser = Browser::new().await;
    let settings = browser.test.app.services.store.settings();
    settings.set(&KNOWN, &known, None, browser.test.app.now()).await.unwrap();
    browser
}

#[tokio::test]
async fn admins_see_trouble_with_dobbys_key_and_what_to_do() {
    let ends = |end: &str| Some(end.parse().unwrap());
    for (known, says) in [
        (
            Known { refusal: Some(Refusal::Dashboard), ..Known::default() },
            Some("no longer accepts Dobby"),
        ),
        (
            Known { refusal: Some(Refusal::NotOnlyDobbys), ..Known::default() },
            Some("The rest isn't affected by this."),
        ),
        // The page is in the club's time zone.
        (
            Known { key_ends: ends("2027-01-20T07:00:00Z"), ..Known::default() },
            Some("ends on Jan 19, 2027"),
        ),
        (Known { key_ends: ends("2027-01-26T12:00:00Z"), ..Known::default() }, None),
        (Known::default(), None),
    ] {
        for is_admin in [true, false] {
            let mut browser = knowing(known.clone()).await;
            browser.sign_in(is_admin).await;
            let home = browser.get("/").await.text;
            let says = says.filter(|_| is_admin);
            assert_eq!(home.contains("./dobby setup dashboard"), says.is_some(), "{home}");
            assert!(says.is_none_or(|says| home.contains(says)), "{home}");
        }
    }
}

#[test]
fn cloudflare_access_stops_everything_only_if_more_than_the_status_call_fails() {
    let known = Known { refusal: Some(Refusal::CloudflareAccess), ..Known::default() };
    let says = |feed_works| {
        key_trouble(&known, feed_works, Timestamp::UNIX_EPOCH, &TimeZone::UTC).unwrap()
    };
    let only_this = says(Some(true));
    assert!(only_this.contains("/api/bot") && !only_this.contains("nothing"), "{only_this}");
    assert!(!only_this.contains("perhaps"), "{only_this}");
    assert!(says(None).contains("perhaps more than this"));
    assert!(says(Some(false)).contains("nothing that needs the dashboard works"));
}

#[test]
fn a_refusal_does_not_hide_that_the_key_ends() {
    let now: Timestamp = "2026-12-26T12:00:00Z".parse().unwrap();
    for refusal in [Refusal::Dashboard, Refusal::NotOnlyDobbys, Refusal::CloudflareAccess] {
        for (end, says) in [
            ("2027-01-20T07:00:00Z", Some("key ends on Jan 20, 2027.")),
            ("2026-12-26T07:00:00Z", Some("key ended on Dec 26, 2026.")),
            ("2027-02-20T07:00:00Z", None),
        ] {
            let key_ends = Some(end.parse().unwrap());
            let known = Known { refusal: Some(refusal), key_ends, ..Known::default() };
            let text = key_trouble(&known, None, now, &TimeZone::UTC).unwrap();
            assert_eq!(text.contains(" on Jan ") || text.contains(" on Dec "), says.is_some());
            assert!(says.is_none_or(|says| text.ends_with(says)), "{text}");
        }
    }
}

#[tokio::test]
async fn the_time_zone_is_only_a_setting_until_the_dashboard_gives_it() {
    let mut browser = knowing(Known { gives_time_zone: true, ..Known::default() }).await;
    browser.sign_in(true).await;
    let page = browser.get("/settings").await.text;
    assert!(page.contains("America/Los_Angeles, as the officer dashboard says."), "{page}");
    assert!(!page.contains("name=\"zone\""), "{page}");

    // A page from before it did.
    let store = browser.test.app.services.store.clone();
    let now = browser.test.app.now();
    store.settings().set(&KNOWN, &Known::default(), None, now).await.unwrap();
    let old = browser.get("/settings").await.text;
    let (key, was) = form(&old, "time-zone");
    let given = Known { gives_time_zone: true, ..Known::default() };
    store.settings().set(&KNOWN, &given, None, now).await.unwrap();
    let fields = [("key", &*key), ("was", &*was), ("zone", "Europe/Vienna")];
    let refused = browser.post("/settings/time-zone", &fields).await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
    assert!(refused.text.contains("Change it there."), "{}", refused.text);
    assert_eq!(store.settings().get(&TIME_ZONE).await.unwrap(), None);
}
