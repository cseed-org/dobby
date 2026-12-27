use super::*;
use dobby_app::features::onboarding::{ONBOARDING_CHECKLIST, ONBOARDING_LINKS};

#[tokio::test]
async fn an_admin_writes_the_welcome_and_sees_how_it_arrives() {
    let mut browser = Browser::new().await;
    browser.sign_in(true).await;
    let page = browser.get("/settings").await.text;
    assert!(page.contains("1. Fill in your profile"), "the usual steps are shown");
    assert!(page.contains("Welcome to the officers, (their name)!"));

    let fields = [
        ("steps", "Say <hello>\r\nBring **cookies**"),
        ("links", "Our handbook https://docs.example/handbook"),
    ];
    let saved = browser.save("welcome", &fields).await;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.text);
    for says in [
        "1. Say &lt;hello&gt;\n2. Bring <strong>cookies</strong>",
        "<a href=\"https://docs.example/handbook\" target=\"_blank\" rel=\"noopener\">Our handbook</a>",
        // Ready to be changed.
        "Our handbook https://docs.example/handbook</textarea>",
    ] {
        assert!(saved.text.contains(says), "{says}: {}", saved.text);
    }
    let log = browser.get("/audit").await.text;
    assert!(log.contains("Steps for new officers: changed"), "{log}");
    assert!(log.contains("Links for new officers: changed") && !log.contains("cookies"));

    // The usual steps, and no links, are kept as no choice at all.
    let usual = page.split_once("name=\"steps\"").unwrap().1;
    let usual = usual.split_once('\n').unwrap().1.split_once("</textarea>").unwrap().0;
    let saved = browser.save("welcome", &[("steps", usual)]).await;
    assert_eq!(saved.status, StatusCode::OK);
    let settings = browser.test.app.services.store.settings();
    assert_eq!(settings.get(&ONBOARDING_CHECKLIST).await.unwrap(), None);
    assert_eq!(settings.get(&ONBOARDING_LINKS).await.unwrap(), None);
}

#[tokio::test]
async fn a_refused_welcome_is_still_there_to_be_corrected() {
    let mut browser = Browser::new().await;
    browser.sign_in(true).await;
    let fields = [("steps", "Bring cookies"), ("links", "Handbook http://docs.example")];
    let refused = browser.save("welcome", &fields).await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
    for says in
        ["starts with https://", "Bring cookies</textarea>", "http://docs.example</textarea>"]
    {
        assert!(refused.text.contains(says), "{says}: {}", refused.text);
    }
    assert!(refused.text.contains("1. Fill in your profile"), "what is saved arrives");
    let settings = browser.test.app.services.store.settings();
    assert_eq!(settings.get(&ONBOARDING_CHECKLIST).await.unwrap(), None);
}
