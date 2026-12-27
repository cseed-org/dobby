use super::*;
use dobby_app::connectors::documents::NOTION_PARENT;
use dobby_core::ports::connectors::{ConnectionStatus, Service};
use serde_json::json;

const LINK: &str = "https://www.notion.so/club/Notes-598337872cf94fdf8782e53db20768a5?pvs=4";
const ID: &str = "59833787-2cf9-4fdf-8782-e53db20768a5";

#[tokio::test]
async fn an_admin_chooses_the_notion_page_only_if_dobby_can_open_it() {
    let mut browser = Browser::new().await;
    browser.sign_in(true).await;
    let page = async |browser: &Browser| {
        browser.test.app.services.store.settings().get(&NOTION_PARENT).await.unwrap()
    };
    let refused = browser.save("notion", &[("page", LINK)]).await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
    assert!(refused.text.contains("connected to Notion"), "{}", refused.text);

    browser.test.connectors.edit(|state| {
        state.statuses.insert(Service::Notion, ConnectionStatus::Connected);
        // An answer that isn't a page. After it, answers get lost.
        state.answers.push_back(json!({"odd": 1}));
    });
    for (link, says) in [
        ("Meeting notes", "a link to a Notion page"),
        (LINK, "open that page"),
        (LINK, "answer in time"),
    ] {
        let refused = browser.save("notion", &[("page", link)]).await;
        assert_eq!(refused.status, StatusCode::BAD_REQUEST);
        assert!(refused.text.contains(says), "{says}: {}", refused.text);
    }
    assert_eq!(page(&browser).await, None);

    // An empty page is a page.
    browser.test.connectors.edit(|state| state.answers.push_back(json!({"markdown": ""})));
    let saved = browser.save("notion", &[("page", LINK)]).await;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.text);
    assert_eq!(page(&browser).await.as_deref(), Some(ID));
    let asked = browser.test.connectors.edit(|state| state.calls.last().unwrap().arguments.clone());
    assert_eq!(asked, json!({"page_id": ID}));
    let short = "https://www.notion.so/598337872cf94fdf8782e53db20768a5";
    assert!(saved.text.contains(&format!("value=\"{short}\"")), "{}", saved.text);

    let cleared = browser.save("notion", &[("page", "")]).await;
    assert_eq!(cleared.status, StatusCode::OK);
    assert_eq!(page(&browser).await, None);
    let log = browser.get("/audit?kind=setting").await.text;
    for says in [format!("not set → {short}"), format!("{short} → not set")] {
        assert!(log.contains(&format!("Notion page for new notes: {says}")), "{log}");
    }
}
