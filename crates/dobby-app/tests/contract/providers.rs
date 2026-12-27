//! OpenAI and Anthropic, with answers in the shape of their API references:
//! <https://developers.openai.com/api/reference/resources/responses/methods/create> and
//! <https://platform.claude.com/docs/en/api/messages/create>.

use dobby_app::{
    Registry,
    agent::{ModelClient, Provider, Thinking, Trouble},
    features,
};
use dobby_core::{
    ErrorKind,
    access::AccessLevel,
    ports::model::{Model, ModelMessage, ModelRequest, ModelToolCall, OutputFormat},
    redaction::{FromModel, RedactedText},
};
use dobby_testkit::contract;
use serde_json::{Value, json};
use std::time::Duration;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{header, method, path},
};

const KEY: &str = "synthetic-key";
const BOTH: [Provider; 2] = [Provider::OpenAi, Provider::Anthropic];

fn client(provider: Provider, thinking: Thinking, server: &MockServer) -> ModelClient {
    let (url, limit) = (server.uri() + "/v1", Duration::from_secs(5));
    ModelClient::new(provider, &url, "synthetic-model", KEY.into(), thinking, limit).unwrap()
}

fn request(output: OutputFormat) -> ModelRequest {
    let messages = vec![
        ModelMessage::System(RedactedText::fixed("Be brief.")),
        ModelMessage::User(RedactedText::fixed("private words")),
    ];
    ModelRequest { messages, output, max_tokens: 16 }
}

/// What a whole answer looks like around its parts.
fn answer(provider: Provider, parts: &Value, ended: &str) -> ResponseTemplate {
    let body = if provider == Provider::OpenAi {
        let (status, details) = match ended {
            "completed" | "failed" => (ended, Value::Null),
            reason => ("incomplete", json!({"reason": reason})),
        };
        json!({
            "id": "resp_1", "object": "response", "status": status, "error": null,
            "incomplete_details": details, "model": "synthetic-model", "output": parts,
            "store": false,
            "usage": {"input_tokens": 12, "input_tokens_details": {"cached_tokens": 0},
                "output_tokens": 3, "output_tokens_details": {"reasoning_tokens": 0},
                "total_tokens": 15},
        })
    } else {
        json!({
            "id": "msg_1", "type": "message", "role": "assistant", "model": "synthetic-model",
            "content": parts, "stop_reason": ended, "stop_sequence": null,
            "usage": {"input_tokens": 12, "cache_read_input_tokens": 0, "output_tokens": 3},
        })
    };
    ResponseTemplate::new(200).set_body_json(body)
}

fn openai_text(text: &str, phase: &Value) -> Value {
    json!({"type": "message", "id": "msg_1", "status": "completed", "role": "assistant", "phase": phase,
        "content": [{"type": "output_text", "text": text, "annotations": [], "logprobs": []}]})
}

/// It thought first, and then said this.
fn said(provider: Provider, text: &str) -> Value {
    if provider == Provider::OpenAi {
        let thoughts =
            json!({"type": "reasoning", "id": "rs_1", "summary": [], "encrypted_content": "x"});
        json!([thoughts, openai_text(text, &Value::Null)])
    } else {
        json!([
            {"type": "thinking", "thinking": "", "signature": "x"},
            {"type": "text", "text": text},
        ])
    }
}

fn call(provider: Provider) -> Value {
    if provider == Provider::OpenAi {
        json!([{"type": "function_call", "id": "fc_1", "call_id": "call-1", "name": "lookup",
            "arguments": "{\"id\":1}", "status": "completed"}])
    } else {
        json!([{"type": "tool_use", "id": "call-1", "name": "lookup", "input": {"id": 1}}])
    }
}

const fn ends(provider: Provider) -> [&'static str; 3] {
    match provider {
        Provider::Anthropic => ["end_turn", "tool_use", "max_tokens"],
        _ => ["completed", "completed", "max_output_tokens"],
    }
}

async fn respond_once(provider: Provider, server: &MockServer, response: ResponseTemplate) {
    let mock = if provider == Provider::OpenAi {
        Mock::given(path("/v1/responses")).and(header("authorization", format!("Bearer {KEY}")))
    } else {
        Mock::given(path("/v1/messages"))
            .and(header("x-api-key", KEY))
            .and(header("anthropic-version", "2026-10-21"))
    };
    let mock = mock.and(method("POST")).respond_with(response);
    mock.up_to_n_times(1).expect(1).mount(server).await;
}

async fn sent(server: &MockServer) -> Vec<Value> {
    let requests = server.received_requests().await.unwrap();
    requests.iter().map(|request| request.body_json().unwrap()).collect()
}

fn refusal(status: u16, error: &Value) -> ResponseTemplate {
    ResponseTemplate::new(status).set_body_json(json!({"type": "error", "error": error}))
}

#[tokio::test]
async fn each_provider_keeps_the_contract() {
    for provider in BOTH {
        let server = MockServer::start().await;
        let [done, called, full] = ends(provider);
        respond_once(provider, &server, answer(provider, &said(provider, "pong"), done)).await;
        respond_once(provider, &server, answer(provider, &call(provider), called)).await;
        respond_once(provider, &server, answer(provider, &said(provider, "lon"), full)).await;
        // It asks for more patience than a person has, so Dobby doesn't try again.
        let busy = ResponseTemplate::new(503).insert_header("retry-after", "60");
        respond_once(provider, &server, busy).await;
        contract::model(&client(provider, Thinking::Off, &server)).await;
    }
}

#[tokio::test]
async fn a_question_is_sent_as_each_api_wants_it() {
    let schema = json!({
        "type": "object",
        "properties": {"pair": {"type": "array", "items": {"type": "integer"}, "maxItems": 2}},
        "required": ["pair"],
        "additionalProperties": false,
    });
    let output = OutputFormat::Json { name: "fields", schema: schema.clone() };
    for provider in BOTH {
        let server = MockServer::start().await;
        let [done, ..] = ends(provider);
        respond_once(provider, &server, answer(provider, &said(provider, "{}"), done)).await;
        let client = client(provider, Thinking::Off, &server);
        let reply = client.complete(&request(output.clone())).await.unwrap();
        assert_eq!((reply.text.as_str(), reply.tokens.input, reply.tokens.output), ("{}", 12, 3));
        let expected = if provider == Provider::OpenAi {
            json!({
                "model": "synthetic-model",
                "store": false,
                "input": [
                    {"role": "developer", "content": "Be brief."},
                    {"role": "user", "content": "private words"},
                ],
                "max_output_tokens": 16 + 8192,
                "reasoning": {"effort": "low"},
                "text": {"format":
                    {"type": "json_schema", "name": "fields", "schema": schema, "strict": true}},
            })
        } else {
            let mut schema = schema.clone();
            schema["properties"]["pair"].as_object_mut().unwrap().remove("maxItems");
            json!({
                "model": "synthetic-model",
                "system": "Be brief.",
                "messages": [{"role": "user", "content": "private words"}],
                "max_tokens": 16 + 8192,
                "output_config":
                    {"effort": "low", "format": {"type": "json_schema", "schema": schema}},
            })
        };
        assert_eq!(sent(&server).await, [expected]);
    }
}

#[tokio::test]
async fn a_model_that_knows_no_effort_is_not_told_one() {
    for (provider, thinking) in BOTH
        .into_iter()
        .flat_map(|provider| [Thinking::On, Thinking::Never].map(|thinking| (provider, thinking)))
    {
        let server = MockServer::start().await;
        let [done, ..] = ends(provider);
        respond_once(provider, &server, answer(provider, &said(provider, "pong"), done)).await;
        let client = client(provider, thinking, &server);
        client.complete(&request(OutputFormat::Text)).await.unwrap();
        assert!(!client.thinks_unasked().await.unwrap(), "nothing to ask");
        let sent = sent(&server).await;
        assert!(!sent[0].to_string().contains("effort"), "{}", sent[0]);
        // It may think for longer then.
        let room = [&sent[0]["max_tokens"], &sent[0]["max_output_tokens"]];
        assert!(room.contains(&&json!(16 + 25_000)), "{}", sent[0]);
    }
}

/// No tool of Dobby's may be refused, with all of them in one request.
#[tokio::test]
async fn every_tool_of_dobbys_is_within_anthropics_limits() {
    fn count(schema: &Value) -> usize {
        for refused in ["minimum", "maximum", "maxItems", "multipleOf", "uniqueItems"] {
            assert!(schema[refused].is_null() || schema[refused].is_object(), "{schema}");
        }
        assert!(schema["enum"].is_null() || schema["type"].is_string(), "{schema}");
        assert!(schema["minItems"].as_u64().unwrap_or_default() <= 1, "{schema}");
        let fields = schema["properties"].as_object().into_iter().flat_map(|all| all.values());
        let either = schema["anyOf"].as_array().into_iter().flatten();
        let inner = fields.chain(either).chain(schema.get("items"));
        let own = schema["type"].is_array() || schema["anyOf"].is_array();
        usize::from(own) + inner.map(count).sum::<usize>()
    }
    let registry = Registry::new(&features::all()).unwrap();
    let tools = registry.tool_definitions(AccessLevel::Leadership);
    let number = tools.len();
    let (provider, server) = (Provider::Anthropic, MockServer::start().await);
    respond_once(provider, &server, answer(provider, &call(provider), "tool_use")).await;
    let client = client(provider, Thinking::Off, &server);
    client.complete(&request(OutputFormat::Tools(tools))).await.unwrap();
    let sent = &sent(&server).await[0];
    // The newest models refuse to be forced.
    assert!(sent.get("tool_choice").is_none());
    assert!(sent["system"].as_str().unwrap().contains("calling one of the tools"));
    let sent = sent["tools"].as_array().unwrap();
    assert_eq!(sent.len(), number);
    let strict = || sent.iter().filter(|tool| tool["strict"] == true);
    assert!((1..=20).contains(&strict().count()));
    assert!(strict().map(|tool| count(&tool["input_schema"])).sum::<usize>() <= 16);
}

#[tokio::test]
async fn a_conversation_with_tools_keeps_its_order() {
    let call = |id: &str| ModelToolCall {
        id: id.into(),
        name: "lookup".into(),
        arguments: FromModel::received("{\"id\":1}"),
    };
    let result = |id: &str| ModelMessage::ToolResult {
        call_id: id.into(),
        content: RedactedText::fixed("found"),
    };
    let messages = vec![
        ModelMessage::User(RedactedText::fixed("Look it up.")),
        ModelMessage::ToolCalls(vec![call("a"), call("b")]),
        result("a"),
        result("b"),
        ModelMessage::Assistant(FromModel::received("Found it.")),
        ModelMessage::User(RedactedText::fixed("Thanks.")),
    ];
    let question = ModelRequest { messages, output: OutputFormat::Text, max_tokens: 16 };
    for provider in BOTH {
        let server = MockServer::start().await;
        let [done, ..] = ends(provider);
        respond_once(provider, &server, answer(provider, &said(provider, "pong"), done)).await;
        client(provider, Thinking::Off, &server).complete(&question).await.unwrap();
        let sent = &sent(&server).await[0];
        if provider == Provider::OpenAi {
            let call = |id| {
                json!({"type": "function_call", "call_id": id, "name": "lookup",
                    "arguments": "{\"id\":1}"})
            };
            let result =
                |id| json!({"type": "function_call_output", "call_id": id, "output": "found"});
            let expected = json!([
                {"role": "user", "content": "Look it up."},
                call("a"), call("b"), result("a"), result("b"),
                {"role": "assistant", "content": "Found it."},
                {"role": "user", "content": "Thanks."},
            ]);
            assert_eq!(sent["input"], expected);
        } else {
            let call =
                |id| json!({"type": "tool_use", "id": id, "name": "lookup", "input": {"id": 1}});
            let result = |id| json!({"type": "tool_result", "tool_use_id": id, "content": "found"});
            let expected = json!([
                {"role": "user", "content": "Look it up."},
                {"role": "assistant", "content": [call("a"), call("b")]},
                {"role": "user", "content": [result("a"), result("b")]},
                {"role": "assistant", "content": "Found it."},
                {"role": "user", "content": "Thanks."},
            ]);
            assert_eq!(sent["messages"], expected);
        }
    }
}

/// It refused, was stopped or was cut off: no text of it counts as an answer, and no call is made.
#[tokio::test]
async fn half_an_answer_is_none() {
    use Provider::{Anthropic, OpenAi};
    let refused = json!([{"type": "message", "id": "m", "role": "assistant", "status": "completed",
        "content": [{"type": "refusal", "refusal": "private"}]}]);
    let remark = json!([openai_text("private", &json!("commentary"))]);
    for (provider, parts, ended, cut_off) in [
        (OpenAi, refused, "completed", false),
        (OpenAi, remark, "completed", false),
        (OpenAi, said(OpenAi, "private"), "content_filter", false),
        (OpenAi, call(OpenAi), "max_output_tokens", true),
        (OpenAi, json!([]), "completed", false),
        (Anthropic, said(Anthropic, "private"), "refusal", false),
        (Anthropic, call(Anthropic), "schema_enforcement_failed", false),
        (Anthropic, call(Anthropic), "max_tokens", true),
        (Anthropic, call(Anthropic), "model_context_window_exceeded", true),
        (Anthropic, json!([]), "end_turn", false),
    ] {
        let server = MockServer::start().await;
        respond_once(provider, &server, answer(provider, &parts, ended)).await;
        let client = client(provider, Thinking::Off, &server);
        let reply = client.complete(&request(OutputFormat::Text)).await.unwrap();
        let found = (reply.text.as_str(), reply.tool_calls.len(), reply.cut_off);
        assert_eq!(found, ("", 0, cut_off), "{provider:?} {ended}");
    }
    let server = MockServer::start().await;
    respond_once(OpenAi, &server, answer(OpenAi, &json!([]), "failed")).await;
    let failed =
        client(OpenAi, Thinking::Off, &server).complete(&request(OutputFormat::Text)).await;
    assert_eq!(failed.unwrap_err().kind(), ErrorKind::Unavailable);
}

#[tokio::test]
async fn a_refused_question_says_why_and_quotes_nothing() {
    use ErrorKind::{Internal, NotConfigured, RateLimited, Unavailable};
    use Provider::{Anthropic, OpenAi};
    let openai = |code: &str, kind: &str| json!({"message": "private", "type": kind, "code": code});
    let anthropic = |kind: &str| json!({"message": "private", "type": kind});
    let capped = json!({"message": "private", "type": "rate_limit_error",
        "details": {"error_code": "enforced_spend_limit_reached"}});
    for (provider, status, error, kind, trouble) in [
        (OpenAi, 401, openai("invalid_api_key", "x"), NotConfigured, Some(Trouble::Key)),
        (
            OpenAi,
            429,
            openai("credit_balance_exhausted", "insufficient_quota"),
            NotConfigured,
            Some(Trouble::Credit),
        ),
        (
            OpenAi,
            429,
            openai("project_spend_limit_exceeded", "insufficient_quota"),
            NotConfigured,
            Some(Trouble::Limit),
        ),
        (OpenAi, 429, openai("slow_down", "rate_limit_error"), RateLimited, Some(Trouble::Busy)),
        (OpenAi, 503, openai("server_is_overloaded", "x"), Unavailable, Some(Trouble::Overloaded)),
        (OpenAi, 404, openai("model_not_found", "x"), NotConfigured, None),
        (OpenAi, 400, openai("unsupported_value", "x"), Internal, None),
        (Anthropic, 401, anthropic("authentication_error"), NotConfigured, Some(Trouble::Key)),
        (Anthropic, 402, anthropic("billing_error"), NotConfigured, Some(Trouble::Credit)),
        (Anthropic, 429, capped, NotConfigured, Some(Trouble::Limit)),
        (Anthropic, 429, anthropic("rate_limit_error"), RateLimited, Some(Trouble::Busy)),
        (Anthropic, 529, anthropic("overloaded_error"), Unavailable, Some(Trouble::Overloaded)),
        (Anthropic, 403, anthropic("permission_error"), NotConfigured, None),
        (Anthropic, 400, anthropic("invalid_request_error"), Internal, None),
        (Anthropic, 500, anthropic("api_error"), Unavailable, None),
    ] {
        let server = MockServer::start().await;
        let refusal = refusal(status, &error).insert_header("retry-after", "3600");
        respond_once(provider, &server, refusal).await;
        let client = client(provider, Thinking::Off, &server);
        let error = client.complete(&request(OutputFormat::Text)).await.unwrap_err();
        assert_eq!((error.kind(), Trouble::of(&error)), (kind, trouble), "{provider:?} {status}");
        assert_eq!(error.user_text() == kind.user_text(), trouble.is_none(), "{error}");
        let shown = format!("{error} {error:?} {}", error.user_text());
        assert!(!shown.contains("private") && !shown.contains(KEY), "{shown}");
    }
}

#[tokio::test]
async fn a_busy_provider_is_asked_again_at_most_twice() {
    for (provider, status) in [(Provider::OpenAi, 429), (Provider::Anthropic, 529)] {
        let busy = || refusal(status, &json!({})).insert_header("retry-after", "0");
        let server = MockServer::start().await;
        let [done, ..] = ends(provider);
        respond_once(provider, &server, busy()).await;
        respond_once(provider, &server, busy()).await;
        respond_once(provider, &server, answer(provider, &said(provider, "pong"), done)).await;
        let client = client(provider, Thinking::Off, &server);
        let reply = client.complete(&request(OutputFormat::Text)).await.unwrap();
        assert_eq!(reply.text.as_str(), "pong");

        let server = MockServer::start().await;
        Mock::given(method("POST")).respond_with(busy()).expect(3).mount(&server).await;
        let client = self::client(provider, Thinking::Off, &server);
        assert!(client.complete(&request(OutputFormat::Text)).await.is_err());
        // All three were one question, so the next person may still ask.
        assert!(client.ready().is_ok());
    }
}

/// Unlike the club's own server, these never send Dobby on to another address.
#[tokio::test]
async fn the_key_goes_nowhere_else() {
    for provider in BOTH {
        let server = MockServer::start().await;
        let moved = ResponseTemplate::new(303).insert_header("location", "/elsewhere");
        respond_once(provider, &server, moved).await;
        let client = client(provider, Thinking::Off, &server);
        assert!(client.complete(&request(OutputFormat::Text)).await.is_err());
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
    }
}

#[tokio::test]
async fn a_provider_can_say_that_another_try_is_useless() {
    for provider in BOTH {
        let server = MockServer::start().await;
        let busy = refusal(503, &json!({})).insert_header("retry-after", "0");
        respond_once(provider, &server, busy.insert_header("x-should-retry", "false")).await;
        let client = client(provider, Thinking::Off, &server);
        assert!(client.complete(&request(OutputFormat::Text)).await.is_err());
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
    }
}

#[tokio::test]
async fn other_capitals_do_not_spoil_an_answer() {
    let schema = json!({
        "type": "object",
        "properties": {"lane": {"type": "string", "enum": ["read"]}},
        "required": ["lane"],
        "additionalProperties": false,
    });
    for provider in BOTH {
        let server = MockServer::start().await;
        let [done, ..] = ends(provider);
        let said = said(provider, "{\"lane\":\"Read\"}");
        respond_once(provider, &server, answer(provider, &said, done)).await;
        let output = OutputFormat::Json { name: "route", schema: schema.clone() };
        let client = client(provider, Thinking::Off, &server);
        let reply = client.complete(&request(output)).await.unwrap();
        assert_eq!(reply.text.as_str(), "{\"lane\":\"read\"}");
    }
}
