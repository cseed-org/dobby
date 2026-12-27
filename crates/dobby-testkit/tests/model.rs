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
    assert_eq!(ask(&model, other).await.status(), 503);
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
    ] {
        assert_eq!(ask(&model, messages.clone()).await.status(), 400, "{messages}");
    }
    assert_eq!(model.unexpected().len(), 5);
    let url = format!("{}/models", model.base_url());
    let models = Client::new().get(&url).bearer_auth(SimulatedModel::KEY).send().await.unwrap();
    assert_eq!(models.json::<Value>().await.unwrap()["data"][0]["id"], SimulatedModel::NAME);
    assert_eq!(Client::new().get(url).bearer_auth("wrong").send().await.unwrap().status(), 401);
}
