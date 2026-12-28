//! The notes of one meeting, written by each provider through its own API.

use super::{
    limits::write_after,
    notes::{LAWN, end, filed, held, is_waiting, item, world},
};
use dobby_app::{
    App, Registry, Services,
    agent::{ModelClient, Provider, Thinking},
    meetings,
};
use dobby_testkit::schemas;
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use wiremock::{Mock, MockServer, Request, ResponseTemplate, matchers::any};

/// Where each API has the schema of the answer.
const fn place(provider: Provider) -> &'static str {
    match provider {
        Provider::Compatible => "/response_format/json_schema",
        Provider::OpenAi => "/text/format",
        Provider::Anthropic => "/output_config/format",
    }
}

fn answer(provider: Provider, text: &str) -> Value {
    match provider {
        Provider::Compatible => json!({
            "choices": [{"message": {"content": text}, "finish_reason": "stop"}],
            "usage": {"prompt_tokens": 12, "completion_tokens": 3},
        }),
        Provider::OpenAi => json!({
            "status": "completed",
            "output": [{"type": "message", "role": "assistant",
                "content": [{"type": "output_text", "text": text, "annotations": []}]}],
            "usage": {"input_tokens": 12, "output_tokens": 3},
        }),
        Provider::Anthropic => json!({
            "content": [{"type": "text", "text": text}], "stop_reason": "end_turn",
            "usage": {"input_tokens": 12, "output_tokens": 3},
        }),
    }
}

/// Says what was found if it is asked for that, and else writes the notes.
fn writes_notes(provider: Provider, request: &Request) -> ResponseTemplate {
    let body: Value = request.body_json().unwrap();
    let schema = &body.pointer(place(provider)).unwrap()["schema"];
    let text = if schema["properties"].get("items").is_some() {
        json!({"items": [item("Decision", "decided", "It is on the lawn", None, 1, LAWN)]})
    } else {
        json!({"summary": {"text": "", "sources": []},
            "lines": [{"source": 1, "text": "The mixer is on the lawn"}]})
    };
    ResponseTemplate::new(200).set_body_json(answer(provider, &text.to_string()))
}

#[tokio::test]
async fn each_provider_can_write_the_notes() {
    for provider in [Provider::Compatible, Provider::OpenAi, Provider::Anthropic] {
        let test = world().await;
        held(&test, None, &[("Sam", LAWN)]).await;
        end(&test).await;
        let server = MockServer::start().await;
        let respond = move |request: &Request| writes_notes(provider, request);
        Mock::given(any()).respond_with(respond).mount(&server).await;
        let (key, limit) = ("synthetic-key".into(), Duration::from_secs(5));
        let model =
            ModelClient::new(provider, &server.uri(), "m", key, Thinking::Off, limit).unwrap();
        let services = Services { model: Arc::new(model), ..test.app.services.clone() };
        let app = Arc::new(App::new(services, Registry::new(&meetings::features()).unwrap()));

        write_after(&app, &test, 0).await;
        assert!(!is_waiting(&test).await, "{provider:?}");
        assert_eq!(filed(&test), ["", "[] decision: The mixer is on the lawn"], "{provider:?}");
        let sent = server.received_requests().await.unwrap();
        assert_eq!(sent.len(), 2, "{provider:?}");
        for request in sent {
            let body: Value = request.body_json().unwrap();
            let format = body.pointer(place(provider)).unwrap();
            assert_eq!(schemas::wrong("notes", &format["schema"]), Vec::<String>::new());
            if provider == Provider::Anthropic {
                let schema = format["schema"].to_string();
                assert!(!schema.contains("maxItems") && !schema.contains("maximum"), "{schema}");
            } else {
                assert_eq!(format["strict"], true, "{provider:?}");
            }
        }
    }
}
