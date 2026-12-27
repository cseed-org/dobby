//! What the page says about access and saving, and where.

use super::*;
use dobby_core::access::AccessPolicy;

const NOBODY: &str = "Nobody can use Dobby yet.";

/// The box of one setting.
fn setting<'a>(page: &'a str, name: &str) -> &'a str {
    let start = page.split_once(&format!("<section id=\"{name}\"")).unwrap().1;
    start.split_once("</section>").unwrap().0
}

#[tokio::test]
async fn how_saving_went_is_said_at_the_setting() {
    let mut browser = Browser::new().await;
    browser.sign_in(true).await;
    let saved = browser.save("time-zone", &[("zone", "Europe/Vienna")]).await.text;
    assert!(setting(&saved, "time-zone").contains("Saved."), "{saved}");
    assert_eq!(saved.matches("Saved.").count(), 1);

    let refused = browser.save("time-zone", &[("zone", "Moon/Base")]).await.text;
    assert!(setting(&refused, "time-zone").contains("isn't a time zone"), "{refused}");
    // The browser may show the top of the page.
    assert!(refused.contains("<a href=\"#time-zone\">Time zone</a> wasn't saved."), "{refused}");

    for unknown in ["/settings?saved=1", "/settings?saved=%3Cb%3E"] {
        let page = browser.get(unknown).await.text;
        assert!(!page.contains("Saved.") && !page.contains("wasn't saved"), "{page}");
    }
}

#[tokio::test]
async fn admins_are_told_while_nobody_can_use_dobby() {
    let mut browser = Browser::new().await;
    let store = browser.test.app.services.store.clone();
    let settings = store.settings();
    let now = browser.test.app.now();
    // Nobody at first, then only a role that is gone from the server, then one that is there.
    for (role, is_said) in [(None, true), (Some(99), true), (Some(51), false)] {
        let member = role.map(RoleId::new).into_iter().collect();
        let policy = AccessPolicy { member, ..AccessPolicy::default() };
        settings.set(&ACCESS_POLICY, &policy, None, now).await.unwrap();
        browser.cookies.clear();
        browser.sign_in(true).await;
        for page in ["/", "/settings"] {
            let shown = browser.get(page).await.text;
            assert_eq!(shown.contains(NOBODY), is_said, "{role:?}, {page}: {shown}");
        }
    }
    settings.set(&ACCESS_POLICY, &AccessPolicy::default(), None, now).await.unwrap();
    browser.cookies.clear();
    browser.sign_in(false).await;
    assert!(!browser.get("/").await.text.contains(NOBODY), "others can't change it");
}

#[tokio::test]
async fn signing_in_again_leads_back() {
    let link = |back: &str| format!("<a href=\"{back}\">Sign in again</a>");
    let mut browser = Browser::new().await;
    browser.sign_in(true).await;
    let page = browser.get("/settings").await.text;
    let form = page.split_once("action=\"/settings/welcome#").unwrap().1;
    let (key, was) = (hidden(form, "key"), hidden(form, "was"));
    let fields = [("key", &*key), ("was", &*was), ("steps", "Say hello")];
    browser.cookies.clear();
    let refused = browser.post("/settings/welcome", &fields).await;
    assert_eq!(refused.status, StatusCode::UNAUTHORIZED);
    assert!(refused.text.contains(&link("/settings#welcome")), "{}", refused.text);
    let refused = browser.post("/settings/%22%3E%3Cb%3E", &fields).await;
    assert!(refused.text.contains(&link("/settings")), "{}", refused.text);

    // The dashboard said no.
    let state = browser.state("/audit?kind=task").await;
    let refused = browser.get(&format!("/sign-in?state={state}&error=signed_out")).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    assert!(refused.text.contains(&link("/audit?kind=task")), "{}", refused.text);
}
