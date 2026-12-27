use super::*;

#[tokio::test]
async fn admins_see_when_disk_space_is_short_and_what_to_do() {
    const TITLE: &str = "Disk space";
    for (space, says) in [
        (Space::AlmostNone(99), Some("only 99 MB left, so Dobby may lose data. Delete")),
        (Space::Low(500), Some("only 500 MB left. Delete")),
        (Space::Enough(2048), None),
        (Space::Unknown, None),
    ] {
        for is_admin in [true, false] {
            let server = Some(GuildId::new(9));
            let mut browser =
                Browser::with(server, |site| site.space = Box::new(move || space)).await;
            browser.sign_in(is_admin).await;
            let home = browser.get("/").await;
            assert_eq!(home.status, StatusCode::OK);
            match says.filter(|_| is_admin) {
                Some(says) => {
                    assert!(home.text.contains(TITLE) && home.text.contains(says), "{}", home.text);
                    assert!(home.text.contains("docker image prune"), "{}", home.text);
                }
                None => assert!(!home.text.contains(TITLE), "{space:?}: {}", home.text),
            }
        }
    }
}
