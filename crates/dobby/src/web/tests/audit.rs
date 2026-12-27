use super::*;

#[tokio::test]
async fn the_log_is_shown_by_kind_and_result_and_page_by_page() {
    let mut browser = Browser::new().await;
    browser.sign_in(true).await;
    // 120 entries about memory, then one about a setting. The test's own preparation is there already.
    let (store, now) = (browser.test.app.services.store.clone(), browser.test.app.now());
    let prepared = store.audit().latest(20).await.unwrap().len();
    for number in 0..60 {
        let channel = ChannelId::new(1000 + number);
        store.channels().remember([channel].into(), UserId::new(2), now).await.unwrap();
        store.channels().forget([channel].into(), Some(UserId::new(2)), now).await.unwrap();
    }
    browser.save("time-zone", &[("zone", "Europe/Vienna")]).await;

    let rows = |shown: &Shown| shown.text.matches("<td>Done</td>").count();
    let older = |shown: &Shown| {
        let before = shown.text.split_once(">Older</a>")?.0.rsplit_once("href=\"")?.1;
        Some(before.trim_end_matches('"').replace("&amp;", "&"))
    };
    let (mut to, mut counts) = (Some("/audit".to_owned()), Vec::new());
    while let Some(place) = to {
        let shown = browser.get(&place).await;
        assert_eq!(shown.text.contains(">Newest</a>"), place != "/audit");
        counts.push(rows(&shown));
        to = older(&shown);
    }
    assert_eq!(counts, [50, 50, 21 + prepared]);

    let settings = browser.get("/audit?kind=setting&result=done").await;
    assert_eq!(rows(&settings), 1 + prepared);
    assert!(settings.text.contains("Time zone") && !settings.text.contains("Turned on memory"));
    assert!(settings.text.contains("value=\"setting\" selected"), "{}", settings.text);
    assert!(settings.text.contains("value=\"done\" selected"));
    let memory = older(&browser.get("/audit?kind=memory").await).unwrap();
    assert!(memory.starts_with("/audit?kind=memory&before="), "{memory}");
    for nothing in ["kind=share_document", "result=failed", "before=0"] {
        let shown = browser.get(&format!("/audit?{nothing}")).await;
        assert!(shown.text.contains("Nothing in the log fits"), "{nothing}");
    }
    // Not on the lists, so as if it weren't there.
    let odd = browser.get("/audit?kind=%3Cb%3E&result=%27--&before=x").await;
    assert_eq!(rows(&odd), 50);
    assert!(!odd.text.contains("<b>") && !odd.text.contains("'--"));
}

#[tokio::test]
async fn the_dashboard_sends_people_back_to_what_they_looked_at() {
    let mut browser = Browser::new().await;
    for (asked, back) in [
        ("/audit?kind=task&result=done&before=9", "/audit?kind=task&result=done&before=9"),
        ("/audit?before=7&kind=//evil.example&x=y", "/audit?before=7"),
        ("/audit?next=https://evil.example", "/audit"),
    ] {
        let state = browser.state(asked).await;
        let code = browser.dashboard.code(asked, &state, true, browser.test.app.now());
        let shown = browser.get(&format!("/sign-in?state={state}&code={code}")).await;
        assert_eq!(shown.headers[header::LOCATION], back);
        browser.cookies.clear();
    }
    assert_eq!(way_back("/audit/../x"), "/");
    assert_eq!(way_back("//evil.example"), "/");
}
