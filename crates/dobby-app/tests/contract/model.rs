use dobby_app::agent::{ModelClient, Provider, Thinking};
use dobby_core::{
    ErrorKind,
    ports::model::{Model, ModelMessage, ModelReply, ModelRequest, ModelToolCall, OutputFormat},
    redaction::{FromModel, RedactedText},
};
use dobby_testkit::{contract, fakes::FakeModel};
use serde_json::{Value, json};
use std::time::Duration;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{header, method, path},
};

#[tokio::test]
async fn the_fake_keeps_the_contract() {
    let fake = FakeModel::default();
    let call = ModelToolCall {
        id: "call-1".into(),
        name: "lookup".into(),
        arguments: FromModel::received(r#"{"id": 1}"#),
    };
    fake.edit(|state| {
        state.replies.extend([
            ModelReply { text: FromModel::received("pong"), ..ModelReply::default() },
            ModelReply { tool_calls: vec![call], ..ModelReply::default() },
            ModelReply { cut_off: true, ..ModelReply::default() },
        ]);
    });
    contract::model(&fake).await;
}

const KEY: &str = "synthetic-key";

fn client(server: &MockServer) -> ModelClient {
    client_that(Thinking::Never, server)
}

fn client_that(thinking: Thinking, server: &MockServer) -> ModelClient {
    let (url, limit) = (server.uri() + "/v1/", Duration::from_secs(2));
    let provider = Provider::Compatible;
    ModelClient::new(provider, &url, "synthetic-model", KEY.into(), thinking, limit).unwrap()
}

fn answer(message: &Value, finish_reason: &str) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({
        "id": "x",
        "choices": [{"index": 0, "message": message, "finish_reason": finish_reason}],
        "usage": {"prompt_tokens": 12, "completion_tokens": 3, "total_tokens": 15},
    }))
}

fn question() -> ModelRequest {
    ModelRequest {
        messages: vec![
            ModelMessage::System(RedactedText::fixed("Be brief.")),
            ModelMessage::User(RedactedText::fixed("private words")),
        ],
        output: OutputFormat::Text,
        max_tokens: 16,
    }
}

async fn respond_once(server: &MockServer, response: ResponseTemplate) {
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .and(header("authorization", format!("Bearer {KEY}")))
        .respond_with(response)
        .up_to_n_times(1)
        .expect(1)
        .mount(server)
        .await;
}

#[tokio::test]
async fn the_client_keeps_the_contract() {
    let server = MockServer::start().await;
    let function = json!({"name": "lookup", "arguments": "{\"id\": 1}"});
    let call = json!({"id": "call-1", "type": "function", "function": function});
    let calls = json!({"role": "assistant", "content": null, "tool_calls": [call]});
    respond_once(&server, answer(&json!({"role": "assistant", "content": "pong"}), "stop")).await;
    respond_once(&server, answer(&calls, "tool_calls")).await;
    respond_once(&server, answer(&json!({"role": "assistant", "content": "lon"}), "length")).await;
    respond_once(&server, ResponseTemplate::new(503)).await;
    contract::model(&client(&server)).await;

    let sent = server.received_requests().await.unwrap();
    let body: Value = serde_json::from_slice(&sent[0].body).unwrap();
    let expected = json!({
        "model": "synthetic-model",
        "messages": [{"role": "user", "content": "ping"}],
        "max_tokens": 16,
    });
    assert_eq!(body, expected);
    let body: Value = serde_json::from_slice(&sent[1].body).unwrap();
    assert_eq!(body["tool_choice"], "required");
    assert_eq!(body["tools"][0]["function"]["strict"], true);
}

#[tokio::test]
async fn json_and_tool_results_are_sent_in_the_endpoints_words() {
    let server = MockServer::start().await;
    respond_once(&server, answer(&json!({"content": "{}"}), "stop")).await;
    let call = ModelToolCall {
        id: "call-1".into(),
        name: "lookup".into(),
        arguments: FromModel::received("{}"),
    };
    let request = ModelRequest {
        messages: vec![
            ModelMessage::ToolCalls(vec![call]),
            ModelMessage::ToolResult {
                call_id: "call-1".into(),
                content: RedactedText::fixed("found"),
            },
            ModelMessage::Assistant(FromModel::received("Found it.")),
        ],
        output: OutputFormat::Json { name: "fields", schema: json!({"type": "object"}) },
        max_tokens: 9,
    };
    let reply = client(&server).complete(&request).await.unwrap();
    assert_eq!((reply.tokens.input, reply.tokens.output), (12, 3));
    let sent = server.received_requests().await.unwrap();
    let body: Value = serde_json::from_slice(&sent[0].body).unwrap();
    let format = json!({"name": "fields", "schema": {"type": "object"}, "strict": true});
    assert_eq!(body["response_format"], json!({"type": "json_schema", "json_schema": format}));
    let function = json!({"name": "lookup", "arguments": "{}"});
    let call = json!({"id": "call-1", "type": "function", "function": function});
    let messages = json!([
        {"role": "assistant", "content": null, "tool_calls": [call]},
        {"role": "tool", "tool_call_id": "call-1", "content": "found"},
        {"role": "assistant", "content": "Found it."},
    ]);
    assert_eq!(body["messages"], messages);
}

#[tokio::test]
async fn a_failed_question_can_be_asked_again_and_quotes_nothing() {
    use ErrorKind::*;
    let status = |status| ResponseTemplate::new(status).set_body_string("private answer");
    let late = answer(&json!({"content": "late"}), "stop").set_delay(Duration::from_secs(60));
    let cases = [
        (status(400), Internal),
        (status(401), NotConfigured),
        (status(403), NotConfigured),
        (status(404), NotConfigured),
        (status(409), Unavailable),
        (status(429), RateLimited),
        (status(500), Unavailable),
        (status(307).insert_header("location", "/other"), Unavailable),
        (status(200), Unavailable),
        (late, Timeout),
    ];
    for (number, (response, kind)) in cases.into_iter().enumerate() {
        let server = MockServer::start().await;
        respond_once(&server, response).await;
        let error = client(&server).complete(&question()).await.unwrap_err();
        assert_eq!(error.kind(), kind, "case {number}: {error}");
        let shown = format!("{error} {error:?} {}", error.user_text());
        assert!(!shown.contains("private") && !shown.contains(KEY), "{shown}");
    }
}

#[tokio::test]
async fn a_slow_answer_is_fetched_where_it_is_and_its_loss_is_no_mystery() {
    let moved = |to: &str| ResponseTemplate::new(303).insert_header("location", to);
    let pong = answer(&json!({"content": "pong"}), "stop");
    for (result, expected) in [(pong, None), (ResponseTemplate::new(500), Some(()))] {
        let server = MockServer::start().await;
        respond_once(&server, moved("/wait")).await;
        for (place, response) in [("/wait", moved("/result")), ("/result", result)] {
            let mock = Mock::given(method("GET")).and(path(place)).respond_with(response);
            mock.expect(1).mount(&server).await;
        }
        match client(&server).complete(&question()).await {
            Ok(reply) => assert_eq!((reply.text.as_str(), expected), ("pong", None)),
            // Not `Unsure`: a question changes nothing.
            Err(error) => assert_eq!((error.kind(), expected), (ErrorKind::Unavailable, Some(()))),
        }
    }
}

#[tokio::test]
async fn a_dead_endpoint_is_left_alone_after_three_tries() {
    let server = MockServer::start().await;
    let down = Mock::given(method("POST")).respond_with(ResponseTemplate::new(500));
    down.expect(3).mount(&server).await;
    let client = client(&server);
    for _ in 0..5 {
        let error = client.complete(&question()).await.unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Unavailable);
    }
    assert_eq!(client.ready().unwrap_err().kind(), ErrorKind::Unavailable);
}

#[tokio::test]
async fn an_endpoint_that_hangs_is_left_alone_too() {
    let server = MockServer::start().await;
    let late = answer(&json!({"content": "late"}), "stop").set_delay(Duration::from_secs(60));
    Mock::given(method("POST")).respond_with(late).mount(&server).await;
    let (client, question) = (client(&server), question());
    for _ in 0..3 {
        assert!(client.ready().is_ok());
        // Whoever asks stops waiting before the client's own two seconds are over.
        let waited = tokio::time::timeout(Duration::from_millis(50), client.complete(&question));
        assert!(waited.await.is_err());
    }
    let asked = tokio::time::timeout(Duration::from_secs(1), client.complete(&question)).await;
    assert_eq!(asked.expect("at once").unwrap_err().kind(), ErrorKind::Unavailable);
}

#[tokio::test]
async fn an_empty_answer_is_not_a_model_that_is_away() {
    let nothing = ResponseTemplate::new(200).set_body_json(json!({"choices": []}));
    for response in [nothing, answer(&json!({"content": null}), "stop")] {
        let server = MockServer::start().await;
        respond_once(&server, response).await;
        let reply = client(&server).complete(&question()).await.unwrap();
        assert!(reply.text.as_str().is_empty() && reply.tool_calls.is_empty() && !reply.cut_off);
    }
}

#[tokio::test]
async fn an_answer_that_is_no_use_does_not_switch_the_model_off() {
    let server = MockServer::start().await;
    for _ in 0..4 {
        respond_once(&server, answer(&json!({"content": "</think>"}), "stop")).await;
        respond_once(&server, ResponseTemplate::new(400)).await;
        respond_once(&server, ResponseTemplate::new(200).set_body_string("not JSON")).await;
    }
    respond_once(&server, answer(&json!({"content": "pong"}), "stop")).await;
    let client = client(&server);
    for _ in 0..12 {
        let reply = client.complete(&question()).await;
        assert!(reply.is_err() || reply.unwrap().text.as_str().is_empty());
    }
    assert_eq!(client.complete(&question()).await.unwrap().text.as_str(), "pong");
}

#[tokio::test]
async fn thinking_is_switched_off_or_gets_room() {
    let thoughts = answer(&json!({"content": "Hm, they want a"}), "length");
    for (thinking, switch, room, text) in [
        (Thinking::Off, json!({"enable_thinking": false}), 16, "Hm, they want a"),
        (Thinking::On, Value::Null, 16 + 8192, ""),
        (Thinking::Never, Value::Null, 16, "Hm, they want a"),
    ] {
        let server = MockServer::start().await;
        respond_once(&server, thoughts.clone()).await;
        let reply = client_that(thinking, &server).complete(&question()).await.unwrap();
        assert_eq!((reply.text.as_str(), reply.cut_off), (text, true), "{thinking:?}");
        let sent = server.received_requests().await.unwrap();
        let body: Value = serde_json::from_slice(&sent[0].body).unwrap();
        assert_eq!((&body["chat_template_kwargs"], &body["max_tokens"]), (&switch, &json!(room)));
    }
}

#[tokio::test]
async fn a_model_that_thinks_unasked_is_noticed() {
    let quiet = json!({"content": "pong", "reasoning": null});
    for (message, reason, thinks) in [
        (quiet.clone(), "stop", false),
        (json!({"content": "<think>hm</think>pong"}), "stop", true),
        (json!({"content": "pong", "reasoning": "hm"}), "stop", true),
        (json!({"content": "pong", "reasoning_content": "hm"}), "stop", true),
        (quiet, "length", true),
    ] {
        let server = MockServer::start().await;
        respond_once(&server, answer(&message, reason)).await;
        let client = client_that(Thinking::Off, &server);
        assert_eq!(client.thinks_unasked().await.unwrap(), thinks, "{message} {reason}");
    }
}
