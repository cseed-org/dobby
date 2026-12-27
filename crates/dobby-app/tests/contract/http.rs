//! What the shared HTTP client makes of answers, which every client builds on.

use dobby_app::http::Http;
use dobby_core::{Error, ErrorKind, Result};
use reqwest::Method;
use serde_json::{Value, json};
use std::time::Duration;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{method, path},
};

async fn send(http: &Http, verb: Method, url: String) -> Result<Value> {
    let request = http.request(verb, &url).bearer_auth("synthetic").json(&json!({"a": 1}));
    Http::json("testing", request).await
}

fn http() -> Http {
    Http::new(Duration::from_secs(5)).unwrap()
}

#[tokio::test]
async fn each_status_has_its_kind_and_no_error_quotes_the_answer() {
    use ErrorKind::*;
    for (status, kind) in [
        (400, InvalidInput),
        (401, NotConfigured),
        (403, NotAllowed),
        (404, NotFound),
        (409, Conflict),
        (412, Conflict),
        (422, InvalidInput),
        (429, RateLimited),
        (408, Timeout),
        (500, Unavailable),
        (503, Unavailable),
        (504, Timeout),
    ] {
        let server = MockServer::start().await;
        let answer = ResponseTemplate::new(status).set_body_string("synthetic secret");
        Mock::given(method("POST")).respond_with(answer).expect(1).mount(&server).await;
        let error = send(&http(), Method::POST, server.uri()).await.unwrap_err();
        assert_eq!(error.kind(), kind, "{status}");
        assert!(!error.to_string().contains("synthetic"));
    }
}

#[tokio::test]
async fn a_result_elsewhere_is_fetched_and_a_write_is_never_sent_twice() {
    let server = MockServer::start().await;
    let to =
        |status: u16, place: &str| ResponseTemplate::new(status).insert_header("location", place);
    let answer = ResponseTemplate::new(200).set_body_json(json!({"id": 7}));
    let mounts = [
        ("POST", "/start", to(303, "/wait"), 1),
        ("GET", "/wait", to(303, "/result"), 1),
        ("GET", "/result", answer.clone(), 1),
        ("POST", "/moved", to(307, "/other"), 1),
        ("POST", "/moved-too", to(302, "/other"), 1),
        ("POST", "/away", to(303, "http://localhost:1/result"), 1),
        ("POST", "/other", answer.clone(), 0),
        ("GET", "/other", answer, 0),
        ("POST", "/loop", to(303, "/loop"), 1),
    ];
    for (verb, place, response, times) in mounts {
        let mock = Mock::given(method(verb)).and(path(place)).respond_with(response);
        mock.expect(times).mount(&server).await;
    }
    Mock::given(method("GET"))
        .and(path("/loop"))
        .respond_with(to(303, "/loop"))
        .mount(&server)
        .await;
    let post = async |place: &str| send(&http(), Method::POST, server.uri() + place).await;
    assert_eq!(post("/start").await.unwrap(), json!({"id": 7}));
    for place in ["/moved", "/moved-too", "/away", "/loop"] {
        let error = post(place).await.unwrap_err();
        assert!(!error.kind().had_no_effect(), "{place}: {error}");
    }
}

#[tokio::test]
async fn a_lost_or_broken_answer_may_have_had_an_effect() {
    let server = MockServer::start().await;
    let late = ResponseTemplate::new(200).set_delay(Duration::from_secs(60));
    Mock::given(path("/late")).respond_with(late).mount(&server).await;
    let broken = ResponseTemplate::new(200).set_body_string("{\"a\": synthetic");
    Mock::given(path("/broken")).respond_with(broken).mount(&server).await;
    let big = ResponseTemplate::new(200).set_body_bytes(vec![b'x'; 2000]);
    Mock::given(path("/big")).respond_with(big).mount(&server).await;

    let impatient = Http::new(Duration::from_millis(200)).unwrap();
    let error = send(&impatient, Method::POST, server.uri() + "/late").await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Timeout);
    let error = send(&http(), Method::POST, server.uri() + "/broken").await.unwrap_err();
    assert!(!error.kind().had_no_effect() && !error.to_string().contains("synthetic"));

    let get = |limit| {
        let request = http().request(Method::GET, &(server.uri() + "/big"));
        async move { Http::bytes("testing", request, limit).await }
    };
    assert_eq!(get(2000).await.unwrap().len(), 2000);
    assert!(get(1999).await.is_err());
    let nobody: Error = send(&http(), Method::POST, "http://127.0.0.1:1".into()).await.unwrap_err();
    assert_eq!(nobody.kind(), ErrorKind::Unavailable);
}
