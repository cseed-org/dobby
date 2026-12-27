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
        let (provider, limit) = (Provider::Compatible, Duration::from_secs(1));
        ModelClient::new(provider, url, "m", "synthetic".into(), Thinking::Off, limit)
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
fn a_key_for_a_known_provider_has_one_address() {
    for (provider, address) in [
        (Provider::OpenAi, "https://api.openai.com/v1/responses"),
        (Provider::Anthropic, "https://api.anthropic.com/v1/messages"),
    ] {
        let (key, limit) = ("synthetic".into(), Duration::from_secs(1));
        let base = provider.address().unwrap();
        let client = ModelClient::new(provider, base, "m", key, Thinking::Off, limit).unwrap();
        assert_eq!(client.url.as_str(), address);
    }
    assert_eq!(Provider::Compatible.address(), None);
}
