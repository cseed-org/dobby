use super::*;
use serde_json::json;
use wiremock::{Mock, MockServer, ResponseTemplate, matchers::method};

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

fn question() -> ModelRequest {
    let messages = vec![ModelMessage::User(RedactedText::fixed("ping"))];
    ModelRequest { messages, output: OutputFormat::Text, max_tokens: 16 }
}

/// A server that is asleep for so many questions.
async fn asleep_for(questions: u64, again: Duration) -> (MockServer, ModelClient) {
    let server = MockServer::start().await;
    let asleep = Mock::given(method("POST")).respond_with(ResponseTemplate::new(503));
    asleep.up_to_n_times(questions).mount(&server).await;
    let pong = json!({"choices": [{"message": {"content": "pong"}}]});
    let awake = ResponseTemplate::new(200).set_body_json(pong);
    Mock::given(method("POST")).respond_with(awake).mount(&server).await;
    let (provider, limit) = (Provider::Compatible, Duration::from_secs(60));
    let key = "wk-synthetic.ws-synthetic".into();
    let client = ModelClient::new(provider, &server.uri(), "m", key, Thinking::Never, limit);
    (server, ModelClient { waking: Waking::new(again, limit), ..client.unwrap() })
}

#[tokio::test]
async fn a_server_without_a_queue_is_asked_until_it_is_awake() {
    let (server, client) = asleep_for(12, Duration::from_millis(5)).await;
    assert_eq!(client.complete(&question()).await.unwrap().text.as_str(), "pong");
    let asked = server.received_requests().await.unwrap();
    assert_eq!(asked.len(), 13);
    assert_eq!(asked[12].headers["authorization"], "Bearer wk-synthetic.ws-synthetic");
}

#[tokio::test]
async fn people_who_give_up_on_a_waking_server_do_not_pause_it() {
    let (_server, client) = asleep_for(u64::from(FAILURES) + 1, Duration::from_secs(30)).await;
    let question = question();
    for _ in 0..=FAILURES {
        let asked = tokio::time::timeout(Duration::from_millis(300), client.complete(&question));
        assert!(asked.await.is_err(), "it still waits");
        assert!(client.waking.goes_on() && client.ready().is_ok());
    }
    assert_eq!(client.complete(&question).await.unwrap().text.as_str(), "pong");
}

#[tokio::test]
async fn a_server_that_never_wakes_is_paused_after_its_time() {
    let (_server, client) = asleep_for(u64::MAX, Duration::from_secs(60)).await;
    for _ in 0..FAILURES {
        assert!(client.ready().is_ok());
        let error = client.complete(&question()).await.unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Unavailable);
    }
    assert!(client.ready().is_err());
}
