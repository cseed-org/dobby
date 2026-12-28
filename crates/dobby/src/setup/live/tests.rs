use super::*;
use dobby_app::agent::{Provider, Thinking};
use serde_json::json;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{header, method, path},
};

async fn server(place: &str, status: u16, body: Value) -> (MockServer, Live) {
    let server = MockServer::start().await;
    let answer = ResponseTemplate::new(status).set_body_json(body);
    Mock::given(method("GET")).and(path(place)).respond_with(answer).mount(&server).await;
    let mut config = Config::default();
    config.discord.api_url = Some(server.uri());
    config.connectors.composio_url = Some(server.uri());
    config.connectors.luma_url = Some(server.uri());
    let live = Live::new(&config).unwrap();
    (server, live)
}

/// A model that does what it is asked, or can't do one of the things.
pub fn model_answers(request: &wiremock::Request, lacks: &str) -> ResponseTemplate {
    let body: Value = request.body_json().unwrap();
    if lacks.contains("switch") && body.get("chat_template_kwargs").is_some() {
        return ResponseTemplate::new(400).set_body_json(json!({}));
    }
    let asked = ["tools", "response_format"].into_iter().find(|part| body.get(part).is_some());
    let message = match asked {
        Some(part) if lacks.contains(part) => json!({"content": "Sure!"}),
        Some("tools") => json!({"tool_calls": [
            {"id": "1", "function": {"name": "check", "arguments": "{}"}}
        ]}),
        Some(_) => json!({"content": "{\"ready\": true}"}),
        None if lacks.contains("silence") => json!({"content": "ready", "reasoning": "Hmm."}),
        None => json!({"content": "ready"}),
    };
    ResponseTemplate::new(200).set_body_json(json!({"choices": [{"message": message}]}))
}

/// The same as OpenAI and Anthropic say it. Without "effort", the model takes none.
pub fn hosted_answers(request: &wiremock::Request, lacks: &str) -> ResponseTemplate {
    let body: Value = request.body_json().unwrap();
    let is_openai = request.url.path().ends_with("/responses");
    if lacks.contains("effort") && body.to_string().contains("\"effort\"") {
        return ResponseTemplate::new(400).set_body_json(json!({"error": {"type": "invalid"}}));
    }
    let has_tools = body.get("tools").is_some();
    let has_form = body["text"].get("format").or(body["output_config"].get("format")).is_some();
    let text = if has_form && !lacks.contains("form") { "{\"ready\": true}" } else { "ready" };
    let calls = has_tools && !lacks.contains("tools");
    let (part, ended) = match (is_openai, calls) {
        (true, true) => (
            json!({"type": "function_call", "call_id": "1", "name": "check", "arguments": "{}"}),
            "completed",
        ),
        (true, false) => (
            json!({"type": "message", "content": [{"type": "output_text", "text": text}]}),
            "completed",
        ),
        (false, true) => {
            (json!({"type": "tool_use", "id": "1", "name": "check", "input": {}}), "tool_use")
        }
        (false, false) => (json!({"type": "text", "text": text}), "end_turn"),
    };
    ResponseTemplate::new(200).set_body_json(if is_openai {
        json!({"status": ended, "output": [part]})
    } else {
        json!({"stop_reason": ended, "content": [part]})
    })
}

fn own<'a>(address: &'a str, key: &'a SecretString) -> Endpoint<'a> {
    Endpoint { provider: Provider::Compatible, address, key }
}

fn secret() -> SecretString {
    SecretString::from("synthetic-secret")
}

#[tokio::test]
async fn a_bot_is_known_by_its_token_and_its_intents() {
    let place = "/api/v10/applications/@me";
    for (flags, reads_messages) in [(1 << 19, true), (1 << 18, true), (1 << 15, false)] {
        let body = json!({"id": "42", "name": "Dobby", "flags": flags});
        let (_server, live) = server(place, 200, body).await;
        let bot = live.bot(&secret()).await.unwrap();
        assert_eq!((bot.id, &*bot.name, bot.reads_messages), (42, "Dobby", reads_messages));
    }
    let (_server, live) = server(place, 401, json!({"message": "synthetic-secret"})).await;
    let problem = live.bot(&secret()).await.unwrap_err();
    assert!(problem.refused && !format!("{problem:?}").contains("synthetic"));
    for status in [429, 500] {
        let (_server, live) = server(place, status, json!({})).await;
        assert!(!live.bot(&secret()).await.unwrap_err().refused, "the token may be right");
    }
}

#[tokio::test]
async fn a_server_tells_what_dobby_lacks_there() {
    let body = json!([
        {"id": "9", "name": "Club", "permissions": "326417615872"},
        {"id": "10", "name": "Other", "permissions": "1024"},
    ]);
    let (_server, live) = server("/api/v10/users/@me/guilds", 200, body).await;
    let servers = live.servers(&secret()).await.unwrap();
    assert_eq!((servers[0].id, servers[0].missing.len()), (GuildId::new(9), 0));
    assert_eq!(servers[1].missing.len(), PERMISSIONS.len() - 1);
}

#[tokio::test]
async fn channels_have_names() {
    let body = json!([{"id": "7", "name": "general"}, {"id": "8", "name": "board\u{1b}"}]);
    let (_server, live) = server("/api/v10/guilds/9/channels", 200, body).await;
    let names = live.channels(&secret(), GuildId::new(9)).await.unwrap();
    assert_eq!(names[&ChannelId::new(7)], "general");
    assert_eq!(names[&ChannelId::new(8)], "board");
}

#[tokio::test]
async fn models_are_listed_and_a_wrong_address_or_key_is_refused() {
    let body = json!({"data": [{"id": "small"}, {"id": "large"}]});
    let (mock, live) = server("/v1/models", 200, body).await;
    let address = format!("{}/v1", mock.uri());
    let key = secret();
    assert_eq!(live.models(own(&address, &key)).await.unwrap().all, ["small", "large"]);
    let problem = live.models(own(&mock.uri(), &key)).await.unwrap_err();
    assert!(problem.what.contains("no OpenAI"));
    let (mock, live) = server("/models", 401, json!({})).await;
    assert!(live.models(own(&mock.uri(), &key)).await.unwrap_err().what.contains("key"));
}

#[tokio::test]
async fn a_provider_with_many_models_offers_the_few_that_suit() {
    let key = secret();
    let openai = |id: &str| json!({"id": id, "object": "model", "shutdown_date": null});
    let mut leaving = openai("gpt-3-sol");
    leaving["shutdown_date"] = json!("2027-01-01");
    let models = json!({"data": [
        openai("gpt-9-image"), openai("gpt-9-astra"), openai("gpt-9-astra-pro"),
        openai("gpt-9-astra-2026-11-02"), openai("text-embedding-9"), leaving, openai("gpt-8-sol"),
        openai("gpt-7-sol"),
    ]});
    let (mock, live) = server("/v1/models", 200, models).await;
    let address = format!("{}/v1", mock.uri());
    let found = live.models(Endpoint { provider: Provider::OpenAi, address: &address, key: &key });
    let found = found.await.unwrap();
    assert_eq!(found.offered, ["gpt-8-sol", "gpt-9-astra", "gpt-7-sol"]);
    assert_eq!(found.all.len(), 8);

    let anthropic = |id: &str, line: &str, stage: &str, has_form: bool| {
        json!({"id": id, "line": line, "lifecycle": stage,
            "capabilities": {"structured_outputs": {"supported": has_form}}})
    };
    let models = json!({"data": [
        anthropic("large-9", "opus", "active", true),
        anthropic("middle-9", "sonnet", "active", false),
        anthropic("middle-8", "sonnet", "active", true),
        anthropic("middle-7", "sonnet", "deprecated", true),
    ]});
    let (mock, live) = server("/v1/models", 200, models).await;
    let address = format!("{}/v1", mock.uri());
    let endpoint = Endpoint { provider: Provider::Anthropic, address: &address, key: &key };
    assert_eq!(live.models(endpoint).await.unwrap().offered, ["middle-8", "large-9"]);
    let asked = &mock.received_requests().await.unwrap()[0];
    assert_eq!(asked.headers["x-api-key"], "synthetic-secret");
    assert!(asked.headers.get("authorization").is_none());

    for provider in [Provider::OpenAi, Provider::Anthropic] {
        let (mock, live) = server("/models", 401, json!({})).await;
        let endpoint = Endpoint { provider, address: &mock.uri(), key: &key };
        let problem = live.models(endpoint).await.unwrap_err();
        assert!(problem.refused && problem.fix.contains("Make a key at https://"), "{problem:?}");
    }
}

/// As a Server or an Endpoint on Modal, which has no queue.
#[tokio::test]
async fn a_server_that_is_asleep_is_asked_until_it_is_awake() {
    let key = SecretString::from("wk-synthetic.ws-synthetic");
    let limit = Duration::from_secs(60);
    for (times, again, wakes) in [(12, Duration::from_millis(5), true), (99, limit, false)] {
        let (mock, mut live) = server("/v1/models", 200, json!({"data": [{"id": "own"}]})).await;
        live.waking = Waking::new(again, limit);
        let asleep = Mock::given(path("/v1/models")).respond_with(ResponseTemplate::new(503));
        asleep.up_to_n_times(times).with_priority(1).mount(&mock).await;
        let address = format!("{}/v1", mock.uri());
        let found = live.models(own(&address, &key)).await;
        let asked = mock.received_requests().await.unwrap();
        if wakes {
            assert_eq!((found.unwrap().all, asked.len()), (vec!["own".to_owned()], 13));
        } else {
            assert_eq!((found.unwrap_err(), asked.len()), (super::asleep(), 1));
        }
        assert_eq!(asked[0].headers["authorization"], "Bearer wk-synthetic.ws-synthetic");
    }
}

#[tokio::test]
async fn what_a_provider_says_is_told_in_plain_words() {
    let key = secret();
    let error = |code: &str| json!({"error": {"code": code, "message": "synthetic-secret"}});
    for (status, body, says) in [
        (401, error("invalid_api_key"), "doesn't accept the key"),
        (429, error("credit_balance_exhausted"), "no credit left"),
        (429, error("project_spend_limit_exceeded"), "spending limit"),
        (429, error("rate_limit_exceeded"), "slow down"),
        (503, error("server_is_overloaded"), "too much to do"),
        (404, error("model_not_found"), "the chosen model"),
        (500, error("server_error"), "gives no answer"),
        (400, error("other"), "refuses even a plain question"),
    ] {
        let mock = MockServer::start().await;
        let answer = ResponseTemplate::new(status).set_body_json(body);
        let answer = answer.insert_header("retry-after", "3600");
        Mock::given(path("/responses")).respond_with(answer).mount(&mock).await;
        let live = Live::new(&Config::default()).unwrap();
        let endpoint = Endpoint { provider: Provider::OpenAi, address: &mock.uri(), key: &key };
        let problem = live.try_model(endpoint, "m", Thinking::Never).await.unwrap_err();
        assert!(problem.what.contains(says), "{status}: {problem:?}");
        assert!(!format!("{problem:?}").contains("synthetic"));
    }
}

#[tokio::test]
async fn the_dashboard_and_cloudflare_access_are_told_apart() {
    let place = "/api/agent/dobby/officers";
    let own = |code: &str| json!({"error": {"code": code, "message": "synthetic-secret"}});
    for (status, body, says) in [
        (401, own("unauthorized"), "doesn't accept Dobby's token"),
        (403, own("forbidden"), "dobby:read"),
        (302, json!({}), "Cloudflare Access"),
        (403, json!("no"), "Cloudflare Access"),
        (404, own("not_found"), "no officer dashboard"),
        (200, json!("a web page"), "no officer dashboard"),
        (429, own("rate_limited"), "slow down"),
        (502, json!({}), "502"),
    ] {
        let (mock, live) = server(place, status, body).await;
        let problem = live.officers(&mock.uri(), None, &secret()).await.unwrap_err();
        assert!(problem.what.contains(says), "{status}: {problem:?}");
        assert!(!problem.what.contains("synthetic"));
    }

    let mock = MockServer::start().await;
    let officers = json!({"officers": [{"active": true}, {"active": false}, {"active": true}]});
    Mock::given(path(place))
        .and(header("Authorization", "Bearer synthetic-secret"))
        .and(header("CF-Access-Client-Id", "synthetic-id"))
        .and(header("CF-Access-Client-Secret", "synthetic-access"))
        .respond_with(ResponseTemplate::new(200).set_body_json(officers))
        .mount(&mock)
        .await;
    let live = Live::new(&Config::default()).unwrap();
    let access = Access { id: "synthetic-id".into(), secret: "synthetic-access".into() };
    let found = live.officers(&mock.uri(), Some(&access), &secret()).await.unwrap();
    assert_eq!(found, Officers { active: 2, tried_all: false }, "nobody has a Discord ID");
}

#[tokio::test]
async fn only_a_real_sign_in_key_is_taken() {
    let place = "/api/agent/dobby/sign-in-key";
    let key = "A".repeat(43);
    let (mock, live) = server(place, 200, json!({"publicKey": key})).await;
    assert_eq!(live.sign_in_key(&mock.uri(), None, &secret()).await.unwrap(), Some(key));
    let (mock, live) = server(place, 200, json!({"publicKey": "short"})).await;
    assert!(live.sign_in_key(&mock.uri(), None, &secret()).await.is_err());
    let (mock, live) = server(place, 404, json!({})).await;
    assert_eq!(live.sign_in_key(&mock.uri(), None, &secret()).await.unwrap(), None);
}

#[tokio::test]
async fn optional_keys_and_the_page_are_tried_too() {
    let (_server, live) = server("/api/v3.1/connected_accounts", 200, json!({})).await;
    live.composio(&secret()).await.unwrap();
    assert!(!live.luma(&secret()).await.unwrap_err().refused);
    let (_server, live) = server("/v1/api-keys/get-self", 401, json!({})).await;
    assert!(live.luma(&secret()).await.unwrap_err().refused);
    let own = serde_json::from_str(crate::health::ALIVE).unwrap();
    let (mock, live) = server("/health/live", 200, own).await;
    live.page(&mock.uri()).await.unwrap();
    for (status, says) in [(200, "Something else"), (302, "asks for a sign-in")] {
        let (mock, live) = server("/health/live", status, json!({"status": "ok"})).await;
        assert!(live.page(&mock.uri()).await.unwrap_err().what.contains(says));
    }
    assert!(live.page("http://127.0.0.1:1").await.unwrap_err().fix.contains("tunnel"));
}

#[test]
fn addresses_are_read_as_people_write_them() {
    for (typed, whole, site) in [
        (" dash.example.org ", "https://dash.example.org", "https://dash.example.org"),
        ("https://m.example/v1/", "https://m.example/v1", "https://m.example"),
        (
            "https://d.example:8443/events?x=1#y",
            "https://d.example:8443/events",
            "https://d.example:8443",
        ),
        ("http://127.0.0.1:9/v1", "http://127.0.0.1:9/v1", "http://127.0.0.1:9"),
    ] {
        assert_eq!(address(typed, true).unwrap(), whole);
        assert_eq!(address(typed, false).unwrap(), site);
    }
    for typed in [
        "",
        "not an address",
        "http://m.example/v1",
        "ftp://m.example",
        "https://me:pw@m.example",
        "http://127.example.org",
    ] {
        assert!(address(typed, true).is_err(), "{typed}");
    }
}

#[test]
fn the_invite_asks_for_exactly_what_is_checked() {
    let link = Url::parse(&invite(42)).unwrap();
    let (_, asked) = link.query_pairs().find(|(name, _)| name == "permissions").unwrap();
    let asked: u64 = asked.parse().unwrap();
    assert_eq!(asked, 326_417_615_872);
    assert!(missing(asked).is_empty());
    assert_eq!(asked & ADMINISTRATOR, 0);
    assert_eq!(missing(asked & !(1 << 11)), ["Send Messages"]);
    assert_eq!(missing(asked & !(1 << 15)), ["Attach Files"], "cards of posts have pictures");
    assert_eq!(missing(0).len(), PERMISSIONS.len());
    assert!(missing(ADMINISTRATOR).is_empty());
}

#[test]
fn a_name_cannot_steer_the_terminal() {
    assert_eq!(readable(&"Club\u{1b}[2J\n\u{9b}".into()), "Club[2J");
}

#[tokio::test]
async fn a_model_that_lacks_something_is_told_what() {
    for (lacks, says) in [
        ("nothing", None),
        ("tools", Some("--enable-auto-tool-choice")),
        ("response_format", Some("response_format")),
        ("switch", Some("model.thinking = never")),
        ("silence", Some("model.thinking = on")),
    ] {
        let mock = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .and(header("Authorization", "Bearer synthetic-secret"))
            .respond_with(move |request: &wiremock::Request| model_answers(request, lacks))
            .mount(&mock)
            .await;
        let live = Live::new(&Config::default()).unwrap();
        let (address, key) = (format!("{}/v1", mock.uri()), secret());
        let found = live.try_model(own(&address, &key), "small", Thinking::Off).await;
        match says {
            None => found.unwrap(),
            Some(says) => assert!(found.unwrap_err().fix.contains(says)),
        }
    }
    // Without any choice in it, a 200 is no answer either.
    for (status, says) in [
        (200, "gives no answer"),
        (400, "plain question"),
        (401, "or the key"),
        (500, "gives no answer"),
    ] {
        let mock = MockServer::start().await;
        let refusal = json!({"choices": [], "error": {"message": "synthetic-secret"}});
        let answer = ResponseTemplate::new(status).set_body_json(refusal);
        Mock::given(method("POST")).respond_with(answer).mount(&mock).await;
        let live = Live::new(&Config::default()).unwrap();
        let (address, key) = (mock.uri(), secret());
        let problem = live.try_model(own(&address, &key), "small", Thinking::Off).await;
        let problem = problem.unwrap_err();
        assert!(problem.what.contains(says) && !problem.refused, "{problem:?}");
        assert!(!problem.what.contains("synthetic"));
    }
}

/// The dashboard answers a wrong permission and an officer who can't be used with the same status.
#[tokio::test]
async fn an_officer_who_is_not_ready_is_not_taken_for_a_missing_permission() {
    let mock = MockServer::start().await;
    let answer = |status, body: Value| ResponseTemplate::new(status).set_body_json(body);
    let error = |code: &str| json!({"error": {"code": code}});
    let officers = json!({"officers": [{"discordId": "1"}, {"discordId": "2"}]});
    let at = |place: &str| Mock::given(path(format!("/api/agent/dobby/{place}")));
    at("officers").respond_with(answer(200, officers)).mount(&mock).await;
    let options = |officer| at("request-options").and(header("X-Dobby-Officer", officer));
    options("1").respond_with(answer(403, error("onboarding_required"))).mount(&mock).await;
    options("2").respond_with(answer(200, json!({}))).mount(&mock).await;
    at("meetings")
        .and(header("X-Dobby-Officer", "2"))
        .respond_with(answer(400, error("bad_request")))
        .expect(1)
        .mount(&mock)
        .await;
    let live = Live::new(&Config::default()).unwrap();
    let found = live.officers(&mock.uri(), None, &secret()).await.unwrap();
    assert_eq!(found, Officers { active: 2, tried_all: true });
    for request in mock.received_requests().await.unwrap() {
        assert!(!request.headers.contains_key("Idempotency-Key"), "it could change something");
    }
}
