//! The simulated model endpoint, asked over real HTTP.
#![allow(clippy::unwrap_used)]

use dobby_testkit::model::{Answer, SimulatedModel};
use reqwest::{Client, Response};
use serde_json::{Value, json};

async fn ask(model: &SimulatedModel, messages: Value) -> Response {
    try_to_ask(model, messages).await.unwrap()
}

async fn try_to_ask(model: &SimulatedModel, messages: Value) -> reqwest::Result<Response> {
    let body = json!({"model": SimulatedModel::NAME, "messages": messages});
    let url = format!("{}/chat/completions", model.base_url());
    Client::new().post(url).bearer_auth(SimulatedModel::KEY).json(&body).send().await
}

async fn choice(response: Response) -> Value {
    assert_eq!(response.status(), 200);
    response.json::<Value>().await.unwrap()["choices"][0].clone()
}

fn hello() -> Value {
    json!([{"role": "user", "content": "hello"}])
}

#[tokio::test]
async fn it_answers_in_order_then_by_rule_and_then_not_at_all() {
    let model = SimulatedModel::start();
    model.answer_when("hello", Answer::CutOff("rule".into()));
    model.answer_next(Answer::Text("first".into()));
    model.answer_next(Answer::tool("lookup", &json!({"id": 1})));
    assert_eq!(choice(ask(&model, hello()).await).await["message"]["content"], "first");
    let called = choice(ask(&model, hello()).await).await;
    let function = &called["message"]["tool_calls"][0]["function"];
    assert_eq!(
        (&function["name"], &function["arguments"]),
        (&json!("lookup"), &json!("{\"id\":1}"))
    );
    assert_eq!(choice(ask(&model, hello()).await).await["finish_reason"], "length");
    let other = json!([{"role": "user", "content": "other"}]);
    assert_eq!(ask(&model, other).await.status(), 500);
    assert_eq!(model.requests().len(), 4);
    assert_eq!(model.wait_for_request("other")["messages"][0]["content"], "other");
}

#[tokio::test]
async fn it_can_be_late_lost_or_broken() {
    let model = SimulatedModel::start();
    model.answer_next(Answer::Later(Box::new(Answer::Text("late".into()))));
    assert_eq!(choice(ask(&model, hello()).await).await["message"]["content"], "late");
    model.answer_next(Answer::Lost);
    let was_read = match try_to_ask(&model, hello()).await {
        Ok(response) => response.bytes().await.is_ok(),
        Err(_) => false,
    };
    assert!(!was_read);
    model.answer_next(Answer::Raw("{".into()));
    assert_eq!(ask(&model, hello()).await.text().await.unwrap(), "{");
    model.answer_next(Answer::Status(429));
    assert_eq!(ask(&model, hello()).await.status(), 429);
    assert!(model.unexpected().is_empty());
}

#[tokio::test]
async fn it_refuses_what_a_real_server_would() {
    let model = SimulatedModel::start();
    let call = json!({"id": "a", "type": "function", "function": {"name": "x", "arguments": "{}"}});
    for messages in [
        json!([]),
        json!([{"role": "robot", "content": "a"}]),
        json!([{"role": "user", "content": null}]),
        json!([{"role": "tool", "tool_call_id": "a", "content": "b"}]),
        json!([{"role": "assistant", "content": null, "tool_calls": [call]}]),
        json!([{"role": "assistant", "content": ""}]),
    ] {
        assert_eq!(ask(&model, messages.clone()).await.status(), 400, "{messages}");
    }
    assert_eq!(model.unexpected().len(), 6);
    assert_eq!(model.requests().len(), 6, "what was refused has left the machine too");
    let url = format!("{}/models", model.base_url());
    let models = Client::new().get(&url).bearer_auth(SimulatedModel::KEY).send().await.unwrap();
    assert_eq!(models.json::<Value>().await.unwrap()["data"][0]["id"], SimulatedModel::NAME);
    assert_eq!(Client::new().get(url).bearer_auth("wrong").send().await.unwrap().status(), 401);

    let url = format!("{}/chat/completions", model.base_url());
    let wrong = Client::new().post(url).bearer_auth("wrong").json(&json!({"text": "private"}));
    assert_eq!(wrong.send().await.unwrap().status(), 401);
    model.wait_for_request("private");
    assert_eq!(model.unexpected().len(), 8);
}

#[tokio::test]
async fn it_finds_text_with_quotes_and_line_breaks() {
    let model = SimulatedModel::start();
    let text = "she said \"yes\"\nand left";
    model.answer_when(text, Answer::Text("found".into()));
    let messages = json!([{"role": "user", "content": format!("Sam: {text}.")}]);
    assert_eq!(choice(ask(&model, messages).await).await["message"]["content"], "found");
    model.wait_for_request(text);
}

#[tokio::test]
async fn it_checks_the_names_and_strict_schemas_of_tools_and_answers() {
    let model = SimulatedModel::start();
    model.answer_when("hello", Answer::Text("hi".into()));
    let url = format!("{}/chat/completions", model.base_url());
    let status = async |field: &str, value: Value| {
        let mut body = json!({"model": SimulatedModel::NAME, "messages": hello()});
        body[field] = value;
        let request = Client::new().post(&url).bearer_auth(SimulatedModel::KEY).json(&body);
        request.send().await.unwrap().status().as_u16()
    };
    let text = json!({"type": "string"});
    let good = json!({"type": "object", "properties": {"a": text}, "required": ["a"],
        "additionalProperties": false});
    let open = json!({"type": "object", "properties": {"a": text}, "required": ["a"]});
    let optional = json!({"type": "object", "properties": {"a": text}, "required": [],
        "additionalProperties": false});
    let inside = json!({"type": "object", "properties": {"a": {"type": "array", "items": open}},
        "required": ["a"], "additionalProperties": false});
    for (name, strict, schema, expected) in [
        ("create_event", true, &good, 200),
        ("create event", true, &good, 400),
        ("", true, &good, 400),
        ("x", true, &open, 400),
        ("x", true, &optional, 400),
        ("x", true, &inside, 400),
        ("x", false, &optional, 200),
    ] {
        let tool = json!({"name": name, "strict": strict, "parameters": schema});
        let tools = json!([{"type": "function", "function": tool}]);
        assert_eq!(status("tools", tools).await, expected, "{name} {schema}");
        let answer = json!({"name": name, "strict": strict, "schema": schema});
        let format = json!({"type": "json_schema", "json_schema": answer});
        assert_eq!(status("response_format", format).await, expected, "{name} {schema}");
    }
    assert_eq!(
        status(
            "tools",
            json!([{"type": "function", "function": {
        "name": "x".repeat(65), "parameters": good}}])
        )
        .await,
        400
    );
}
