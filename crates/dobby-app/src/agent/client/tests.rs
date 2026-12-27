use super::*;

#[tokio::test(start_paused = true)]
async fn after_three_failures_in_a_row_the_model_rests_for_a_minute() {
    let pause = Pause::default();
    let fail = |kind| pause.note(Some(kind));
    fail(ErrorKind::Timeout);
    fail(ErrorKind::Unavailable);
    pause.note(None);
    fail(ErrorKind::Unavailable);
    // Asking again would not help here, but the endpoint is awake.
    fail(ErrorKind::NotConfigured);
    fail(ErrorKind::Unsure);
    fail(ErrorKind::RateLimited);
    assert!(pause.check().is_ok());
    fail(ErrorKind::Unavailable);
    assert_eq!(pause.check().unwrap_err().kind(), ErrorKind::Unavailable);
    tokio::time::advance(PAUSE).await;
    assert!(pause.check().is_ok());
}

#[test]
fn the_key_is_only_sent_where_nobody_can_listen() {
    let client = |url| {
        let limit = Duration::from_secs(1);
        ModelClient::new(url, "m", "synthetic".into(), Thinking::Off, limit)
    };
    for url in [
        "https://model.example.org/v1",
        "http://127.0.0.1:1/v1/",
        "http://localhost/v1",
        "http://[::1]/v1",
    ] {
        assert!(client(url).unwrap().url.path().ends_with("/v1/chat/completions"), "{url}");
    }
    for url in ["http://model.example.org/v1", "http://127.0.0.1.example.org", "model", "ftp://x"] {
        assert_eq!(client(url).err().unwrap().kind(), ErrorKind::NotConfigured, "{url}");
    }
}

#[test]
fn thoughts_are_not_part_of_the_answer() {
    for (text, answer) in [
        (" pong\n", "pong"),
        ("<think>hm</think>\n\npong", "pong"),
        ("hm, so\n</think>pong", "pong"),
        ("<think>hm, so", ""),
    ] {
        assert_eq!(without_thoughts(text), answer);
    }
}
